use super::emit::PendingEmit;
use super::exec::{walk_near, walk_reach};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, WalkOptions};
use api::query::SceneReachOptions;
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::task::Poll;

#[derive(Default)]
pub struct ApproachState {
    pub walk: Option<ActionHandle<Walk>>,
    pub(super) modal_emit: PendingEmit,
    pub approached: bool,
    pub reach_failed: bool,
    pub consecutive_fails: u8,
    /// A walk in this approach ended `WalkEnd::Relocated`.
    pub(super) relocated: bool,
}

impl ApproachState {
    pub(super) fn reset(&mut self) {
        self.walk = None;
        self.approached = false;
        self.reach_failed = false;
        self.consecutive_fails = 0;
        self.relocated = false;
    }
}

#[derive(Clone, Copy)]
pub(super) struct ApproachGoal {
    pub tile: Option<WorldTile>,
    pub radius: i32,
    pub require_reach: bool,
    pub loc_id: Option<i32>,
}

pub(super) fn close_open_modal(
    emit: &mut PendingEmit,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
) -> bool {
    let open = cx
        .snapshot()
        .main_modal()
        .is_some_and(|m| m.value.root >= 0);
    if open {
        emit.send_swallowed(actions, cx, InteractReq::CloseModal);
    }
    open
}

pub(super) fn poll_approach(
    state: &mut ApproachState,
    goal: ApproachGoal,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
    walk_opts: WalkOptions,
) -> Result<bool, ActionError> {
    if state.modal_emit.busy() {
        state.modal_emit.poll(actions, cx);
        return Ok(false);
    }
    if state.walk.is_some() {
        return poll_active_walk(state, goal, actions, cx);
    }
    let Some(dest) = goal.tile else {
        return Ok(true);
    };
    let snapshot = cx.snapshot();
    let in_radius = within_radius(&snapshot, dest, goal.radius);
    let use_reach = goal.require_reach && !state.reach_failed;
    let reachable = !use_reach || state.approached || scene_can_reach(&snapshot, dest);
    if in_radius && reachable {
        return Ok(true);
    }
    if close_open_modal(&mut state.modal_emit, actions, cx) {
        return Ok(false);
    }
    let req = if use_reach {
        walk_reach(dest, goal.radius, goal.loc_id, walk_opts, cx.evidence())
    } else {
        walk_near(dest, goal.radius, walk_opts, cx.evidence())
    };
    state.walk = Some(actions.begin::<Walk>(req, cx)?);
    Ok(false)
}

fn poll_active_walk(
    state: &mut ApproachState,
    goal: ApproachGoal,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
) -> Result<bool, ActionError> {
    let poll = actions.poll(state.walk.as_ref().expect("active walk"), cx);
    match poll {
        Poll::Pending => Ok(false),
        Poll::Ready(Ok(receipt)) => {
            state.walk = None;
            let relocated = matches!(receipt.end, crate::native::WalkEnd::Relocated(_));
            state.relocated |= relocated;
            if receipt.end == crate::native::WalkEnd::Arrived {
                state.approached = true;
                state.consecutive_fails = 0;
                return Ok(true);
            }
            if goal.require_reach && !state.reach_failed {
                state.reach_failed = true;
                return Ok(false);
            }
            let snap = cx.snapshot();
            if goal
                .tile
                .is_some_and(|dest| within_radius(&snap, dest, goal.radius.max(5)))
            {
                state.approached = true;
                state.consecutive_fails = 0;
                return Ok(true);
            }
            state.consecutive_fails = state.consecutive_fails.saturating_add(1);
            let max_tries = if relocated { 12 } else { 4 };
            if state.consecutive_fails >= max_tries {
                let dest = goal.tile.unwrap_or(WorldTile {
                    x: 0,
                    z: 0,
                    level: 0,
                });
                return Err(ActionError::Blocked(std::sync::Arc::from(format!(
                    "walk to [{},{},{}] failed after {} tries: {:?}",
                    dest.x, dest.z, dest.level, state.consecutive_fails, receipt.end
                ))));
            }
            Ok(false)
        }
        Poll::Ready(Err(err)) => {
            state.walk = None;
            if is_recoverable_walk_err(&err) {
                return Ok(false);
            }
            Err(err)
        }
    }
}

pub(super) fn is_recoverable_walk_err(err: &ActionError) -> bool {
    matches!(err, ActionError::Held | ActionError::BudgetExhausted)
        || err.to_string().contains("moved the player")
}

fn within_radius(snapshot: &SnapshotView<'_>, dest: WorldTile, radius: i32) -> bool {
    snapshot.here().is_some_and(|h| {
        h.value.level == dest.level
            && (h.value.x - dest.x).abs().max((h.value.z - dest.z).abs()) <= radius
    })
}

#[derive(Default)]
pub struct DirectWalkState {
    emit: PendingEmit,
    last_send: Option<u64>,
    started: Option<u64>,
}

/// Drive a short intra-scene `WalkTo` click without invoking the global navpack.
pub(super) fn poll_direct_walk(
    state: &mut DirectWalkState,
    dest: WorldTile,
    radius: i32,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
) -> Result<bool, ActionError> {
    if state.emit.busy() {
        state.emit.poll(actions, cx);
        return Ok(false);
    }
    let now = cx.evidence().tick;
    let started = *state.started.get_or_insert(now);
    let snap = cx.snapshot();
    if within_radius(&snap, dest, radius) {
        return Ok(true);
    }
    if now.saturating_sub(started) > 120 {
        return Err(ActionError::Blocked(std::sync::Arc::from(format!(
            "direct walk to [{},{},{}] timed out",
            dest.x, dest.z, dest.level
        ))));
    }
    if close_open_modal(&mut state.emit, actions, cx) {
        return Ok(false);
    }
    if state.last_send.is_none_or(|t| now.saturating_sub(t) >= 4)
        && state.emit.send(
            actions,
            cx,
            InteractReq::WalkTo {
                x: dest.x,
                z: dest.z,
                level: dest.level,
            },
        )
    {
        state.last_send = Some(now);
    }
    Ok(false)
}

fn scene_can_reach(snapshot: &SnapshotView<'_>, dest: WorldTile) -> bool {
    let Some(reach) = snapshot.reach().map(|r| r.value) else {
        return true;
    };
    reach.can_reach(
        dest,
        &SceneReachOptions {
            max_steps: Some(400),
            adjacent_ok: true,
        },
    )
}
