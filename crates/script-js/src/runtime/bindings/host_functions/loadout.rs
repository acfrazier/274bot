//! Loadout reads: the selected loadout, and the food, gear, supplies, and
//! weapon a loadout names.

use super::{payload, payloads, reply, selected, string, text, throw_error, Args};
use crate::js_engine::{JsResult, Scope, Val};
use serde_json::Value;

pub(super) fn selected_loadout<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = text(scope, &args, 0);
    match crate::materialize::loadout_v8::selected_compat(&name) {
        Ok(loadout) => reply(scope, &loadout),
        Err(message) => Err(throw_error(scope, &message)),
    }
}

/// The first carried row that names a food, else the caller's fallback
/// (an absent fallback is the empty string).
pub(super) fn food_of<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    let loadout = payload(scope, args.get(scope, 0))?;
    let names = loadout
        .get("carry")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("item").and_then(Value::as_str));
    match crate::loadout_plan::food_of_name(selected(scope).as_deref(), names) {
        Some(name) => reply(scope, &name),
        None if args.len() > 1 => {
            let fallback = payload(scope, args.get(scope, 1))?;
            reply(scope, &fallback)
        }
        None => scope.string(""),
    }
}

pub(super) fn gear_of<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    let loadout = payload(scope, args.get(scope, 0))?;
    reply(scope, &script::loadouts_store::gear_of(&loadout))
}

pub(super) fn supplies_of<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    let loadout = payload(scope, args.get(scope, 0))?;
    reply(scope, &script::loadouts_store::supplies_of(&loadout))
}

pub(super) fn weapon_of<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    let loadout = payload(scope, args.get(scope, 0))?;
    let fallback = string(scope, args.get(scope, 1));
    reply(
        scope,
        &script::loadouts_store::weapon_of(&loadout, fallback.as_deref()),
    )
}

pub(super) fn combat_keep_names<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let args = payloads(scope, &args)?;
    let options = crate::compat::keep_list::from_args(&args);
    let names = selected(scope).map(|data| crate::keep_list::combat_keep_names(&data, &options));
    match names {
        Some(names) => reply(scope, &names),
        None => Err(throw_error(
            scope,
            "combatKeepNames requires selected game data",
        )),
    }
}
