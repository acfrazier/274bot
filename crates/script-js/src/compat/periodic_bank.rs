//! PeriodicBank task bookkeeping and its native bank child.
//!
//! The task owns its status callbacks and pause-aware schedule. Bank selection,
//! access, deposit, afterDeposit, and return walking belong to the native seat.

use crate::bank::compat::{read_destination, read_tile, truthy};
use crate::bank::BankCallback;
use crate::compat::phases::run_phases;
use crate::machine::{Begin, Cx, Family, NativeBankChild, Step, Thrown};
use crate::task::posted_tick;
pub(crate) use script::bank::periodic::{
    parse_bank_strategy, parse_bank_strategy_token, should_bank_now, BankStrategy,
};
use script::bank::request::{BankSeatArgs, BankSeatDestination, BankSeatOperation};
use script::task_clock::{Freeze, InstantTaskClock};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::time::Instant;

pub const FAILURE_BACKOFF_MS: u64 = 180_000;
/// Frozen `delayTicks(3)` after a failed run.
const FAIL_TICKS: u64 = 3;

struct Clocks {
    last_run: Instant,
    backoff: InstantTaskClock,
}

thread_local! {
    static CLOCKS: RefCell<Clocks> = RefCell::new(Clocks { last_run: Instant::now(), backoff: InstantTaskClock::new() });
}

impl Clocks {
    fn record(&mut self, ok: bool) {
        self.last_run = self.backoff.now();
        self.backoff.deadline =
            (!ok).then(|| self.last_run + std::time::Duration::from_millis(FAILURE_BACKOFF_MS));
    }
}

pub(crate) fn suppressed() -> bool {
    CLOCKS
        .with_borrow(|clocks| clocks.backoff.deadline.is_some() && !clocks.backoff.bound_reached())
}

pub(crate) fn minutes_since_last_bank() -> f64 {
    CLOCKS.with_borrow(|clocks| {
        clocks
            .backoff
            .now()
            .saturating_duration_since(clocks.last_run)
            .as_secs_f64()
            / 60.0
    })
}

fn update_freeze(update: impl FnOnce(&mut Freeze)) {
    CLOCKS.with_borrow_mut(|clocks| {
        let clock = &mut clocks.backoff;
        let mut freeze = Freeze {
            paused: clock.paused,
            held: clock.held,
        };
        update(&mut freeze);
        let frozen_at = clock.frozen_at;
        clock.set_freeze(freeze);
        if let Some(at) = frozen_at.filter(|_| !clock.frozen()) {
            clocks.last_run += clock.now().saturating_duration_since(at);
        }
    });
}

pub fn on_pause() {
    update_freeze(|state| state.paused = true);
}
pub fn on_resume() {
    update_freeze(|state| state.paused = false);
}
pub fn on_hold(held: bool) {
    update_freeze(|state| state.held = held);
}

const SET_STATUS: usize = 0;
const DEPOSIT: usize = 1;
const AFTER_DEPOSIT: usize = 2;
const DESTINATION: usize = 3;
const COMMON_JUNK: usize = 4;
const RETURN_TO: usize = 5;
const LOG: usize = 6;

enum TaskPhase {
    Status,
    Destination,
    CommonJunk,
    ReturnTo,
    Run {
        child: Box<NativeBankChild>,
        missing_deposit: bool,
    },
    Log(bool),
    Backoff(u64),
}

/// One awaited frozen `PeriodicBank.execute`.
pub(crate) struct PeriodicBank {
    phase: TaskPhase,
    callback: BankCallback,
    dest: Option<BankSeatDestination>,
    common_junk: bool,
}

impl Family for PeriodicBank {
    const NAME: &'static str = "periodic_bank";
    const SNAPSHOT_SENSITIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &[
        "setStatus",
        "deposit",
        "afterDeposit",
        "destination",
        "commonJunk",
        "returnTo",
        "log",
    ];
    /// Frozen awaits only `afterDeposit` (inside `bankNearest`); every other
    /// option is a synchronous call.
    const SYNC_HOOKS: &'static [usize] = &[
        SET_STATUS,
        DEPOSIT,
        DESTINATION,
        COMMON_JUNK,
        RETURN_TO,
        LOG,
    ];
    /// Status, the caller's reads and the first verb join the caller's tick.
    const KICK_ON_START: bool = true;
    type Args = Value;
    type Output = Value;

    fn begin(_args: Value, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            phase: TaskPhase::Status,
            callback: BankCallback::default(),
            dest: None,
            common_junk: true,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        run_phases(|| self.advance(cx).err())
    }
}

impl PeriodicBank {
    fn ask(
        &mut self,
        cx: &mut Cx<'_>,
        hook: usize,
        args: impl FnOnce() -> Vec<Value>,
    ) -> Result<Value, Step<Value>> {
        if !cx.has(hook) {
            return Ok(Value::Null);
        }
        self.callback.read(cx, hook, args)
    }

    fn advance(&mut self, cx: &mut Cx<'_>) -> Result<(), Step<Value>> {
        self.phase = match &mut self.phase {
            TaskPhase::Status => {
                self.ask(cx, SET_STATUS, || vec![json!("periodic bank run")])?;
                TaskPhase::Destination
            }
            TaskPhase::Destination => {
                self.dest = read_destination(&self.ask(cx, DESTINATION, Vec::new)?);
                TaskPhase::CommonJunk
            }
            TaskPhase::CommonJunk => {
                let value = self.ask(cx, COMMON_JUNK, Vec::new)?;
                self.common_junk = value.is_null() || truthy(&value);
                TaskPhase::ReturnTo
            }
            TaskPhase::ReturnTo => self.start_run(cx)?,
            TaskPhase::Run {
                child,
                missing_deposit,
            } => {
                let value = child.poll_value(cx)?;
                let ok = !*missing_deposit && value == Value::Bool(true);
                CLOCKS.with_borrow_mut(|clocks| clocks.record(ok));
                TaskPhase::Log(ok)
            }
            TaskPhase::Log(ok) => {
                let ok = *ok;
                self.log_phase(ok, cx)?
            }
            TaskPhase::Backoff(due) if posted_tick(cx) < *due => return Err(Step::Wait),
            TaskPhase::Backoff(_) => return Err(Step::Done(Value::Null)),
        };
        Ok(())
    }

    fn start_run(&mut self, cx: &mut Cx<'_>) -> Result<TaskPhase, Step<Value>> {
        let return_to = self.ask(cx, RETURN_TO, Vec::new)?;
        let missing_deposit = !cx.has(DEPOSIT);
        let operation = if missing_deposit {
            BankSeatOperation::Open
        } else {
            BankSeatOperation::BankNearest
        };
        let mut args = BankSeatArgs::new(operation);
        args.set_destination(self.dest.take());
        if !missing_deposit {
            args.set_return_to(read_tile(&return_to));
            args.set_common_junk(self.common_junk);
        }
        let hooks: &[(&str, usize)] = if missing_deposit {
            &[("log", LOG)]
        } else {
            &[
                ("deposit", DEPOSIT),
                ("afterDeposit", AFTER_DEPOSIT),
                ("log", LOG),
            ]
        };
        let child = NativeBankChild::start(args, hooks, cx)
            .map_err(|error| Step::Fail(Thrown::new(error)))?;
        Ok(TaskPhase::Run {
            child: Box::new(child),
            missing_deposit,
        })
    }

    fn log_phase(&mut self, ok: bool, cx: &mut Cx<'_>) -> Result<TaskPhase, Step<Value>> {
        let line = if ok {
            "periodic bank: completed"
        } else {
            "periodic bank: no bank reachable — will retry later"
        };
        self.ask(cx, LOG, || vec![json!(line)])?;
        if ok {
            return Err(Step::Done(Value::Null));
        }
        Ok(TaskPhase::Backoff(
            posted_tick(cx).saturating_add(FAIL_TICKS),
        ))
    }
}
