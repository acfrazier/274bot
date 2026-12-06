//! The execution window of one interruptible eval: claiming it, arming and
//! firing its deadline, the V8-entry fence, the watchdog's first look, and the
//! process supervisor's expired-deadline kinds. Every decision is taken under
//! the teardown mutex (see `teardown.rs`).

use super::teardown::*;
use super::*;

/// A machine pass must stop driving once teardown or a budget interrupt has
/// claimed the active execution. Pause intent alone blocks only the next
/// execution; healthy in-budget work already running is allowed to finish.
pub(super) fn machines_halted(teardown: &Mutex<Teardown>) -> bool {
    teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned")
        .state
        .halted()
}

fn begin_execution(
    teardown: &Mutex<Teardown>,
    tick: u64,
    generation: u64,
    now: Instant,
    honor_pause: bool,
) -> bool {
    teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned")
        .begin_execution(tick, generation, now, honor_pause)
}

/// Claim the next tick/recovery eval. This closes the race where Pause sees no
/// active eval immediately before the isolate thread enters a queued one.
pub(super) fn begin_interruptible_execution(
    teardown: &Mutex<Teardown>,
    tick: u64,
    generation: u64,
    now: Instant,
) -> bool {
    begin_execution(teardown, tick, generation, now, true)
}

/// Client-frame listeners belong to BotHost, not the paused ScriptRunner
/// work loop, so they remain deliverable while the operator has paused it.
pub(super) fn begin_frame_execution(
    teardown: &Mutex<Teardown>,
    tick: u64,
    generation: u64,
    now: Instant,
) -> bool {
    begin_execution(teardown, tick, generation, now, false)
}

/// Pause/resume lifecycle callbacks are allowed while ScriptRunner work is
/// paused, but their synchronous JavaScript body still has an execution bound.
pub(super) fn begin_lifecycle_hook_execution(
    teardown: &Mutex<Teardown>,
    generation: u64,
    now: Instant,
) -> bool {
    begin_execution(teardown, super::LIFECYCLE_HOOK_TICK, generation, now, false)
}

/// Finish the active eval and cancel its terminate while holding the same lock
/// Pause/watchdog use to fire it. They therefore cannot fire after this cancel
/// and leave termination armed for a later eval or `onStop`.
pub(super) fn finish_interruptible_execution(
    v8: &mut impl CancelTerminate,
    teardown: &Mutex<Teardown>,
) -> Option<InterruptedExecution> {
    let mut st = teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned");
    let interrupt = st.state.finish_execution();
    v8.cancel_terminate();
    interrupt
}

/// Cut the live eval `id` now and terminate V8 under the same lock.
pub(super) fn fire_execution_interrupt(
    teardown: &Mutex<Teardown>,
    terminate: Option<&impl Terminate>,
    id: u64,
    owner: ExecutionInterrupt,
) -> bool {
    let mut st = teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned");
    if !st.state.fire_interrupt(id, owner) {
        return false;
    }
    if let Some(handle) = terminate {
        handle.terminate();
    }
    true
}

/// A deadline that arming asks the caller to register with the supervisor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct DeadlineArm {
    pub(super) id: u64,
    pub(super) at: Instant,
}

/// First half of arming, under the lock: the deadline the caller must
/// register for the live eval, at the eval's original start plus the
/// horizon. `None` when one is registered (only the diagnostic owner may
/// change) or no live eval exists.
pub(super) fn begin_arm(
    teardown: &Mutex<Teardown>,
    owner: ExecutionInterrupt,
) -> Option<DeadlineArm> {
    let (id, started) = teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned")
        .state
        .arm_deadline(owner)?;
    Some(DeadlineArm {
        id,
        at: started + EXECUTION_WATCHDOG_HORIZON,
    })
}

/// Second half: the supervisor's answer. A refused registration cuts the
/// eval at once, with no deadline, and returns the refusal.
pub(super) fn finish_arm(
    teardown: &Mutex<Teardown>,
    terminate: &impl Terminate,
    arm: DeadlineArm,
    registration: Result<(), LoadIsolateError>,
) -> Result<(), LoadIsolateError> {
    let Err(error) = registration else {
        return Ok(());
    };
    let reason = match error {
        LoadIsolateError::SupervisorCapacity => DeadlineRefusal::Capacity,
        _ => DeadlineRefusal::Stopped,
    };
    fire_execution_interrupt(
        teardown,
        Some(terminate),
        arm.id,
        ExecutionInterrupt::NoDeadline(reason),
    );
    Err(error)
}

/// Arm the independent process supervisor against the live eval's original
/// start. Changing Pause/reset ownership never extends that deadline.
pub(super) fn arm_active_execution_deadline(
    teardown: &Mutex<Teardown>,
    terminate: &impl Terminate,
    owner: ExecutionInterrupt,
    register: impl FnOnce(u64, Instant) -> Result<(), LoadIsolateError>,
) -> Result<(), LoadIsolateError> {
    let Some(arm) = begin_arm(teardown, owner) else {
        return Ok(());
    };
    finish_arm(teardown, terminate, arm, register(arm.id, arm.at))
}

/// The V8-entry fence. A cut eval is marked consumed when this call consumed
/// the termination; a request fired after the call returned is cancelled at
/// finish and the call stays uncut.
pub(super) fn note_interrupt_consumed(
    teardown: &Mutex<Teardown>,
    consumed_by_call: impl FnOnce() -> bool,
) {
    let interrupted = teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned")
        .state
        .interrupted();
    if interrupted && consumed_by_call() {
        teardown
            .lock()
            .expect("isolate teardown state mutex is not poisoned")
            .state
            .mark_consumed();
    }
}

/// The watchdog's first look at the live eval. It reads under the lock and
/// acts after it: the eval can finish in between, which the arm and the fire
/// both re-check.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum WatchdogLook {
    /// Inside the horizon: arm the independent deadline.
    Within,
    /// Past the horizon: cut now.
    Past {
        id: u64,
        tick: u64,
        elapsed: Duration,
    },
}

pub(super) fn watchdog_look(
    teardown: &Mutex<Teardown>,
    ready: bool,
    now: Instant,
) -> Option<WatchdogLook> {
    if !ready {
        return None;
    }
    let st = teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned");
    let execution = st.state.probe()?;
    let elapsed = now.saturating_duration_since(execution.started);
    Some(if elapsed <= EXECUTION_WATCHDOG_HORIZON {
        WatchdogLook::Within
    } else {
        WatchdogLook::Past {
            id: execution.id,
            tick: execution.tick,
            elapsed,
        }
    })
}

/// One execution or hook deadline of the process supervisor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum DeadlineKind {
    Execution { id: u64, owner: ExecutionInterrupt },
    Hook,
}
