//! Native decision and retry state for the upstream ArmAutocast task.

use crate::machine::{Begin, Cx, Ended, Family, Step};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

const ENABLED: usize = 0;
const ARMED: usize = 1;
const CASTS_LEFT: usize = 2;
const STAFF_TAB_ATTACHED: usize = 3;
const STAFF: usize = 4;
const CONTAINS_STAFF: usize = 5;
const WARNING: usize = 6;
const SPELL: usize = 7;
const LOG: usize = 8;
const COMMIT_STATE: usize = 9;

#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize)]
#[serde(default)]
struct TaskState {
    failures: u8,
    retry_at_ms: u64,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Operation {
    Validate,
    Record,
}

#[derive(Deserialize)]
pub(crate) struct Args {
    operation: Operation,
    #[serde(default)]
    state: TaskState,
    #[serde(default)]
    success: Value,
    #[serde(default)]
    spell: String,
}

pub(crate) struct ArmAutocastTask {
    args: Args,
    state: TaskState,
}

impl Family for ArmAutocastTask {
    const NAME: &'static str = "arm_autocast_task";
    const CALLBACKS: &'static [&'static str] = &[
        "enabled",
        "armed",
        "castsLeft",
        "staffTabAttached",
        "staff",
        "containsStaff",
        "warning",
        "spell",
        "log",
        "commitState",
    ];
    const SYNC_HOOKS: &'static [usize] = &[
        ENABLED,
        ARMED,
        CASTS_LEFT,
        STAFF_TAB_ATTACHED,
        STAFF,
        CONTAINS_STAFF,
        WARNING,
        SPELL,
        LOG,
        COMMIT_STATE,
    ];
    const KICK_ON_START: bool = true;

    type Args = Args;
    type Output = Value;

    fn begin(args: Self::Args, _cx: &mut Cx<'_>) -> Begin<Self> {
        let state = args.state;
        Begin::Run(Self { args, state })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Self::Output> {
        match self.args.operation {
            Operation::Validate => match self.validate(cx) {
                Ok(valid) => Step::Done(json!(valid)),
                Err(_) => Step::Wait,
            },
            Operation::Record => match self.record(cx) {
                Ok(()) => Step::Done(json!(self.state)),
                Err(_) => Step::Wait,
            },
        }
    }
}

impl ArmAutocastTask {
    fn validate(&self, cx: &mut Cx<'_>) -> Result<bool, Ended> {
        if cx.has(ENABLED) && cx.ask(ENABLED, &[])? == Value::Bool(false) {
            return Ok(false);
        }
        if truthy(&cx.ask(ARMED, &[])?) {
            return Ok(false);
        }
        if now_ms() < self.state.retry_at_ms {
            return Ok(false);
        }
        if cx
            .ask(CASTS_LEFT, &[])?
            .as_f64()
            .is_some_and(|casts_left| casts_left < 1.0)
        {
            return Ok(false);
        }
        if truthy(&cx.ask(STAFF_TAB_ATTACHED, &[])?) {
            return Ok(true);
        }
        if !cx.has(STAFF) {
            return Ok(false);
        }
        let staff = cx.ask(STAFF, &[])?;
        if !truthy(&staff) {
            return Ok(false);
        }
        Ok(truthy(&cx.ask(CONTAINS_STAFF, &[staff])?))
    }

    fn record(&mut self, cx: &mut Cx<'_>) -> Result<(), Ended> {
        if truthy(&self.args.success) {
            self.state.failures = 0;
            return Ok(());
        }

        self.state.failures = self.state.failures.saturating_add(1);
        if self.state.failures < 5 {
            return Ok(());
        }

        self.state.failures = 0;
        self.state.retry_at_ms = now_ms().saturating_add(60_000);
        cx.ask(COMMIT_STATE, &[json!(self.state)])?;

        let warning = if cx.has(WARNING) {
            let value = cx.ask(WARNING, &[json!(self.args.spell)])?;
            if !value.is_null() {
                value
            } else {
                self.fallback_warning(cx)?
            }
        } else {
            self.fallback_warning(cx)?
        };
        cx.ask(LOG, &[warning])?;
        Ok(())
    }

    fn fallback_warning(&self, cx: &mut Cx<'_>) -> Result<Value, Ended> {
        let spell = cx.ask(SPELL, &[])?;
        let spell = spell
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| spell.to_string());
        Ok(json!(format!(
            "WARNING: could not arm autocast for '{spell}'. Retrying in 60s."
        )))
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value
            .as_f64()
            .is_some_and(|number| number != 0.0 && !number.is_nan()),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}
