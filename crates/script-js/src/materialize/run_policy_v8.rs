//! Typed binding for RunManager's run-scoped host policy overlay.
//! Coercion is synchronous; the resulting replacement joins the isolate's
//! next FlatBuffer interact batch.

use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use api::run_policy::{RunEnergyMin, RunPolicyOverride};
use std::cell::Cell;

#[derive(Clone, Copy)]
enum PendingOverride {
    Empty,
    Replace(Option<RunPolicyOverride>),
}

thread_local! {
    /// Latest replacement owned by this script run. ResetSession preserves
    /// it so a relog can re-publish a row that straddled the generation fence.
    static CURRENT_OVERRIDE: Cell<PendingOverride> =
        const { Cell::new(PendingOverride::Empty) };
    static PENDING_OVERRIDE: Cell<PendingOverride> =
        const { Cell::new(PendingOverride::Empty) };
}

/// Install the direct `__rs2b0t_run_override` callback. Its pending value is
/// isolate-thread local and never shared with the host.
pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    clear();
    cb::install(runtime, "__rs2b0t_run_override", run_override_callback)
}

fn run_override_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let policy = run_policy_override(scope, &args.get(scope, 0))?;
    let replacement = PendingOverride::Replace(policy);
    CURRENT_OVERRIDE.with(|current| current.set(replacement));
    PENDING_OVERRIDE.with(|pending| pending.set(replacement));
    Ok(scope.undefined())
}

pub(crate) fn take_pending() -> Option<script::interact::InteractReq> {
    PENDING_OVERRIDE.with(|pending| match pending.replace(PendingOverride::Empty) {
        PendingOverride::Empty => None,
        PendingOverride::Replace(policy) => {
            Some(script::interact::InteractReq::RunPolicyOverride { policy })
        }
    })
}

/// Re-publish the run's latest replacement after a connection generation
/// reset. Ordinary interaction rows remain connection-scoped and are dropped.
pub(crate) fn requeue_current() {
    let current = CURRENT_OVERRIDE.with(Cell::get);
    PENDING_OVERRIDE.with(|pending| pending.set(current));
}

fn clear() {
    CURRENT_OVERRIDE.with(|current| current.set(PendingOverride::Empty));
    PENDING_OVERRIDE.with(|pending| pending.set(PendingOverride::Empty));
}

fn run_policy_override<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> JsResult<'js, Option<RunPolicyOverride>> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    let object = scope.to_object(value)?;

    // Frozen RunManager.ts:26-38 reads energyMin first and computes
    // Math.max(0, Math.min(100, energyMin)); preserving NaN is required because
    // the frozen energy >= NaN comparison is always false.
    let energy_value = object.get(scope, "energyMin")?;
    let energy_min = if energy_value.is_null_or_undefined() {
        None
    } else {
        let number = cb::number(scope, &energy_value)?;
        Some(clamp_energy_min(number))
    };

    // Frozen RunManager.ts:81-98 checks `if (!policy.runAuto)`, so non-boolean
    // values use JavaScript truthiness rather than falling through to defaults.
    let run_auto_value = object.get(scope, "runAuto")?;
    let run_auto = if run_auto_value.is_null_or_undefined() {
        None
    } else {
        Some(cb::truthy(&run_auto_value))
    };
    Ok(
        (run_auto.is_some() || energy_min.is_some()).then_some(RunPolicyOverride {
            run_auto,
            energy_min,
        }),
    )
}

fn clamp_energy_min(number: f64) -> RunEnergyMin {
    if number.is_nan() {
        return RunEnergyMin::NotANumber;
    }
    if number <= 0.0 {
        RunEnergyMin::Floor(0)
    } else if number >= 100.0 {
        RunEnergyMin::Floor(100)
    } else {
        RunEnergyMin::Floor(number.ceil() as i32)
    }
}
