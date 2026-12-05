//! Deriving a fleet row's facts from the host statuses and the front end's
//! walk arms, and the single phase derivation.

use std::collections::HashMap;
use std::sync::{Arc, TryLockError};
use std::time::Instant;

use api::lifecycle::LoginRefusal;
use host_play::{Play, SlotArm, SlotStatus, StartupPhase};

use crate::login_notice::LoginFailure;
use crate::scripts::ScriptRunState as RunState;

use super::fleet_row::FleetRow;
use super::phases::{Phase, QueuePlace};
use super::refresh::{find_status, Inputs, RowState, WalkRoutes};
use super::script::parked;
use super::text::{capped, same_capped};

/// The host facts a row derivation reads once.
struct RowFacts<'a> {
    status: Option<&'a SlotStatus>,
    arm: Option<Arc<SlotArm>>,
    lifetime: u64,
    new_lifetime: bool,
    old_refusal: Option<LoginRefusal>,
    login_refusal: Option<LoginRefusal>,
    phase: Phase,
    retrying: bool,
    guard_parked: bool,
    queue: Option<QueuePlace>,
    script: RunState,
    /// Whether the current Running script's native status is parked.
    script_parked: bool,
    /// The script run's published walk destination is live (tied to the run:
    /// a destination left on the row after the run ended is not a walk).
    script_walk: bool,
    /// A WalkTo walk is armed on the front end for this bot. It belongs to
    /// no script run, so a script Stop leaves it visible.
    manual_walk: bool,
    world: Option<u16>,
    connected: bool,
}

impl<'a> RowFacts<'a> {
    fn gather(row: &FleetRow, state: &mut RowState, input: &Inputs<'a>) -> Self {
        let status = find_status(input.statuses, &row.name, &mut state.hint);
        let arm = input.play.and_then(|play| play.arm(&row.name));
        let lifetime = arm.as_ref().map_or(0, |arm| arm.lifetime_id());
        let new_lifetime = std::mem::replace(&mut state.lifetime, lifetime) != lifetime;
        let old_refusal = row.login_refusal;
        let login_refusal = arm.as_ref().and_then(|arm| arm.login_refusal());
        let (phase, retrying, guard_parked) = phase_of(status, arm.as_deref());
        let queue = queue_of(&row.name, phase, login_refusal, status, input.start_places);
        let script = script_of(input.play, arm.is_some(), &row.name);
        let script_parked = script == RunState::Running && script_parked_of(input.play, &row.name);
        let script_walk = script.is_live() && status.is_some_and(|s| s.script_walk().is_some());
        let manual_walk = manual_walk_of(row, input.walks);
        Self {
            status,
            arm,
            lifetime,
            new_lifetime,
            old_refusal,
            login_refusal,
            phase,
            retrying,
            guard_parked,
            queue,
            script,
            script_parked,
            script_walk,
            manual_walk,
            world: status.and_then(|s| s.world),
            connected: status.is_some_and(|s| s.connected),
        }
    }
}

/// Derive `row`'s facts from the host and the front end's walk arms.
/// Returns whether any changed (the caller then rebuilds the label).
pub(crate) fn update_row(row: &mut FleetRow, state: &mut RowState, input: &Inputs<'_>) -> bool {
    let facts = RowFacts::gather(row, state, input);
    let mut changed = apply_facts(row, &facts);
    changed |= refresh_error(row, &facts);
    changed |= refresh_notice(row, state, &facts, input.now);
    changed
}

fn apply_facts(row: &mut FleetRow, facts: &RowFacts<'_>) -> bool {
    if (
        row.world,
        row.phase,
        row.queue,
        row.login_refusal,
        row.retrying,
        row.guard_parked,
        row.connected,
        row.script,
        row.parked,
        row.script_walk,
        row.manual_walk,
    ) != (
        facts.world,
        facts.phase,
        facts.queue,
        facts.login_refusal,
        facts.retrying,
        facts.guard_parked,
        facts.connected,
        facts.script,
        facts.script_parked,
        facts.script_walk,
        facts.manual_walk,
    ) {
        row.world = facts.world;
        row.phase = facts.phase;
        row.queue = facts.queue;
        row.login_refusal = facts.login_refusal;
        row.retrying = facts.retrying;
        row.guard_parked = facts.guard_parked;
        row.connected = facts.connected;
        row.script = facts.script;
        row.parked = facts.script_parked;
        row.script_walk = facts.script_walk;
        row.manual_walk = facts.manual_walk;
        return true;
    }
    false
}

/// The retained error. The host clearing it for a retry keeps it as the
/// last error; a new worker lifetime, a held refusal, or a ready or offline
/// phase drops it.
fn refresh_error(row: &mut FleetRow, facts: &RowFacts<'_>) -> bool {
    let current_error = facts
        .status
        .filter(|s| !(s.login_refusal.is_some() && facts.login_refusal.is_none()))
        .and_then(|s| s.error.as_deref());
    match current_error {
        Some(error) => {
            if !same_capped(row.error.as_deref(), error) {
                row.error = Some(capped(error));
                return true;
            }
            false
        }
        None if facts.new_lifetime
            || facts.old_refusal.is_some()
            || matches!(facts.phase, Phase::Ready | Phase::Offline) =>
        {
            row.error.take().is_some()
        }
        None => false,
    }
}

/// The login notice. A final refusal is the row's persistent state, not a
/// timed login notice; a new explicit attempt clears the refusal at the
/// owner.
fn refresh_notice(
    row: &mut FleetRow,
    state: &mut RowState,
    facts: &RowFacts<'_>,
    now: Instant,
) -> bool {
    if facts.login_refusal.is_some() {
        let mut changed = state.notice.take().is_some();
        changed |= row.login_notice.take().is_some();
        return changed;
    }
    let failure = facts
        .status
        .filter(|s| {
            facts.arm.is_some()
                && facts.phase != Phase::Failed
                && s.login_refusal.is_none()
                && s.startup_phase == StartupPhase::Error
                && s.error.is_some()
        })
        .and_then(|s| {
            Some(LoginFailure {
                lifetime: facts.lifetime,
                at: s.startup_phase_started,
                text: row.error.as_deref()?,
            })
        });
    let logged_in = matches!(facts.phase, Phase::Loading | Phase::Ready);
    crate::login_notice::update_slot(
        &mut state.notice,
        &mut row.login_notice,
        failure,
        logged_in,
        now,
    )
}

fn queue_of(
    name: &str,
    phase: Phase,
    login_refusal: Option<LoginRefusal>,
    status: Option<&SlotStatus>,
    start_places: &HashMap<String, QueuePlace>,
) -> Option<QueuePlace> {
    if login_refusal.is_some() {
        return None;
    }
    match phase {
        Phase::Queued | Phase::LoginError => status.and_then(QueuePlace::of),
        _ => start_places.get(name).copied(),
    }
}

fn script_of(play: Option<&Play>, arm_present: bool, name: &str) -> RunState {
    match (play, arm_present) {
        (Some(play), true) => RunState::from_script(play.script_state(name)),
        _ => RunState::Idle,
    }
}

fn script_parked_of(play: Option<&Play>, name: &str) -> bool {
    let Some(native) = play.and_then(|play| play.script_native_status(name)) else {
        return false;
    };
    parked(&native)
}

/// A WalkTo walk is armed when the front end's arm has a route. Its slot
/// thread may be stepping the walk right now: keep the last answer rather
/// than wait on the slot.
fn manual_walk_of(row: &FleetRow, walks: Option<&WalkRoutes>) -> bool {
    let Some(walk) = walks.and_then(|walks| walks.get(row.name.as_str())) else {
        return false;
    };
    match walk.try_lock() {
        Ok(walk) => walk.route.is_some(),
        Err(TryLockError::WouldBlock) => row.manual_walk,
        Err(TryLockError::Poisoned(_)) => false,
    }
}

/// The single phase derivation, with whether a login error is a retry
/// wait ([`FleetRow::retrying`]) and whether the repeat guard holds the slot
/// ([`FleetRow::guard_parked`]). `arm` is the slot's live worker lifetime:
/// its intent (not the row's last published latch) decides whether a
/// disconnected worker is parked, and whether a failed login is retried or
/// held for the operator. The guard fact is read from that same latch and
/// only on the parked branch, so a terminal worker or a row with no arm
/// never carries it: it means current guard ownership, not the last
/// published reason.
fn phase_of(status: Option<&SlotStatus>, arm: Option<&SlotArm>) -> (Phase, bool, bool) {
    let Some(s) = status else {
        return (Phase::Offline, false, false);
    };
    if s.worker_terminal.is_some() || s.terminal_startup_error().is_some() {
        return (Phase::Failed, false, false);
    }
    let Some(arm) = arm else {
        return (Phase::Offline, false, false);
    };
    connected_phase_of(s, arm)
}

fn connected_phase_of(s: &SlotStatus, arm: &SlotArm) -> (Phase, bool, bool) {
    if s.ingame {
        return (Phase::Ready, false, false);
    }
    if s.connected {
        return (Phase::Loading, false, false);
    }
    latch_phase_of(s, arm)
}

fn latch_phase_of(s: &SlotStatus, arm: &SlotArm) -> (Phase, bool, bool) {
    if let Some(reason) = arm.login_latch_reason() {
        let guard = matches!(
            reason,
            host_play::LoginLatchReason::RepeatedUnexpectedLogouts { .. }
        );
        return (Phase::LoggedOut, false, guard);
    }
    if arm.login_refusal().is_some() {
        return (Phase::LoginError, false, false);
    }
    startup_phase_of(s, arm)
}

fn startup_phase_of(s: &SlotStatus, arm: &SlotArm) -> (Phase, bool, bool) {
    match s.startup_phase {
        StartupPhase::Preparing => (Phase::Preparing, false, false),
        StartupPhase::Connecting => (Phase::Connecting, false, false),
        StartupPhase::LoadingScene | StartupPhase::Ready => (Phase::Loading, false, false),
        StartupPhase::Queueing | StartupPhase::Error => queue_startup_phase(s, arm),
    }
}

/// The queued or erroring startup. Parked on the title, an error that
/// withdrew the login still needs the operator; any other failure is history
/// once nothing wants the login any more. Still wanted, the host retries it
/// after its backoff.
fn queue_startup_phase(s: &SlotStatus, arm: &SlotArm) -> (Phase, bool, bool) {
    let stale_refusal = s.login_refusal.is_some() && arm.login_refusal().is_none();
    let failed = !stale_refusal && (s.error.is_some() || s.startup_phase == StartupPhase::Error);
    if !arm.login_wanted() {
        let phase = if failed && arm.login_held_by_error() {
            Phase::LoginError
        } else {
            Phase::LoggedOut
        };
        return (phase, false, false);
    }
    if failed {
        return (Phase::LoginError, true, false);
    }
    if !stale_refusal && QueuePlace::of(s).is_some() {
        return (Phase::Queued, false, false);
    }
    (Phase::Waiting, false, false)
}
