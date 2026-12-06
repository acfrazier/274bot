//! The upstream `ArmAutocast` task's decision and retry state: whether the
//! task should arm autocast now, and the failure count with its one-minute
//! back-off after five failed arms.

use super::{Host, Start, Tick, Ticked};
use crate::bank::compat::truthy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

/// The callbacks, each called synchronously.
pub const CALLBACKS: &[&str] = &[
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
/// [`CALLBACKS`] called without `await`: all of them.
pub const SYNC_HOOKS: &[usize] = &[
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

/// Failed arms in a row before the back-off.
const FAILURES_BEFORE_BACKOFF: u8 = 5;
/// The back-off after [`FAILURES_BEFORE_BACKOFF`] failed arms.
const BACKOFF_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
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
pub struct Args {
    operation: Operation,
    #[serde(default)]
    state: TaskState,
    #[serde(default)]
    success: Value,
    #[serde(default)]
    spell: String,
}

pub struct ArmAutocastTask {
    args: Args,
    state: TaskState,
}

impl ArmAutocastTask {
    pub fn begin(args: Args) -> Start<Self, Value> {
        let state = args.state;
        Start::Run(Self { args, state })
    }

    pub fn step<H: Host>(&mut self, host: &mut H) -> Ticked<Value, H> {
        Ok(Tick::Done(match self.args.operation {
            Operation::Validate => json!(self.validate(host)?),
            Operation::Record => {
                self.record(host)?;
                json!(self.state)
            }
        }))
    }

    fn validate<H: Host>(&self, host: &mut H) -> Result<bool, H::Halt> {
        if (host.has(ENABLED) && host.ask(ENABLED, &[])? == Value::Bool(false))
            || self.waiting(host)?
        {
            return Ok(false);
        }
        if truthy(&host.ask(STAFF_TAB_ATTACHED, &[])?) {
            return Ok(true);
        }
        if !host.has(STAFF) {
            return Ok(false);
        }
        let staff = host.ask(STAFF, &[])?;
        if !truthy(&staff) {
            return Ok(false);
        }
        Ok(truthy(&host.ask(CONTAINS_STAFF, &[staff])?))
    }

    /// Whether the controller must hold off: armed, inside its retry backoff,
    /// or out of casts.
    fn waiting<H: Host>(&self, host: &mut H) -> Result<bool, H::Halt> {
        if truthy(&host.ask(ARMED, &[])?) || now_ms() < self.state.retry_at_ms {
            return Ok(true);
        }
        Ok(host
            .ask(CASTS_LEFT, &[])?
            .as_f64()
            .is_some_and(|casts_left| casts_left < 1.0))
    }

    fn record<H: Host>(&mut self, host: &mut H) -> Result<(), H::Halt> {
        if truthy(&self.args.success) {
            self.state.failures = 0;
            return Ok(());
        }

        self.state.failures = self.state.failures.saturating_add(1);
        if self.state.failures < FAILURES_BEFORE_BACKOFF {
            return Ok(());
        }

        self.state.failures = 0;
        self.state.retry_at_ms = now_ms().saturating_add(BACKOFF_MS);
        host.ask(COMMIT_STATE, &[json!(self.state)])?;

        let warning = if host.has(WARNING) {
            let value = host.ask(WARNING, &[json!(self.args.spell)])?;
            if !value.is_null() {
                value
            } else {
                Self::fallback_warning(host)?
            }
        } else {
            Self::fallback_warning(host)?
        };
        host.ask(LOG, &[warning])?;
        Ok(())
    }

    fn fallback_warning<H: Host>(host: &mut H) -> Result<Value, H::Halt> {
        let spell = host.ask(SPELL, &[])?;
        let spell = spell
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| spell.to_string());
        Ok(json!(format!(
            "WARNING: could not arm autocast for '{spell}'. Retrying in 60s."
        )))
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}
