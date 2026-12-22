//! Direct JS binding for cake-stall facts held by the Rust snapshot observer.
//!
//! These synchronous helpers use the same native callback boundary as the other
//! typed JS helpers. They do not copy the inventory through a JS/Rust JSON
//! value.

use super::callback_v8::{self as cb, CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_cake_stall", cake_stall)
}

fn cake_stall<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let op = scope.to_js_string(&args.get(scope, 0)).unwrap_or_default();
    match op.as_str() {
        "count" => Ok(scope.int(crate::compat::cake_stall::carried_cakes())),
        "needs_restock" => {
            let target = args.get(scope, 1);
            let target = if target.is_null_or_undefined() {
                None
            } else {
                let value = cb::number(scope, &target)?;
                (value.is_finite() && value.fract() == 0.0).then_some(value as i32)
            };
            Ok(
                scope.bool(crate::compat::cake_stall::needs_cake_restock_from_snapshot(
                    target,
                )),
            )
        }
        "data" => cake_data(scope),
        "classify_steal" => classify_steal(scope, &args.get(scope, 1)),
        "should_reset" => should_reset(scope, &args.get(scope, 1)),
        _ => Err(cb::not_impl(scope, "cakeStall")),
    }
}

fn cake_data<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let items: Vec<_> = crate::cake_stall::CAKE_ITEMS
        .iter()
        .map(|name| cb::string(scope, name))
        .collect();
    let items = scope.new_array_from(&items)?.into_val();
    let lockout_ticks = cb::num(scope, crate::cake_stall::LOCKOUT_TICKS as f64);
    let reset_after_refusals = cb::num(scope, f64::from(crate::cake_stall::RESET_AFTER_REFUSALS));
    cb::object(
        scope,
        &[
            ("cakeItems", items),
            ("lockoutTicks", lockout_ticks),
            ("resetAfterRefusals", reset_after_refusals),
        ],
    )
}

fn classify_steal<'js>(scope: &Scope<'js>, signals: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let gained = cb::truthy(&cb::get(scope, signals, "gained")?);
    let combat = !gained && cb::truthy(&cb::get(scope, signals, "combat")?);
    let lockout_seen = !(gained || combat) && cb::truthy(&cb::get(scope, signals, "lockoutSeen")?);
    let attempt_seen =
        !(gained || combat || lockout_seen) && cb::truthy(&cb::get(scope, signals, "attemptSeen")?);
    Ok(cb::string(
        scope,
        crate::cake_stall::classify_steal(crate::cake_stall::StealSignals {
            gained,
            combat,
            lockout_seen,
            attempt_seen,
        }),
    ))
}

fn should_reset<'js>(
    scope: &Scope<'js>,
    consecutive_refusals: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let consecutive_refusals = cb::number(scope, consecutive_refusals)?;
    Ok(scope.bool(crate::cake_stall::should_reset(consecutive_refusals)))
}
