//! Rust-owned Baker stall sequencing: the frozen `stealCakes` loop.
//! `crate::cake_stall` owns the posted pins and row types; this module owns
//! selection, restock and stall-food predicates and the whole steal loop:
//! its exits, its waits, and the stand, refusal and lockout state local to
//! one `cake_stall` step-machine row; JavaScript only marshals the options and
//! awaits its completion.

use crate::cake_stall::BAKER_STALL;
use crate::cake_stall::{needs_cake_restock, LOCKOUT_TICKS, RESET_AFTER_REFUSALS};
use crate::machine::{AbortReason, Begin, Call, Cx, Family, Reply, Step};
use crate::scene::observed;
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::time::Duration;

mod observe;
mod state;

use observe::*;
use state::*;

/// Frozen `DEADLINE_MS`: one call steals for at most this long.
pub const DEADLINE_MS: u64 = 90_000;
/// Frozen `CLAIM_TIMEOUT_MS`: the walk to the stand.
pub const CLAIM_TIMEOUT_MS: u64 = 15_000;
/// Frozen `RESOLVE_MS`: how long a sent steal may take to resolve.
pub const RESOLVE_MS: u64 = 2_400;
/// Frozen `RESTOCK_WAIT_MS`: the wait for an emptied stall.
pub const RESTOCK_WAIT_MS: u64 = 8_000;
/// Frozen bound on the post-combat lockout wait.
pub const LOCKOUT_WAIT_MS: u64 = 12_000;

const ABORT: usize = 0;
const SHOULD_EAT: usize = 1;
const LOCKED_OUT_UNTIL: usize = 2;
const SET_STATUS: usize = 3;
const LOG: usize = 4;
const ON_STEAL: usize = 5;
const ON_RESET: usize = 6;

#[derive(Deserialize)]
pub(crate) struct CakeStallArgs {
    #[serde(default)]
    fill_to: Value,
}

#[derive(Clone, Copy)]
enum DriverPhase {
    ReportStatus,
    ReportLog,
    Handle,
    Observe {
        callbacks: bool,
        lockout: bool,
        stage: ObserveStage,
    },
    AfterEvent,
    Poll {
        callbacks: bool,
    },
}

/// The two switches an observe pass runs with.
#[derive(Clone, Copy)]
struct ObserveFlags {
    callbacks: bool,
    lockout: bool,
}

#[derive(Clone, Copy)]
enum ObserveStage {
    Abort,
    ShouldEat,
    Lockout,
    Dispatch,
}

#[derive(Clone, Copy)]
enum PendingHook {
    Abort,
    ShouldEat,
    Lockout,
    Notify,
}

/// One frozen `stealCakes` call. The existing policy runtime owns its token
/// and waits; this family owns the former JavaScript begin/next pump.
pub struct CakeStall {
    token: u64,
    step: Value,
    phase: DriverPhase,
    pending: Option<PendingHook>,
    poll_callbacks: bool,
    abort: bool,
    should_eat: bool,
    locked_out_until: i64,
}

thread_local! {
    static RUNTIME: RefCell<CakeStallRuntime> = const { RefCell::new(CakeStallRuntime::new()) };
}

#[derive(Clone, Copy)]
enum CakeStepKind {
    Observe,
    OnReset,
    OnSteal,
    WalkTo,
    Loc,
    Wait,
    Pause,
    Done,
    Aborted,
    Unknown,
}

impl CakeStall {
    fn kind(&self) -> CakeStepKind {
        match self.step.get("kind").and_then(Value::as_str).unwrap_or("") {
            "observe" => CakeStepKind::Observe,
            "on-reset" => CakeStepKind::OnReset,
            "on-steal" => CakeStepKind::OnSteal,
            "walk-to" => CakeStepKind::WalkTo,
            "loc" => CakeStepKind::Loc,
            "wait" => CakeStepKind::Wait,
            "pause" => CakeStepKind::Pause,
            "done" => CakeStepKind::Done,
            "aborted" => CakeStepKind::Aborted,
            _ => CakeStepKind::Unknown,
        }
    }

    fn begin_observe(&mut self, flags: ObserveFlags) {
        self.abort = false;
        self.should_eat = false;
        self.locked_out_until = 0;
        self.phase = DriverPhase::Observe {
            callbacks: flags.callbacks,
            lockout: flags.lockout,
            stage: ObserveStage::Abort,
        };
    }

    fn call(&mut self, hook: usize, pending: PendingHook, args: Vec<Value>) -> Step<String> {
        self.pending = Some(pending);
        Step::Call(Call { hook, args })
    }

    fn receive(&mut self, cx: &mut Cx<'_>) -> Result<(), Step<String>> {
        let Some(reply) = cx.reply() else {
            return Ok(());
        };
        match reply {
            Reply::Threw(thrown) => Err(Step::Fail(thrown)),
            Reply::Value(value) => {
                match self.pending.take() {
                    Some(PendingHook::Abort) => {
                        self.abort = script::bank::compat::truthy(&value);
                    }
                    Some(PendingHook::ShouldEat) => {
                        self.should_eat = script::bank::compat::truthy(&value);
                    }
                    Some(PendingHook::Lockout) => {
                        self.locked_out_until = value.as_i64().unwrap_or(0);
                    }
                    Some(PendingHook::Notify) | None => {}
                }
                Ok(())
            }
        }
    }

    fn advance_runtime(&mut self, lockout: bool) {
        let obs = observed::with(|scene| NativeObservation::from_scene(scene, true))
            .with_callback_values(CallbackValues {
                abort: self.abort,
                should_eat: self.should_eat,
                locked_out_until: lockout.then_some(self.locked_out_until),
            });
        self.step = RUNTIME.with(|runtime| runtime.borrow_mut().next(self.token, &obs));
        self.phase = DriverPhase::ReportStatus;
    }

    fn emit_current(&self, cx: &mut Cx<'_>) -> bool {
        let (Some(x), Some(z), Some(level)) = (
            step_i32(&self.step, "x"),
            step_i32(&self.step, "z"),
            step_i32(&self.step, "level"),
        ) else {
            return false;
        };
        match self.kind() {
            CakeStepKind::WalkTo => {
                cx.emit(InteractReq::WalkTo { x, z, level });
                true
            }
            CakeStepKind::Loc => self.emit_loc(cx, x, z, level),
            _ => false,
        }
    }

    fn emit_loc(&self, cx: &mut Cx<'_>, x: i32, z: i32, level: i32) -> bool {
        let Some(action) = self.step.get("action").and_then(Value::as_str) else {
            return false;
        };
        let Some(id) = step_i32(&self.step, "id") else {
            return false;
        };
        cx.emit(InteractReq::Loc {
            x,
            z,
            level,
            action: action.to_string(),
            id: Some(id),
        });
        true
    }

    /// One pass of the driver: `Some` ends the call's turn with that step.
    fn step_phase(&mut self, cx: &mut Cx<'_>) -> Option<Step<String>> {
        match self.phase {
            DriverPhase::ReportStatus => self.report_status(cx),
            DriverPhase::ReportLog => self.report_log(cx),
            DriverPhase::Handle => self.handle_step(cx),
            DriverPhase::AfterEvent => {
                self.begin_observe(ObserveFlags {
                    callbacks: false,
                    lockout: false,
                });
                None
            }
            DriverPhase::Poll { callbacks } => {
                self.begin_observe(ObserveFlags {
                    callbacks,
                    lockout: false,
                });
                None
            }
            DriverPhase::Observe {
                callbacks,
                lockout,
                stage,
            } => self.observe_stage(cx, ObserveFlags { callbacks, lockout }, stage),
        }
    }

    fn report_status(&mut self, cx: &Cx<'_>) -> Option<Step<String>> {
        self.phase = DriverPhase::ReportLog;
        if !cx.has(SET_STATUS) {
            return None;
        }
        let status = self.step.get("status").cloned()?;
        Some(self.call(SET_STATUS, PendingHook::Notify, vec![status]))
    }

    fn report_log(&mut self, cx: &Cx<'_>) -> Option<Step<String>> {
        self.phase = DriverPhase::Handle;
        if !cx.has(LOG) {
            return None;
        }
        let log = self.step.get("log").cloned()?;
        Some(self.call(LOG, PendingHook::Notify, vec![log]))
    }

    fn handle_step(&mut self, cx: &mut Cx<'_>) -> Option<Step<String>> {
        match self.kind() {
            CakeStepKind::Observe => {
                self.begin_observe(ObserveFlags {
                    callbacks: self.step.get("callbacks").and_then(Value::as_bool) == Some(true),
                    lockout: self.step.get("lockout").and_then(Value::as_bool) == Some(true),
                });
                None
            }
            CakeStepKind::OnReset => self.notify_hook(cx, ON_RESET),
            CakeStepKind::OnSteal => self.notify_hook(cx, ON_STEAL),
            CakeStepKind::WalkTo | CakeStepKind::Loc => self.emit_and_poll(cx),
            CakeStepKind::Pause => {
                self.read_poll_callbacks();
                self.wait_poll()
            }
            CakeStepKind::Wait => self.wait_poll(),
            CakeStepKind::Done => Some(Step::Done(self.result_text())),
            CakeStepKind::Aborted => Some(Step::Done("aborted".to_string())),
            CakeStepKind::Unknown => Some(Step::Done("no-progress".to_string())),
        }
    }

    fn result_text(&self) -> String {
        self.step
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("no-progress")
            .to_string()
    }

    fn notify_hook(&mut self, cx: &Cx<'_>, hook: usize) -> Option<Step<String>> {
        self.phase = DriverPhase::AfterEvent;
        if !cx.has(hook) {
            return None;
        }
        Some(self.call(hook, PendingHook::Notify, Vec::new()))
    }

    fn emit_and_poll(&mut self, cx: &mut Cx<'_>) -> Option<Step<String>> {
        if !self.emit_current(cx) {
            return Some(Step::Done("no-progress".to_string()));
        }
        self.read_poll_callbacks();
        self.wait_poll()
    }

    fn read_poll_callbacks(&mut self) {
        self.poll_callbacks = self.step.get("callbacks").and_then(Value::as_bool) == Some(true);
    }

    fn wait_poll(&mut self) -> Option<Step<String>> {
        self.phase = DriverPhase::Poll {
            callbacks: self.poll_callbacks,
        };
        Some(Step::Wait)
    }

    fn observe_stage(
        &mut self,
        cx: &Cx<'_>,
        flags: ObserveFlags,
        stage: ObserveStage,
    ) -> Option<Step<String>> {
        let ObserveFlags { callbacks, lockout } = flags;
        match stage {
            ObserveStage::Abort => {
                self.phase = DriverPhase::Observe {
                    callbacks,
                    lockout,
                    stage: ObserveStage::ShouldEat,
                };
                self.call_when(cx, callbacks, ABORT, PendingHook::Abort)
            }
            ObserveStage::ShouldEat => {
                self.phase = DriverPhase::Observe {
                    callbacks,
                    lockout,
                    stage: ObserveStage::Lockout,
                };
                self.call_when(
                    cx,
                    callbacks && !self.abort,
                    SHOULD_EAT,
                    PendingHook::ShouldEat,
                )
            }
            ObserveStage::Lockout => {
                self.phase = DriverPhase::Observe {
                    callbacks,
                    lockout,
                    stage: ObserveStage::Dispatch,
                };
                self.call_when(cx, lockout, LOCKED_OUT_UNTIL, PendingHook::Lockout)
            }
            ObserveStage::Dispatch => {
                self.advance_runtime(lockout);
                None
            }
        }
    }

    fn call_when(
        &mut self,
        cx: &Cx<'_>,
        want: bool,
        hook: usize,
        pending: PendingHook,
    ) -> Option<Step<String>> {
        if !want || !cx.has(hook) {
            return None;
        }
        Some(self.call(hook, pending, Vec::new()))
    }
}

impl Family for CakeStall {
    const NAME: &'static str = "cake_stall";
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &[
        "abort",
        "shouldEat",
        "lockedOutUntil",
        "setStatus",
        "log",
        "onSteal",
        "onReset",
    ];
    /// Every frozen callback is a plain call; a returned promise is a truthy
    /// value for predicates and is ignored for notifications.
    const SYNC_HOOKS: &'static [usize] = &[
        ABORT,
        SHOULD_EAT,
        LOCKED_OUT_UNTIL,
        SET_STATUS,
        LOG,
        ON_STEAL,
        ON_RESET,
    ];
    /// Begin and the first steal join the caller's turn.
    const KICK_ON_START: bool = true;
    type Args = CakeStallArgs;
    type Output = String;

    fn begin(args: CakeStallArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        let fill_to = args.fill_to.as_i64().map(|value| value as i32);
        let step = RUNTIME.with(|runtime| runtime.borrow_mut().begin(fill_to));
        let token = step.get("token").and_then(Value::as_u64).unwrap_or(0);
        Begin::Run(Self {
            token,
            step,
            phase: DriverPhase::ReportStatus,
            pending: None,
            poll_callbacks: false,
            abort: false,
            should_eat: false,
            locked_out_until: 0,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<String> {
        if let Err(step) = self.receive(cx) {
            return step;
        }
        loop {
            if let Some(step) = self.step_phase(cx) {
                return step;
            }
        }
    }

    fn abort(&mut self, _why: AbortReason) {
        RUNTIME.with(|runtime| {
            let mut runtime = runtime.borrow_mut();
            if runtime.token == self.token && runtime.phase != Phase::Idle {
                runtime.abort_runtime();
            }
        });
    }
}

pub fn on_pause() {
    RUNTIME.with(|runtime| {
        let held = runtime.borrow().held;
        runtime
            .borrow_mut()
            .set_freeze(Freeze { paused: true, held });
    });
}

pub fn on_resume() {
    RUNTIME.with(|runtime| {
        let held = runtime.borrow().held;
        runtime.borrow_mut().set_freeze(Freeze {
            paused: false,
            held,
        });
    });
}

pub fn on_hold(held: bool) {
    RUNTIME.with(|runtime| {
        let paused = runtime.borrow().paused;
        runtime.borrow_mut().set_freeze(Freeze { paused, held });
    });
}

pub fn carried_cakes() -> i32 {
    observed::with(|scene| NativeObservation::from_scene(scene, false).carried)
}

pub fn needs_cake_restock_from_snapshot(target: Option<i32>) -> bool {
    observed::with(|scene| {
        let obs = NativeObservation::from_scene(scene, false);
        let pack_full = obs.inv_size > 0 && obs.inv_len >= obs.inv_size as usize;
        needs_cake_restock(obs.carried, target, pack_full)
    })
}

pub fn on_reset() {
    RUNTIME.with(|runtime| runtime.borrow_mut().abort_runtime());
}
