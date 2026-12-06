//! Loadout reads: the selected loadout, and the food, gear, supplies, and
//! weapon a loadout names.

use super::{payload, payloads, reply, selected, string, text, throw_error, Args};
use serde_json::Value;

pub(super) fn selected_loadout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let name = text(scope, &args, 0);
    match crate::materialize::loadout_v8::selected_compat(&name) {
        Ok(loadout) => reply(scope, rv, &loadout),
        Err(message) => throw_error(scope, &message),
    }
}

/// The first carried row that names a food, else the caller's fallback
/// (an absent fallback is the empty string).
pub(super) fn food_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(loadout) = payload(scope, args.get(0)) else {
        return;
    };
    let names = loadout
        .get("carry")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("item").and_then(Value::as_str));
    match script::loadout_plan::food_of_name(selected(scope), names) {
        Some(name) => reply(scope, rv, &name),
        None if args.length() > 1 => {
            // The fallback goes back through the same JSON shape a food name
            // does: `undefined` answers `null`.
            let Some(fallback) = payload(scope, args.get(1)) else {
                return;
            };
            reply(scope, rv, &fallback);
        }
        None => rv.set_empty_string(),
    }
}

pub(super) fn gear_of<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let Some(loadout) = payload(scope, args.get(0)) else {
        return;
    };
    reply(scope, rv, &script::loadouts_store::gear_of(&loadout));
}

pub(super) fn supplies_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let Some(loadout) = payload(scope, args.get(0)) else {
        return;
    };
    reply(scope, rv, &script::loadouts_store::supplies_of(&loadout));
}

pub(super) fn weapon_of<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let Some(loadout) = payload(scope, args.get(0)) else {
        return;
    };
    let fallback = string(scope, args.get(1));
    reply(
        scope,
        rv,
        &script::loadouts_store::weapon_of(&loadout, fallback.as_deref()),
    );
}

pub(super) fn combat_keep_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let Some(args) = payloads(scope, &args) else {
        return;
    };
    let options = crate::compat::keep_list::from_args(&args);
    let names = selected(scope).map(|data| script::keep_list::combat_keep_names(data, &options));
    match names {
        Some(names) => reply(scope, rv, &names),
        None => throw_error(scope, "combatKeepNames requires selected game data"),
    }
}
