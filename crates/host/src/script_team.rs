//! Host side of the in-process team hub. A slot is invisible to the hub until
//! its script queues its first `Join`; from then on its run state is mirrored
//! into the hub every frame. A solo slot never locks the hub: the flag on its
//! arm gates every call here. A membership belongs to the script runtime
//! generation that joined: a later run never reads it or keeps its signals.
use crate::SlotArm;
use api::host_log;
use api::hostlog::{Category, Level};
use script::interact::{InteractReq, QueuedInteract};
#[cfg(any(test, feature = "js", feature = "luau"))]
use script::team::TeamSnapshot;
use script::team::{canonical_account_name, MemberState, TeamHub, TeamOp};
use script::RunState;
use std::sync::atomic::Ordering;

/// The hub's key for a slot: the canonical account name.
fn account(name: &str) -> String {
    canonical_account_name(name)
}

/// What a slot's run means to its team. Waiting inside a native `walk`,
/// `bank` or `shop` await is still `Running`, so such a member stays active.
/// `held` is any host freeze: not in game, session not ready, or a guardian.
pub(crate) fn member_state(run: RunState, held: bool) -> MemberState {
    match run {
        RunState::Running if !held => MemberState::Active,
        RunState::Running | RunState::Starting | RunState::Paused => MemberState::Suspended,
        RunState::Idle | RunState::Stopping | RunState::Error => MemberState::Absent,
    }
}

/// One frame's mirror of a slot into the hub: applies the team rows its script
/// queued (the first `Join` starts tracking) and records its present state.
/// `run` is the slot's state and runtime generation after this frame's tick,
/// `None` without a slot.
pub(crate) fn sync(
    hub: &TeamHub,
    arm: &SlotArm,
    name: &str,
    run: Option<(RunState, u64)>,
    held: bool,
    rows: &mut Vec<QueuedInteract>,
) {
    let queued = rows
        .iter()
        .any(|queued| matches!(queued.req, InteractReq::Team(_)));
    if !queued && !arm.team_tracked.load(Ordering::Acquire) {
        return;
    }
    let generation = run.map(|(_, generation)| generation);
    revoke_other_run(hub, arm, name, generation);
    let account = account(name);
    let state = run.map_or(MemberState::Absent, |(run, _)| member_state(run, held));
    if queued {
        let mut ops = Vec::new();
        *rows = std::mem::take(rows)
            .into_iter()
            .filter_map(|queued| match queued.req {
                InteractReq::Team(op) => {
                    ops.push(op);
                    None
                }
                _ => Some(queued),
            })
            .collect();
        for op in ops {
            let joins = matches!(op, TeamOp::Join { .. });
            if let Err(error) = hub.apply(&account, op, state) {
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    slot = name,
                    "team write refused: {error}"
                );
            }
            if joins {
                arm.team_run
                    .store(generation.unwrap_or_default(), Ordering::Relaxed);
            }
            arm.team_tracked
                .store(hub.tracks(&account), Ordering::Release);
        }
    }
    if !arm.team_tracked.load(Ordering::Acquire) {
        return;
    }
    if state == MemberState::Absent {
        retire(hub, arm, name);
    } else {
        hub.set_state(&account, state);
    }
}

/// Drop a membership that a different run (or no run) holds: a run never
/// inherits a dead run's team or keeps its signals alive.
fn revoke_other_run(hub: &TeamHub, arm: &SlotArm, name: &str, generation: Option<u64>) {
    if arm.team_tracked.load(Ordering::Acquire)
        && generation != Some(arm.team_run.load(Ordering::Relaxed))
    {
        retire(hub, arm, name);
    }
}

/// The slot's team as it reads now for the run at `generation`; `None` for a
/// solo slot or a membership another run joined, which is revoked.
#[cfg(any(test, feature = "js", feature = "luau"))]
pub(crate) fn snapshot(
    hub: Option<&TeamHub>,
    arm: Option<&SlotArm>,
    name: &str,
    generation: u64,
) -> Option<TeamSnapshot> {
    let (hub, arm) = hub.zip(arm)?;
    if !arm.team_tracked.load(Ordering::Acquire) {
        return None;
    }
    revoke_other_run(hub, arm, name, Some(generation));
    arm.team_tracked
        .load(Ordering::Acquire)
        .then(|| hub.snapshot(&account(name)))
        .flatten()
}

/// The slot's session ended: its run, if kept, waits for the relog.
pub(crate) fn suspend(hub: &TeamHub, arm: &SlotArm, name: &str) {
    if arm.team_tracked.load(Ordering::Acquire) {
        hub.set_state(&account(name), MemberState::Suspended);
    }
}

/// The slot's run is over or the slot is gone: leave the team.
pub(crate) fn retire(hub: &TeamHub, arm: &SlotArm, name: &str) {
    if arm.team_tracked.swap(false, Ordering::AcqRel) {
        hub.leave(&account(name));
    }
}

/// A Stop ended the run: leave the team even while no slot thread observes,
/// so an offline member does not stay suspended in the hub. The arm's flag
/// then clears on its next sync, whose run no longer matches.
pub(crate) fn forget(hub: &TeamHub, name: &str) {
    hub.leave(&account(name));
}

#[cfg(test)]
#[path = "script_team_tests.rs"]
mod tests;
