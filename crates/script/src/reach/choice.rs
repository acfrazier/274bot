use super::args::{Choice, ReachKind};
use super::chooser::{choose_loc, choose_npc_at, Area, Avoid, AvoidKey, LocQuery, Pick};
use super::ground::{choose_ground, held_count, selected_ground_area};
use super::machine::Reach;
use super::walk::walk_request;
use super::{ApproachMode, PROBE_RADIUS};
use crate::ground_take::GroundKey;
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError};
use crate::reach_rules::{Serve, Target};
use api::WorldTile;
use std::sync::Arc;

/// How the chooser may settle on a candidate. `strict` accepts only a proven
/// reachable match; `approach` lets an unreachable best NPC or ground item be
/// nav-walked to instead of clicked.
#[derive(Clone, Copy)]
pub(super) struct ChoiceMode {
    pub(super) strict: bool,
    pub(super) approach: bool,
}

/// `Some(true)` clicks, `Some(false)` approaches.
fn decide<T>(pick: Pick<T>, mode: ChoiceMode) -> Option<(T, bool)> {
    match pick {
        Pick::Reachable(value) => Some((value, true)),
        Pick::Unverified(value) if !mode.strict => Some((value, true)),
        Pick::Unreachable(value) if !mode.strict && mode.approach => Some((value, false)),
        _ => None,
    }
}

impl Reach {
    pub(super) fn choice(
        &self,
        cx: &ActionContext<'_>,
        mode: ChoiceMode,
    ) -> Result<Choice, ActionError> {
        let avoid = self.avoid.at(cx.evidence().tick);
        let op = self.args.op.as_ref();
        let ap = self.args.approach;
        Ok(match &self.args.kind {
            ReachKind::Npc { id, name } => self.npc_choice(cx, *id, name, mode, &avoid),
            ReachKind::Loc { id, name } => loc_choice(
                cx,
                choose_loc(
                    cx,
                    LocQuery {
                        id: *id,
                        name: name.as_deref(),
                        op: Some(op),
                        target_tile: self.args.target_tile,
                    },
                    loc_area(self.args.anchor, PROBE_RADIUS, self.args.target_tile, ap),
                    &avoid,
                ),
                op,
                ap,
                mode,
            ),
            ReachKind::Name { name } => loc_choice(
                cx,
                choose_loc(
                    cx,
                    LocQuery {
                        id: None,
                        name: Some(name),
                        op: Some(op),
                        target_tile: self.args.target_tile,
                    },
                    loc_area(
                        self.args.anchor,
                        self.args.radius,
                        self.args.target_tile,
                        ap,
                    ),
                    &avoid,
                ),
                op,
                ap,
                mode,
            ),
            ReachKind::Ground { id, obj } => self.ground_choice(cx, *id, obj, mode, &avoid),
            ReachKind::Held { id, obj } => return self.held_choice(cx, *id, obj),
        })
    }

    fn npc_choice(
        &self,
        cx: &ActionContext<'_>,
        id: i32,
        name: &str,
        mode: ChoiceMode,
        avoid: &Avoid,
    ) -> Choice {
        let op = self.args.op.as_ref();
        let ap = self.args.approach;
        let snapshot = cx.snapshot();
        let pick = choose_npc_at(
            cx,
            id,
            Some(op),
            self.args.target_tile,
            Area::new(self.args.anchor, self.args.radius),
            avoid,
        );
        let serve = Serve::of(ap, !matches!(pick, Pick::Unreachable(_)));
        if let (Some(npc), Serve::Range(_)) = (pick.any(), serve) {
            let target = Target::npc(npc);
            return match target.walk(snapshot, serve, cx.evidence()) {
                None => npc_click(npc, name, op, target.ready(snapshot, serve)),
                Some(approach) => Choice::Walk(approach.request),
            };
        }
        match decide(pick, mode) {
            Some((npc, true)) => npc_click(npc, name, op, Target::npc(npc).operable(snapshot)),
            Some((npc, false)) => Target::npc(npc)
                .walk(snapshot, Serve::Stand { reachable: false }, cx.evidence())
                .map_or(Choice::Missing, |approach| Choice::Walk(approach.request)),
            None => Choice::Missing,
        }
    }

    fn ground_choice(
        &self,
        cx: &ActionContext<'_>,
        id: i32,
        obj: &str,
        mode: ChoiceMode,
        avoid: &Avoid,
    ) -> Choice {
        let Some(area) = selected_ground_area(
            cx,
            self.args.anchor,
            self.args.radius,
            self.args.target_tile,
        ) else {
            return Choice::Missing;
        };
        let pick = choose_ground(cx, id, self.args.target_tile, area, avoid);
        match decide(pick, mode) {
            Some((item, true)) => {
                if self.exact_ground() && item.steps != Some(0) {
                    return item.stand.map_or(Choice::Missing, |stand| {
                        Choice::Walk(walk_request(stand, 0, None, cx.evidence()))
                    });
                }
                let Some(before) = held_count(cx, id) else {
                    return Choice::Missing;
                };
                Choice::Click(
                    InteractReq::Obj {
                        x: item.tile.x,
                        z: item.tile.z,
                        level: item.tile.level,
                        id: Some(item.def.id),
                        name: Some(obj.to_string()),
                        action: self.args.op.to_string(),
                    },
                    Some(AvoidKey::Ground(GroundKey {
                        id: item.def.id,
                        tile: item.tile,
                    })),
                    before,
                    item.steps == Some(0),
                )
            }
            Some((item, false)) => Target::ground(item.tile)
                .walk(
                    cx.snapshot(),
                    Serve::Stand { reachable: false },
                    cx.evidence(),
                )
                .map_or(Choice::Missing, |approach| Choice::Walk(approach.request)),
            None => Choice::Missing,
        }
    }

    fn held_choice(
        &self,
        cx: &ActionContext<'_>,
        id: i32,
        obj: &str,
    ) -> Result<Choice, ActionError> {
        let op = self.args.op.as_ref();
        let Some(inventory) = cx.snapshot().inventory() else {
            return Ok(Choice::Missing);
        };
        let mut selected = None;
        let mut before = 0;
        for item in inventory.value {
            if item.def.id != id {
                continue;
            }
            before += item.count;
            if selected.is_none() && item.count > 0 {
                selected = Some(item);
            }
        }
        let Some(item) = selected else {
            return Ok(Choice::Missing);
        };
        if !offers_op(item.actions.iter(), op) {
            return Err(ActionError::Unavailable(Arc::from(
                "held item does not offer the authored operation",
            )));
        }
        Ok(Choice::Click(
            InteractReq::Held {
                name: obj.to_string(),
                action: op.to_string(),
                slot: Some(item.slot),
                target_item_id: Some(item.def.id),
            },
            None,
            before,
            false,
        ))
    }
}

fn npc_click(npc: &api::snapshot::NpcView, name: &str, op: &str, in_range: bool) -> Choice {
    Choice::Click(
        InteractReq::Npc {
            name: name.to_string(),
            action: op.to_string(),
            index: Some(npc.index as i32),
        },
        Some(AvoidKey::Npc(npc.index)),
        0,
        in_range,
    )
}

/// An approach-trigger target needs no reachable stand: the engine serves its
/// click from range, so `strict` (a proven reachable stand) does not apply.
fn loc_choice(
    cx: &ActionContext<'_>,
    pick: Pick<&api::snapshot::LocView>,
    op: &str,
    ap: ApproachMode,
    mode: ChoiceMode,
) -> Choice {
    let snapshot = cx.snapshot();
    let serve = Serve::of(ap, !matches!(pick, Pick::Unreachable(_)));
    let ap_on = matches!(serve, Serve::Range(_));
    match decide(
        pick,
        ChoiceMode {
            strict: mode.strict && !ap_on,
            ..mode
        },
    ) {
        Some((loc, _)) => Choice::Click(
            InteractReq::Loc {
                x: loc.tile.x,
                z: loc.tile.z,
                level: loc.tile.level,
                action: op.to_string(),
                id: Some(loc.id),
            },
            Some(AvoidKey::Tile(loc.tile)),
            0,
            Target::loc(loc).ready(snapshot, serve),
        ),
        None => Choice::Missing,
    }
}

/// The scene target and the reach it must have, as one operand of `target_available`.
pub struct AvailabilityQuery<'a> {
    pub kind: &'a ReachKind,
    pub op: &'a str,
    pub radius: i32,
    pub anchor: Option<WorldTile>,
    pub target_tile: Option<WorldTile>,
    pub approach: ApproachMode,
}

/// Whether a scene target has a reachable candidate in its area. Held items
/// are available while the pack offers the authored operation. A loc or NPC
/// with an approach trigger needs only to be in the area: its click is served
/// from range, so a target across water or behind a railing counts.
pub fn target_available(cx: &ActionContext<'_>, query: AvailabilityQuery<'_>) -> bool {
    let AvailabilityQuery {
        kind,
        op,
        radius,
        anchor,
        target_tile,
        approach,
    } = query;
    let none = Avoid::default();
    match kind {
        ReachKind::Ground { id, .. } => ground_available(cx, *id, radius, anchor, target_tile),
        ReachKind::Held { id, .. } => held_offers_op(cx, *id, op),
        ReachKind::Loc { id, name } => near_pick_available(
            choose_loc(
                cx,
                LocQuery {
                    id: *id,
                    name: name.as_deref(),
                    op: Some(op),
                    target_tile,
                },
                loc_area(anchor, PROBE_RADIUS, target_tile, approach),
                &none,
            ),
            approach,
        ),
        ReachKind::Name { name } => choose_loc(
            cx,
            LocQuery {
                id: None,
                name: Some(name),
                op: Some(op),
                target_tile,
            },
            loc_area(anchor, radius, target_tile, approach),
            &none,
        )
        .usable()
        .is_some(),
        ReachKind::Npc { id, .. } => near_pick_available(
            choose_npc_at(
                cx,
                *id,
                Some(op),
                target_tile,
                Area::new(anchor, radius),
                &none,
            ),
            approach,
        ),
    }
}

fn ground_available(
    cx: &ActionContext<'_>,
    id: i32,
    radius: i32,
    anchor: Option<WorldTile>,
    target_tile: Option<WorldTile>,
) -> bool {
    let none = Avoid::default();
    selected_ground_area(cx, anchor, radius, target_tile)
        .map(|area| choose_ground(cx, id, target_tile, area, &none))
        .unwrap_or(Pick::None)
        .usable()
        .is_some()
}

/// A loc or NPC pick counts as available: with an approach trigger any match
/// in the area does, else only a match not known to be unreachable.
fn near_pick_available<T>(pick: Pick<T>, approach: ApproachMode) -> bool {
    if approach != ApproachMode::Never {
        pick.any().is_some()
    } else {
        pick.usable().is_some()
    }
}

/// Whether the pack holds an item `id` that offers the authored operation.
fn held_offers_op(cx: &ActionContext<'_>, id: i32, op: &str) -> bool {
    let Some(inventory) = cx.snapshot().inventory() else {
        return false;
    };
    inventory
        .value
        .iter()
        .any(|item| item.def.id == id && item.count > 0 && offers_op(item.actions.iter(), op))
}

/// Whether any action in `actions` names `op`, ignoring ASCII case.
fn offers_op<'a>(actions: impl Iterator<Item = &'a Option<String>>, op: &str) -> bool {
    actions
        .flatten()
        .any(|action| action.eq_ignore_ascii_case(op))
}

/// The chooser area for a loc. An approach loc pinned to an exact tile with no
/// anchor may lie anywhere in the scene: the tile names it, and the server
/// serves the click from [`APPROACH_RANGE`], which can exceed the player probe.
pub fn loc_area(
    anchor: Option<WorldTile>,
    radius: i32,
    target_tile: Option<WorldTile>,
    approach: ApproachMode,
) -> Area {
    if approach != ApproachMode::Never && anchor.is_none() && target_tile.is_some() {
        Area::new(None, 0)
    } else {
        Area::new(anchor, radius)
    }
}
