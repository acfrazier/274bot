//! Compile-time helpers and argument types shared by the Quester step families.

use crate::native::{ActionError, ActionHandle, NativeActions, NativeMachine};
use crate::quester::compile::{CompileContext, CompileError, StepContext, StepOutcome};
use api::quest_progress::EvidenceStamp;
use api::selected::Truth;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester) struct NoArgs {}
pub(in crate::quester) const MANUAL_MOVEMENT_MESSAGE: &str = "cancelled by user input";
/// Shared idle bound for one attempt inside a finite inventory-count loop.
/// Active primary animations keep the current attempt alive.
pub(super) const ACTION_ROUND_MS: u64 = 8_000;

pub(in crate::quester) fn manual_movement_message() -> Arc<str> {
    static REASON: std::sync::LazyLock<Arc<str>> =
        std::sync::LazyLock::new(|| Arc::from(MANUAL_MOVEMENT_MESSAGE));
    Arc::clone(&REASON)
}

pub(super) fn resolve_obj(cx: &CompileContext<'_>, alias: &str) -> Result<i32, CompileError> {
    cx.selected
        .item_by_alias(alias)
        .map(|item| item.id)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))
}

pub(super) fn resolve_npc(cx: &CompileContext<'_>, alias: &str) -> Result<i32, CompileError> {
    cx.selected
        .npc_by_config(alias)
        .map(|row| row.id)
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(alias))
}

pub(super) fn resolve_loc(cx: &CompileContext<'_>, alias: &str) -> Result<i32, CompileError> {
    cx.selected
        .loc_by_config(alias)
        .map(|row| row.id)
        .ok_or_else(|| CompileError::code("unresolved-loc").with_detail(alias))
}

pub(super) fn truth(value: bool) -> Truth {
    if value {
        Truth::True
    } else {
        Truth::False
    }
}

pub(in crate::quester) fn validate_tile(tile: [i32; 3], source: &str) -> Result<(), CompileError> {
    if source.trim().is_empty() {
        return Err(CompileError::code("tile-source-required"));
    }
    validate_tile_coordinates(tile)
}

pub(super) fn validate_tile_coordinates(tile: [i32; 3]) -> Result<(), CompileError> {
    if !(0..=16383).contains(&tile[0])
        || !(0..=16383).contains(&tile[1])
        || !(0..=3).contains(&tile[2])
    {
        return Err(CompileError::code("invalid-tile"));
    }
    Ok(())
}

pub(super) fn anchor_tile(anchor: Option<&AnchorArg>) -> Result<Option<WorldTile>, CompileError> {
    anchor
        .map(|a| {
            validate_tile(a.tile, &a.source)?;
            Ok(WorldTile {
                x: a.tile[0],
                z: a.tile[1],
                level: a.tile[2],
            })
        })
        .transpose()
}

pub(super) fn offered(ops: &[String], op: &str) -> Result<(), CompileError> {
    if ops.iter().any(|offered| offered.eq_ignore_ascii_case(op)) {
        Ok(())
    } else {
        Err(CompileError::code("unavailable-op"))
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct AnchorArg {
    /// Authored destination tile as x, z, level.
    pub(crate) tile: [i32; 3],
    /// Source citation for the authored destination; required by compilation.
    #[serde(default)]
    pub(crate) source: String,
}

/// A host poll as an early return of a step pass: a pending or failed poll ends the pass with
/// that poll, and a value continues it.
pub(super) fn yielded<T>(
    poll: Poll<Result<T, ActionError>>,
) -> Result<T, Poll<Result<StepOutcome, ActionError>>> {
    match poll {
        Poll::Pending => Err(Poll::Pending),
        Poll::Ready(Err(error)) => Err(Poll::Ready(Err(error))),
        Poll::Ready(Ok(value)) => Ok(value),
    }
}

/// The outcome of a step that finished on the evidence observed now.
pub(super) fn completed_step(cx: &crate::native::ActionContext<'_>) -> StepOutcome {
    StepOutcome {
        progress: None,
        evidence: cx.evidence(),
        receipt: None,
    }
}

/// The step outcome of a single native action that finished with `evidence`.
pub(super) fn action_step_outcome(evidence: EvidenceStamp) -> StepOutcome {
    StepOutcome {
        progress: None,
        evidence,
        receipt: None,
    }
}

/// Polls the native action a single-action step holds; a missing action is cancelled.
pub(super) fn poll_held_action<M: NativeMachine<Output = EvidenceStamp>>(
    action: Option<&ActionHandle<M>>,
    cx: &mut StepContext<'_, '_>,
) -> Poll<Result<StepOutcome, ActionError>> {
    let Some(handle) = action else {
        return Poll::Ready(Err(ActionError::Cancelled));
    };
    cx.tick
        .actions
        .poll(handle, &mut cx.tick.cx)
        .map(|result| result.map(action_step_outcome))
}

/// Cancels the native action a single-action step holds, if it still holds one.
pub(super) fn cancel_held_action<M: NativeMachine>(
    action: &mut Option<ActionHandle<M>>,
    actions: &mut NativeActions,
) {
    if let Some(handle) = action.take() {
        actions.cancel(handle);
    }
}
