use super::args::{Phase, ReachKind};
use super::chooser::{choose_npc, Area};
use super::ground::{choose_ground, selected_ground_area};
use super::machine::Reach;
use super::walk::walk_request;
use super::DOOR_WAIT_MS;
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError};
use crate::reach_rules::{loc_walk_id, Serve, Target};
use api::snapshot::LocView;
use api::WorldTile;
use std::sync::Arc;

impl Reach {
    pub(super) fn clear_door(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        let Some(locs) = cx.snapshot().locs() else {
            return Err(ActionError::Failed(Arc::from("no locs")));
        };
        let Some(door) = nearest_door(&locs.value) else {
            return Err(ActionError::Failed(Arc::from("no door")));
        };
        if api::query::door_is_open(door.actions.iter().flatten().map(String::as_str)) {
            return self.walk_to_target(cx);
        }
        let (id, tile) = (door.id, door.tile);
        self.approach_door(id, tile, cx)
    }

    /// Open door `id` on `tile` from here when the reach capability says it is
    /// operable, else walk to the tile its wall rule names ([`Target::walk`]:
    /// the facing tile, or the wall's own tile from another side). A door that
    /// is gone is not in the way: walk on to the target.
    pub(super) fn approach_door(
        &mut self,
        id: i32,
        tile: WorldTile,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let snapshot = cx.snapshot();
        let Some(locs) = snapshot.locs() else {
            return self.walk_to_target(cx);
        };
        let Some(door) = locs
            .value
            .iter()
            .find(|loc| loc.id == id && loc.tile == tile)
        else {
            return self.walk_to_target(cx);
        };
        let approach =
            Target::loc(door).walk(snapshot, Serve::Stand { reachable: true }, cx.evidence());
        let Some(approach) = approach else {
            return self.open_door(id, tile, cx);
        };
        self.begin_walk(approach.request, Some((id, tile)), cx)
    }

    pub(super) fn open_door(
        &mut self,
        id: i32,
        tile: WorldTile,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let snapshot = cx.snapshot();
        let locs = snapshot
            .locs()
            .ok_or_else(|| ActionError::Failed(Arc::from("no locs")))?;
        let Some(door) = locs
            .value
            .iter()
            .find(|loc| loc.id == id && loc.tile == tile)
        else {
            return self.walk_to_target(cx);
        };
        if api::query::door_is_open(door.actions.iter().flatten().map(String::as_str)) {
            return self.walk_to_target(cx);
        }
        // The capability's verdict decides (`Target::operable`): a straight wall
        // the engine models is operated only from the sides its wall rule
        // accepts, so a tile on the refused side stays refused however near.
        if !Target::loc(door).operable(snapshot) {
            return Err(ActionError::Failed(Arc::from(
                "door approach not reachable",
            )));
        }
        let op = door_open_op(door)?;
        // The door is now operable from here: the walk through it is a new one.
        self.recovery = None;
        cx.emit(InteractReq::Loc {
            x: tile.x,
            z: tile.z,
            level: tile.level,
            action: op,
            id: Some(id),
        })?;
        self.phase = Phase::WaitDoor { door: tile };
        self.deadline_ms = cx.active_now().as_millis() as u64 + DOOR_WAIT_MS;
        Ok(())
    }

    pub(super) fn walk_to_target(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        if self.exact_ground() {
            return self.walk_to_exact_ground(cx);
        }
        let clicked = self.clicked_loc;
        let target = clicked
            .map(|(_, tile)| tile)
            .or_else(|| self.fallback_target(cx));
        let target = target.ok_or_else(|| ActionError::Failed(Arc::from("no reach target")))?;
        // A clicked loc only gets footprint intent when the shared approach
        // model recognizes it. Doors and other non-footprint locs retain the
        // tile-anchor fallback instead of waiting for a footprint that cannot exist.
        let loc_id = clicked.and_then(|(id, tile)| clicked_loc_walk_id(cx, id, tile));
        self.walk_to(target, loc_id, cx)
    }

    /// An exact ground target walks to its legal stand, with no footprint.
    fn walk_to_exact_ground(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        let ReachKind::Ground { id, .. } = self.args.kind else {
            unreachable!("exact ground kind");
        };
        let area = selected_ground_area(
            cx,
            self.args.anchor,
            self.args.radius,
            self.args.target_tile,
        )
        .ok_or_else(|| ActionError::Unavailable("ground area is not ready".into()))?;
        let stand = choose_ground(
            cx,
            id,
            self.args.target_tile,
            area,
            &self.avoid.at(cx.evidence().tick),
        )
        .reachable()
        .and_then(|choice| choice.stand)
        .ok_or_else(|| ActionError::Unavailable("exact ground target has no legal stand".into()))?;
        self.walk_with(walk_request(stand, 0, None, cx.evidence()), cx)
    }

    /// The walk target when no loc was clicked: the nearest live candidate of
    /// the reach kind, or the anchor for the other kinds.
    fn fallback_target(&self, cx: &ActionContext<'_>) -> Option<WorldTile> {
        let avoid = self.avoid.at(cx.evidence().tick);
        match &self.args.kind {
            ReachKind::Npc { id, .. } => choose_npc(
                cx,
                *id,
                Some(&self.args.op),
                Area::new(self.args.anchor, self.args.radius),
                &avoid,
            )
            .any()
            .map(|npc| npc.network),
            ReachKind::Ground { id, .. } => choose_ground(
                cx,
                *id,
                self.args.target_tile,
                selected_ground_area(
                    cx,
                    self.args.anchor,
                    self.args.radius,
                    self.args.target_tile,
                )?,
                &avoid,
            )
            .any()
            .map(|item| item.tile),
            _ => self.args.anchor,
        }
    }
}

/// The nearest door or gate that offers Open, or is open already.
fn nearest_door(locs: &[LocView]) -> Option<&LocView> {
    locs.iter()
        .filter(|loc| door_like(loc))
        .min_by_key(|loc| loc.distance)
}

/// A door or gate with an Open operation, or one whose state reads as open.
fn door_like(loc: &LocView) -> bool {
    (loc.actions
        .iter()
        .flatten()
        .any(|op| op.eq_ignore_ascii_case("open"))
        || api::query::door_is_open(loc.actions.iter().flatten().map(String::as_str)))
        && loc.name.as_deref().is_some_and(is_door_name)
}

fn is_door_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("door") || name.contains("gate")
}

fn door_open_op(door: &LocView) -> Result<String, ActionError> {
    Ok(door
        .actions
        .iter()
        .flatten()
        .find(|op| op.eq_ignore_ascii_case("open"))
        .ok_or_else(|| ActionError::Failed(Arc::from("door has no Open operation")))?
        .clone())
}

fn clicked_loc_walk_id(cx: &ActionContext<'_>, id: i32, tile: WorldTile) -> Option<i32> {
    let locs = cx.snapshot().locs()?;
    let loc = locs
        .value
        .iter()
        .find(|loc| loc.id == id && loc.tile == tile)?;
    loc_walk_id(loc)
}

/// A door or gate on `tile` that still offers Open. An unobserved scene
/// counts as shut.
pub(super) fn door_shut_at(cx: &ActionContext<'_>, tile: WorldTile) -> bool {
    let Some(locs) = cx.snapshot().locs() else {
        return true;
    };
    locs.value.iter().any(|loc| shut_door_at(loc, tile))
}

fn shut_door_at(loc: &LocView, tile: WorldTile) -> bool {
    loc.tile == tile
        && loc.name.as_deref().is_some_and(is_door_name)
        && !api::query::door_is_open(loc.actions.iter().flatten().map(String::as_str))
        && loc
            .actions
            .iter()
            .flatten()
            .any(|op| op.eq_ignore_ascii_case("open"))
}
