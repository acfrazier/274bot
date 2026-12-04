use crate::machine::{Begin, Cx, Family, Step, Thrown};
use serde::Deserialize;
use serde_json::{json, Value};

const FIBRE_COUNT: usize = 0;
const INTERRUPTED: usize = 1;
const RECORD_SPUN: usize = 2;

// This no-progress limit is an API return condition, not an engine action
// delay. Revision 289's spinning queue consumes one fibre after three ticks,
// then repeats after two (`skill_crafting/scripts/spinning/spinning.rs2:87-110`).
const RESPIN_AFTER_TICKS: u8 = 6;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RideSpinningWheelArgs {
    initial_count: f64,
}

#[derive(Clone, Copy)]
enum Phase {
    Check,
    ObserveAfterTick,
}

pub(crate) struct RideSpinningWheel {
    phase: Phase,
    last: f64,
    idle: u8,
}

impl Family for RideSpinningWheel {
    const NAME: &'static str = "ride-spinning-wheel";
    const CALLBACKS: &'static [&'static str] = &["fibreCount", "interrupted", "recordSpun"];
    const KICK_ON_START: bool = true;
    const SYNC_HOOKS: &'static [usize] = &[FIBRE_COUNT, INTERRUPTED, RECORD_SPUN];

    type Args = RideSpinningWheelArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        if !cx.has(FIBRE_COUNT) || !cx.has(INTERRUPTED) || !cx.has(RECORD_SPUN) {
            return Begin::Refuse(
                "rideSpinningWheel requires fibreCount, interrupted and recordSpun callbacks"
                    .to_owned(),
            );
        }
        Begin::Run(Self {
            phase: Phase::Check,
            last: args.initial_count,
            idle: 0,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        loop {
            match self.phase {
                Phase::Check => {
                    let current = match fibre_count(cx) {
                        Ok(count) => count,
                        Err(step) => return step,
                    };
                    if current <= 0.0 {
                        return Step::Done(true);
                    }
                    let interrupted = match cx.ask(INTERRUPTED, &[]) {
                        Ok(Value::Bool(interrupted)) => interrupted,
                        Ok(_) => {
                            return Step::Fail(Thrown::new("interrupted must return a boolean"))
                        }
                        Err(_) => return Step::Wait,
                    };
                    if interrupted {
                        return Step::Done(true);
                    }
                    self.phase = Phase::ObserveAfterTick;
                    return Step::Wait;
                }
                Phase::ObserveAfterTick => {
                    let current = match fibre_count(cx) {
                        Ok(count) => count,
                        Err(step) => return step,
                    };
                    if current < self.last {
                        let spun = self.last - current;
                        self.last = current;
                        self.idle = 0;
                        if cx.ask(RECORD_SPUN, &[json!(spun)]).is_err() {
                            return Step::Wait;
                        }
                    } else {
                        self.idle = self.idle.saturating_add(1);
                        if self.idle >= RESPIN_AFTER_TICKS {
                            return Step::Done(true);
                        }
                    }
                    // The source helper rechecks both predicates immediately
                    // after each observation, before waiting for another tick.
                    self.phase = Phase::Check;
                }
            }
        }
    }
}

fn fibre_count(cx: &mut Cx<'_>) -> Result<f64, Step<bool>> {
    match cx.ask(FIBRE_COUNT, &[]) {
        Ok(Value::Number(number)) => number
            .as_f64()
            .ok_or_else(|| Step::Fail(Thrown::new("fibreCount must return a finite number"))),
        Ok(_) => Err(Step::Fail(Thrown::new(
            "fibreCount must return a finite number",
        ))),
        Err(_) => Err(Step::Wait),
    }
}
