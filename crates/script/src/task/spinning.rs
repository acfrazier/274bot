//! `rideSpinningWheel`: follow one spinning-wheel queue until the fibres run
//! out, the caller reports an interruption, or the queue stops consuming.

use super::{Host, Start, Tick, Ticked};
use serde::Deserialize;
use serde_json::{json, Value};

/// The callbacks, each called synchronously.
pub const CALLBACKS: &[&str] = &["fibreCount", "interrupted", "recordSpun"];
const FIBRE_COUNT: usize = 0;
const INTERRUPTED: usize = 1;
const RECORD_SPUN: usize = 2;
/// [`CALLBACKS`] called without `await`.
pub const SYNC_HOOKS: &[usize] = &[FIBRE_COUNT, INTERRUPTED, RECORD_SPUN];

// This no-progress limit is an API return condition, not an engine action
// delay. Revision 289's spinning queue consumes one fibre after three ticks,
// then repeats after two (`skill_crafting/scripts/spinning/spinning.rs2:87-110`).
const RESPIN_AFTER_TICKS: u8 = 6;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RideSpinningWheelArgs {
    initial_count: f64,
}

#[derive(Clone, Copy)]
enum Phase {
    Check,
    ObserveAfterTick,
}

pub struct RideSpinningWheel {
    phase: Phase,
    last: f64,
    idle: u8,
}

const NOT_A_COUNT: &str = "fibreCount must return a finite number";

/// `fibreCount()` as a number; `None` when it answered anything else.
fn fibre_count<H: Host>(host: &mut H) -> Result<Option<f64>, H::Halt> {
    Ok(match host.ask(FIBRE_COUNT, &[])? {
        Value::Number(number) => number.as_f64(),
        _ => None,
    })
}

impl RideSpinningWheel {
    pub fn begin<H: Host>(args: RideSpinningWheelArgs, host: &H) -> Start<Self, bool> {
        if !host.has(FIBRE_COUNT) || !host.has(INTERRUPTED) || !host.has(RECORD_SPUN) {
            return Start::Refuse(
                "rideSpinningWheel requires fibreCount, interrupted and recordSpun callbacks"
                    .to_owned(),
            );
        }
        Start::Run(Self {
            phase: Phase::Check,
            last: args.initial_count,
            idle: 0,
        })
    }

    pub fn step<H: Host>(&mut self, host: &mut H) -> Ticked<bool, H> {
        if matches!(self.phase, Phase::ObserveAfterTick) {
            if let Some(tick) = self.observe_after_tick(host)? {
                return Ok(tick);
            }
        }
        self.check(host)
    }

    /// The check phase: stop when the fibres run out or the caller interrupts,
    /// otherwise wait one tick and observe the count after it.
    fn check<H: Host>(&mut self, host: &mut H) -> Ticked<bool, H> {
        let Some(current) = fibre_count(host)? else {
            return Ok(Tick::error(NOT_A_COUNT));
        };
        if current <= 0.0 {
            return Ok(Tick::Done(true));
        }
        let interrupted = match host.ask(INTERRUPTED, &[])? {
            Value::Bool(interrupted) => interrupted,
            _ => return Ok(Tick::error("interrupted must return a boolean")),
        };
        if interrupted {
            return Ok(Tick::Done(true));
        }
        self.phase = Phase::ObserveAfterTick;
        Ok(Tick::Wait)
    }

    /// The observation after a wait: records the fibres spun, and stops once
    /// the wheel has been idle long enough. `None` returns to the check phase.
    fn observe_after_tick<H: Host>(
        &mut self,
        host: &mut H,
    ) -> Result<Option<Tick<bool, H::Thrown>>, H::Halt> {
        let Some(current) = fibre_count(host)? else {
            return Ok(Some(Tick::error(NOT_A_COUNT)));
        };
        if current < self.last {
            let spun = self.last - current;
            self.last = current;
            self.idle = 0;
            host.ask(RECORD_SPUN, &[json!(spun)])?;
        } else {
            self.idle = self.idle.saturating_add(1);
            if self.idle >= RESPIN_AFTER_TICKS {
                return Ok(Some(Tick::Done(true)));
            }
        }
        // The source helper rechecks both predicates immediately
        // after each observation, before waiting for another tick.
        self.phase = Phase::Check;
        Ok(None)
    }
}
