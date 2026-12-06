//! Live observations that the `interact` and `use_on` rounds judge progress and range by.

use super::common::resolve_obj;
use super::reach;
use super::s2;
use crate::native::ActionError;
use crate::quester::compile::{CompileContext, CompileError, StepContext};
use crate::reach_rules::Target;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

/// Inventory count goal used by interact and use-on repetition.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct UseOnUntil {
    /// Symbolic item config name whose count ends repetition.
    pub(super) obj: String,
    /// Fixed or journal-count-backed quantity to reach.
    pub(super) qty: s2::QuantityDocument,
}

pub(super) fn compile_until(
    args: Option<UseOnUntil>,
    cx: &CompileContext<'_>,
) -> Result<Option<(i32, s2::QuantityPlan)>, CompileError> {
    args.map(|until| {
        if matches!(&until.qty, s2::QuantityDocument::Fixed(qty) if *qty < 1) {
            return Err(CompileError::code("invalid-args"));
        }
        Ok((
            resolve_obj(cx, &until.obj)?,
            s2::compile_quantity(until.qty, cx)?,
        ))
    })
    .transpose()
}

pub(super) fn begin_until(
    until: Option<&(i32, s2::QuantityPlan)>,
    cx: &StepContext<'_, '_>,
) -> Result<Option<(i32, i32)>, ActionError> {
    let Some((id, qty)) = until else {
        return Ok(None);
    };
    match qty.evaluate_step(cx) {
        Some(qty) => Ok(Some((*id, qty))),
        None => Err(ActionError::Unavailable(Arc::from(
            "until quantity unavailable",
        ))),
    }
}

pub(super) fn inventory_count(cx: &crate::native::ActionContext<'_>, id: i32) -> Option<i32> {
    let inventory = cx.snapshot().inventory()?;
    Some(
        inventory
            .value
            .iter()
            .filter(|row| row.def.id == id)
            .fold(0i32, |total, row| total.saturating_add(row.count.max(0))),
    )
}

pub(super) fn until_reached(
    until: Option<(i32, i32)>,
    cx: &crate::native::ActionContext<'_>,
) -> bool {
    let Some((id, qty)) = until else {
        return false;
    };
    inventory_count(cx, id).is_some_and(|count| count >= qty)
}

pub(super) fn primary_animation_active(cx: &crate::native::ActionContext<'_>) -> bool {
    cx.snapshot()
        .local_player()
        .is_some_and(|player| player.value.player.actor.animation >= 0)
}

/// Moving or primary-animation activity observed after acceptance satisfies the
/// scene-effect gate for targets not already within interaction range.
pub(super) fn player_activity_after(
    cx: &crate::native::ActionContext<'_>,
    accepted_tick: Option<u64>,
) -> bool {
    accepted_tick.is_some_and(|tick| cx.evidence().tick > tick)
        && cx.snapshot().local_player().is_some_and(|player| {
            let actor = &player.value.player.actor;
            actor.moving || actor.animation >= 0
        })
}

pub(super) fn fresh_idle_after(
    cx: &crate::native::ActionContext<'_>,
    accepted_tick: Option<u64>,
) -> bool {
    accepted_tick.is_some_and(|tick| cx.evidence().tick > tick)
        && cx.snapshot().local_player().is_some_and(|player| {
            let actor = &player.value.player.actor;
            !actor.moving && actor.animation < 0
        })
}

/// The selector and reach of one loc range check.
pub(super) struct LocRange<'a> {
    pub(super) id: Option<i32>,
    pub(super) name: Option<&'a str>,
    pub(super) op: Option<&'a str>,
    pub(super) radius: i32,
    pub(super) target_tile: Option<WorldTile>,
    pub(super) reachable_only: bool,
}

pub(super) fn loc_within_interaction_range(
    cx: &crate::native::ActionContext<'_>,
    range: LocRange<'_>,
) -> bool {
    reach::choose_loc(
        cx,
        reach::LocQuery {
            id: range.id,
            name: range.name,
            op: range.op,
            target_tile: range.target_tile,
        },
        reach::Area::new(None, range.radius),
        &reach::Avoid::default(),
    )
    .select(range.reachable_only)
    .is_some_and(|loc| Target::loc(loc).operable(cx.snapshot()))
}

/// The chosen NPC is operable now: beside its footprint, across no wall.
pub(super) fn npc_within_interaction_range(
    cx: &crate::native::ActionContext<'_>,
    id: i32,
    op: Option<&str>,
    radius: i32,
) -> bool {
    reach::choose_npc(
        cx,
        id,
        op,
        reach::Area::new(None, radius),
        &reach::Avoid::default(),
    )
    .any()
    .is_some_and(|npc| Target::npc(npc).operable(cx.snapshot()))
}

pub(super) fn scene_target_within_interaction_range(
    cx: &crate::native::ActionContext<'_>,
    kind: &reach::ReachKind,
    op: Option<&str>,
    radius: i32,
    target_tile: Option<WorldTile>,
    reachable_only: bool,
) -> bool {
    match kind {
        reach::ReachKind::Npc { id, .. } => npc_within_interaction_range(cx, *id, op, radius),
        reach::ReachKind::Loc { id, name } => loc_within_interaction_range(
            cx,
            LocRange {
                id: *id,
                name: name.as_deref(),
                op,
                radius: if id.is_some() {
                    reach::PROBE_RADIUS
                } else {
                    radius
                },
                target_tile,
                reachable_only,
            },
        ),
        reach::ReachKind::Name { name } => loc_within_interaction_range(
            cx,
            LocRange {
                id: None,
                name: Some(name),
                op,
                radius,
                target_tile,
                reachable_only,
            },
        ),
        reach::ReachKind::Ground { .. } | reach::ReachKind::Held { .. } => false,
    }
}

pub(super) fn use_on_target_within_interaction_range(
    cx: &crate::native::ActionContext<'_>,
    kind: &str,
    target_id: i32,
    radius: i32,
    target_tile: Option<WorldTile>,
) -> bool {
    match kind {
        "loc" => loc_within_interaction_range(
            cx,
            LocRange {
                id: Some(target_id),
                name: None,
                op: None,
                radius,
                target_tile,
                reachable_only: false,
            },
        ),
        "npc" => npc_within_interaction_range(cx, target_id, None, radius),
        _ => false,
    }
}
