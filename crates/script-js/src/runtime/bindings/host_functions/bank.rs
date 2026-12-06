//! Bank, loot, and gather-junk decisions the shims ask Rust for.

use super::{payload, payloads, small_integer, text, Args};
use serde_json::Value;

pub(super) fn range_supply_empty<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(args) = payloads(scope, &args) else {
        return;
    };
    rv.set_bool(script::ranged::range_supply_empty_args(&args));
}

pub(super) fn matches_common_bank_loot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let name = text(scope, &args, 0);
    let id = small_integer(args.get(1)).unwrap_or(-1);
    rv.set_bool(i32::try_from(id).ok().is_some_and(|id| {
        api::content::matches_common_bank_loot(
            crate::scene::selected_data::random_event_casket_id(),
            &name,
            id,
        )
    }));
}

pub(super) fn should_bank_now<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let strategy = text(scope, &args, 0);
    let Some(strategy) = crate::compat::periodic_bank::parse_bank_strategy_token(&strategy) else {
        rv.set_bool(false);
        return;
    };
    let Some(state) = payload(scope, args.get(1)) else {
        return;
    };
    let state = state.as_object();
    rv.set_bool(crate::compat::periodic_bank::should_bank_now(
        strategy,
        number_field(state, "lootCount"),
        number_field(state, "itemsThreshold"),
        number_field(state, "minutesSinceLastBank"),
        number_field(state, "minutesThreshold"),
    ));
}

/// A numeric field of the bank state, `NaN` when it is absent or not a number.
fn number_field(state: Option<&serde_json::Map<String, Value>>, key: &str) -> f64 {
    state
        .and_then(|state| state.get(key))
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN)
}

pub(super) fn is_disposable_gather_junk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let name = text(scope, &args, 0);
    let id = small_integer(args.get(1))
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or(-1);
    rv.set_bool(api::content::is_disposable_gather_junk(
        crate::scene::selected_data::random_event_casket_id(),
        &name,
        id,
    ));
}
