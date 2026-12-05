//! The compat shims' host functions: native globals (`__rs2b0t_*`) a shim
//! module calls for a fact or a decision Rust owns.
//!
//! Each is one V8 function installed on the isolate's global object before
//! any module runs. A scalar argument is read straight from its V8 value. A
//! structured argument is read into the `serde_json::Value` its Rust owner
//! already takes, and an answer is built from its Rust type. Nothing is
//! routed by name and nothing crosses to the host: the FlatBuffer stays the
//! only isolate/host wire.

use super::{
    facing_player, interface_style, json_i32, json_tile, posted_spell_button_com,
    resolve_combat_style, resolve_combat_style_modes, retaliate_on_from_varp, CLOCK_START,
    PLAYER_FACE_BASE,
};
use crate::materialize::{callback_v8, value_v8};
use crate::runtime::v8_runtime::Runtime;
use api::game_data::SelectedGameData;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

type Args<'s> = v8::FunctionCallbackArguments<'s>;

/// The selected facts the host functions answer from (an isolate slot).
struct HostFacts {
    game_data: Option<Arc<SelectedGameData>>,
    wilderness: Arc<dyn script::surface::WildernessLevels>,
}

fn selected<'a>(scope: &'a v8::PinScope) -> Option<&'a SelectedGameData> {
    scope.get_slot::<HostFacts>()?.game_data.as_deref()
}

pub(super) fn install(
    runtime: &mut Runtime,
    game_data: Option<Arc<SelectedGameData>>,
    wilderness: Arc<dyn script::surface::WildernessLevels>,
) -> Result<(), String> {
    runtime.isolate().set_slot(HostFacts {
        game_data,
        wilderness,
    });
    crate::runtime::v8_runtime::scope!(scope, runtime);
    macro_rules! install {
        ($($name:literal => $function:expr,)+) => {
            $(callback_v8::install_in(scope, $name, $function)?;)+
        };
    }
    install! {
        "__rs2b0t_now" => now,
        "__rs2b0t_wait_now" => wait_now,
        "__rs2b0t_range_supply_empty" => range_supply_empty,
        "__rs2b0t_matches_common_bank_loot" => matches_common_bank_loot,
        "__rs2b0t_should_bank_now" => should_bank_now,
        "__rs2b0t_is_disposable_gather_junk" => is_disposable_gather_junk,
        "__rs2b0t_channel_encode" => channel_encode,
        "__rs2b0t_inspect" => inspect,
        "__rs2b0t_walk_api" => walk_api,
        "__rs2b0t_selected_loadout" => selected_loadout,
        "__rs2b0t_food_of" => food_of,
        "__rs2b0t_gear_of" => gear_of,
        "__rs2b0t_supplies_of" => supplies_of,
        "__rs2b0t_weapon_of" => weapon_of,
        "__rs2b0t_combat_keep_names" => combat_keep_names,
        "__rs2b0t_runes_per_cast" => runes_per_cast,
        "__rs2b0t_spell_button_com" => spell_button_com,
        "__rs2b0t_spell_button_row" => spell_button_row,
        "__rs2b0t_combat_style_row" => combat_style_row,
        "__rs2b0t_retaliate_on_from_varp" => retaliate_on,
        "__rs2b0t_player_face_base" => player_face_base,
        "__rs2b0t_facing_player" => facing,
        "__rs2b0t_player_tile_ready" => player_tile_ready,
        "__rs2b0t_has_entrana_restricted_gear" => has_entrana_restricted_gear,
        "__rs2b0t_parse_interface_combat_style" => parse_interface_combat_style,
        "__rs2b0t_resolve_combat_style_modes" => combat_style_modes,
        "__rs2b0t_duel" => duel,
        "__rs2b0t_autocast" => autocast,
        "__rs2b0t_alchemy" => crate::materialize::alchemy_v8::alchemy,
        "__rs2b0t_smelting" => crate::materialize::smelting_v8::smelting,
        "__rs2b0t_prayer" => prayer,
        "__rs2b0t_special" => special,
        "__rs2b0t_quest_journal" => quest_journal,
        "__rs2b0t_clue" => clue,
        "__rs2b0t_clue_paint" => clue_paint,
        "__rs2b0t_clue_requirements" => clue_requirements,
        "__rs2b0t_fire" => fire,
        "__rs2b0t_is_hostile_attacker" => is_hostile_attacker,
        "__rs2b0t_ent_npc_ids" => ent_npc_ids,
        "__rs2b0t_machine_live" => machine_live,
        "__rs2b0t_ent_life_ticks" => ent_life_ticks,
        "__rs2b0t_is_ent_npc_id" => is_ent_npc_id,
        "__rs2b0t_ent_npc_on_tile" => ent_npc_on_tile,
        "__rs2b0t_canvas_begin" => canvas_begin,
        "__rs2b0t_canvas_get" => canvas_get,
        "__rs2b0t_canvas_get_num" => canvas_get_num,
        "__rs2b0t_canvas_fill_gradient_id" => canvas_fill_gradient_id,
        "__rs2b0t_canvas_measure_text" => canvas_measure_text,
        "__rs2b0t_canvas_onpaint_done" => canvas_onpaint_done,
    }
    Ok(())
}

/// `value` when it is a string.
fn string(scope: &v8::PinScope, value: v8::Local<v8::Value>) -> Option<String> {
    value.is_string().then(|| value.to_rust_string_lossy(scope))
}

/// Argument `index` when it is a string, else the empty string.
fn text(scope: &v8::PinScope, args: &Args, index: i32) -> String {
    string(scope, args.get(index)).unwrap_or_default()
}

/// `value` when it is a number.
fn number(value: v8::Local<v8::Value>) -> Option<f64> {
    v8::Local::<v8::Number>::try_from(value)
        .ok()
        .map(|number| number.value())
}

/// `value` when it is a whole number an `i32` holds.
fn int32(value: v8::Local<v8::Value>) -> Option<i32> {
    let number = number(value).filter(|number| number.is_finite() && number.fract() == 0.0)?;
    i32::try_from(number as i64).ok()
}

/// `value` when it is a number V8 holds as a 32-bit integer (signed or
/// unsigned; never `-0`).
fn small_integer(value: v8::Local<v8::Value>) -> Option<i64> {
    (value.is_int32() || value.is_uint32())
        .then(|| number(value))
        .flatten()
        .map(|number| number as i64)
}

fn throw_error(scope: &mut v8::PinScope, message: &str) {
    let message = v8::String::new(scope, message).unwrap_or_else(|| v8::String::empty(scope));
    let error = v8::Exception::error(scope, message);
    scope.throw_exception(error);
}

/// Throw a failed conversion's message to the calling script as a
/// `TypeError`. The caller's own `TryCatch` has ended: it would clear an
/// exception thrown inside it.
fn throw_conversion(scope: &mut v8::PinScope, error: &value_v8::Error) {
    let message = error.to_string();
    let message = v8::String::new(scope, &message).unwrap_or_else(|| v8::String::empty(scope));
    let error = v8::Exception::type_error(scope, message);
    scope.throw_exception(error);
}

/// `value` as the JSON-shaped value its Rust owner reads. `None` leaves an
/// exception pending and the caller returns at once: what the script's own
/// code threw during the read (a getter) goes on unchanged, anything else is
/// a `TypeError` with the conversion's message.
fn payload<'s>(scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>) -> Option<Value> {
    let error = {
        v8::tc_scope!(let tc, scope);
        match value_v8::from_v8(tc, value) {
            Ok(value) => return Some(value),
            Err(_) if tc.has_caught() => {
                tc.rethrow();
                return None;
            }
            Err(error) => error,
        }
    };
    throw_conversion(scope, &error);
    None
}

/// Every argument of the call, as [`payload`] reads one.
fn payloads<'s>(scope: &mut v8::PinScope<'s, '_>, args: &Args<'s>) -> Option<Vec<Value>> {
    (0..args.length())
        .map(|index| payload(scope, args.get(index)))
        .collect()
}

/// Answer the call with `value`. A value that cannot be built leaves an
/// exception pending instead, as [`payload`] does.
fn reply<T: Serialize + ?Sized>(scope: &mut v8::PinScope, mut rv: v8::ReturnValue, value: &T) {
    let error = {
        v8::tc_scope!(let tc, scope);
        match value_v8::to_v8(tc, value) {
            Ok(value) => {
                rv.set(value);
                return;
            }
            Err(_) if tc.has_caught() => {
                tc.rethrow();
                return;
            }
            Err(error) => error,
        }
    };
    throw_conversion(scope, &error);
}

/// A host function over one structured argument.
fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
    rv: v8::ReturnValue,
    answer: impl FnOnce(Option<&SelectedGameData>, &Value) -> Value,
) {
    let Some(request) = payload(scope, args.get(0)) else {
        return;
    };
    let answer = answer(selected(scope), &request);
    reply(scope, rv, &answer);
}

/// Milliseconds since the isolate thread's clock started.
fn now<'s>(_: &mut v8::PinScope<'s, '_>, _: Args<'s>, mut rv: v8::ReturnValue) {
    let start = CLOCK_START.get_or_init(Instant::now);
    rv.set_double(start.elapsed().as_millis() as f64);
}

fn wait_now<'s>(_: &mut v8::PinScope<'s, '_>, _: Args<'s>, mut rv: v8::ReturnValue) {
    let start = CLOCK_START.get_or_init(Instant::now);
    rv.set_double(crate::runtime::wait_clock::now_ms(*start, Instant::now()));
}

fn range_supply_empty<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(args) = payloads(scope, &args) else {
        return;
    };
    rv.set_bool(script::ranged::range_supply_empty_args(&args));
}

fn matches_common_bank_loot<'s>(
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

fn should_bank_now<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    let strategy = text(scope, &args, 0);
    let Some(strategy) = crate::compat::periodic_bank::parse_bank_strategy_token(&strategy) else {
        rv.set_bool(false);
        return;
    };
    let Some(state) = payload(scope, args.get(1)) else {
        return;
    };
    let state = state.as_object();
    let number = |key: &str| {
        state
            .and_then(|state| state.get(key))
            .and_then(Value::as_f64)
            .unwrap_or(f64::NAN)
    };
    rv.set_bool(crate::compat::periodic_bank::should_bank_now(
        strategy,
        number("lootCount"),
        number("itemsThreshold"),
        number("minutesSinceLastBank"),
        number("minutesThreshold"),
    ));
}

fn is_disposable_gather_junk<'s>(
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

/// The `BroadcastChannel` wire bytes of a message, as an array of numbers.
fn channel_encode<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let Some(message) = payload(scope, args.get(0)) else {
        return;
    };
    match script::channel::encode(&message) {
        Ok(bytes) => reply(scope, rv, bytes.as_slice()),
        Err(error) => throw_error(scope, &error.to_string()),
    }
}

fn inspect<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, |_, request| {
        crate::scene::inspect_wait::dispatch(request)
    });
}

fn clue_requirements<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let Some(wilderness) = scope
        .get_slot::<HostFacts>()
        .map(|facts| facts.wilderness.clone())
    else {
        return;
    };
    crate::materialize::clue_requirements_v8::requirements(scope, args, rv, &*wilderness);
}

fn walk_api<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    let op = text(scope, &args, 0);
    match op.as_str() {
        "resolve-destination" => {
            let index = string(scope, args.get(1))
                .as_deref()
                .and_then(script::native::walk::resolve_destination)
                .and_then(|resolved| {
                    script::native::walk::walk_destinations()
                        .iter()
                        .position(|destination| std::ptr::eq(destination, resolved))
                });
            reply(scope, rv, &index);
        }
        "wilderness-level-at" => {
            let Some(tile) = payload(scope, args.get(1)) else {
                return;
            };
            let level = json_tile(Some(&tile))
                .zip(scope.get_slot::<HostFacts>())
                .map_or(0, |(tile, facts)| facts.wilderness.level(tile));
            rv.set_int32(level);
        }
        "in-ess-mine" => rv.set_bool(
            int32(args.get(1))
                .zip(int32(args.get(2)))
                .is_some_and(|(x, z)| script::native::walk::in_ess_mine(x, z)),
        ),
        "remaining" => reply(scope, rv, &crate::scene::walk_wait::remaining()),
        "request-repath" => {
            crate::scene::walk_wait::request_repath();
            rv.set_null();
        }
        "last-outcome" => reply(scope, rv, &script::travel::walk::last_outcome()),
        _ => throw_error(scope, &format!("unsupported walking API operation: {op}")),
    }
}

fn selected_loadout<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let name = text(scope, &args, 0);
    match crate::materialize::loadout_v8::selected_compat(&name) {
        Ok(loadout) => reply(scope, rv, &loadout),
        Err(message) => throw_error(scope, &message),
    }
}

/// The first carried row that names a food, else the caller's fallback
/// (an absent fallback is the empty string).
fn food_of<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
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

fn gear_of<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let Some(loadout) = payload(scope, args.get(0)) else {
        return;
    };
    reply(scope, rv, &script::loadouts_store::gear_of(&loadout));
}

fn supplies_of<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let Some(loadout) = payload(scope, args.get(0)) else {
        return;
    };
    reply(scope, rv, &script::loadouts_store::supplies_of(&loadout));
}

fn weapon_of<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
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

fn combat_keep_names<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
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

#[derive(Serialize)]
struct RuneCost<'a> {
    rune: &'a str,
    count: i32,
}

fn runes_per_cast<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    let spell = text(scope, &args, 0);
    let Some(wielded) = payload(scope, args.get(1)) else {
        return;
    };
    let wielded: Vec<String> = wielded
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let costs = selected(scope).and_then(|data| data.runes_per_cast(&spell, &wielded));
    match costs {
        Some(costs) => {
            let costs: Vec<RuneCost> = costs
                .iter()
                .map(|cost| RuneCost {
                    rune: &cost.rune,
                    count: cost.count,
                })
                .collect();
            reply(scope, rv, &costs);
        }
        None => rv.set_null(),
    }
}

fn spell_button_com<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    let spell = text(scope, &args, 0);
    rv.set_int32(selected(scope).map_or(-1, |data| data.spell_button_com(&spell)));
}

fn spell_button_row<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    let spell = text(scope, &args, 0);
    rv.set_int32(posted_spell_button_com(&spell, selected(scope)));
}

fn combat_style_row<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let style = text(scope, &args, 0);
    reply(scope, rv, &resolve_combat_style(&style));
}

fn retaliate_on<'s>(_: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    rv.set_bool(retaliate_on_from_varp(number(args.get(0))));
}

fn player_face_base<'s>(_: &mut v8::PinScope<'s, '_>, _: Args<'s>, mut rv: v8::ReturnValue) {
    rv.set_int32(PLAYER_FACE_BASE);
}

fn facing<'s>(_: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    rv.set_bool(facing_player(number(args.get(0))));
}

fn player_tile_ready<'s>(_: &mut v8::PinScope<'s, '_>, _: Args<'s>, mut rv: v8::ReturnValue) {
    rv.set_bool(crate::scene::observed::with(|scene| {
        let obs = scene.since_login();
        obs.ingame() == Some(true) && obs.here().is_some()
    }));
}

fn has_entrana_restricted_gear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(data) = selected(scope) else {
        let error = callback_v8::not_impl(scope, "hasEntranaRestrictedGear: selected game data");
        callback_v8::finish(scope, rv, Err(error));
        return;
    };
    let restricted = crate::scene::observed::with(|scene| {
        let obs = scene.since_login();
        [(obs.inv(), true), (obs.equipment(), false)]
            .into_iter()
            .any(|(items, pack)| {
                items.into_iter().flatten().any(|item| {
                    item.count > 0
                        && script::clue::entrana::restricted_item(Some(data), item.id, pack)
                })
            })
    });
    rv.set_bool(restricted);
}

fn parse_interface_combat_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let label = text(scope, &args, 0);
    reply(scope, rv, &interface_style(&label));
}

fn combat_style_modes<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let style = text(scope, &args, 0);
    let Some(offered_modes) = payload(scope, args.get(1)) else {
        return;
    };
    let levels = if style == "minimum" && !args.get(2).is_null_or_undefined() {
        match crate::materialize::combat_style_v8::melee_levels(scope, args.get(2)) {
            Ok(levels) => Some(levels),
            Err(error) => return callback_v8::finish(scope, rv, Err(error)),
        }
    } else {
        None
    };
    reply(
        scope,
        rv,
        &resolve_combat_style_modes(&style, &offered_modes, levels),
    );
}

fn duel<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, |_, request| {
        crate::compat::economy::duel::dispatch(request)
    });
}

fn autocast<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, crate::compat::autocast::dispatch);
}

fn prayer<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, crate::compat::prayer::dispatch);
}

fn special<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, crate::compat::special::dispatch);
}

fn quest_journal<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, |_, request| {
        crate::compat::quest_journal::dispatch(request)
    });
}

fn clue<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, crate::compat::clue_host::dispatch);
}

/// The live clue's paint rows: the clue machine's own `paint` answer.
fn clue_paint<'s>(scope: &mut v8::PinScope<'s, '_>, _: Args<'s>, rv: v8::ReturnValue) {
    let rows = crate::compat::clue_host::dispatch(None, &serde_json::json!({ "op": "paint" }));
    reply(scope, rv, &rows);
}

fn fire<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    dispatch(scope, &args, rv, |_, request| {
        crate::compat::economy::fire::dispatch(request)
    });
}

fn is_hostile_attacker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(attacker) = payload(scope, args.get(0)) else {
        return;
    };
    let (Some(distance), Some(max_distance)) = (
        json_i32(attacker.get("distance")),
        json_i32(attacker.get("maxDistance")),
    ) else {
        rv.set_bool(false);
        return;
    };
    let actions: Vec<&str> = attacker
        .get("actions")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let flag = |key: &str| attacker.get(key).and_then(Value::as_bool).unwrap_or(false);
    rv.set_bool(script::content::is_hostile_attacker(
        attacker.get("name").and_then(Value::as_str),
        flag("inCombat"),
        flag("targetsAnotherPlayer"),
        distance,
        &actions,
        max_distance,
    ));
}

fn ent_npc_ids<'s>(scope: &mut v8::PinScope<'s, '_>, _: Args<'s>, rv: v8::ReturnValue) {
    reply(scope, rv, &api::ent::ENT_NPC_IDS);
}

fn machine_live<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    let family = text(scope, &args, 0);
    rv.set_bool(crate::machine::live(&family));
}

fn ent_life_ticks<'s>(scope: &mut v8::PinScope<'s, '_>, _: Args<'s>, rv: v8::ReturnValue) {
    reply(scope, rv, &api::ent::ENT_LIFE_TICKS);
}

fn is_ent_npc_id<'s>(_: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    rv.set_bool(int32(args.get(0)).is_some_and(api::ent::is_ent_npc_id));
}

fn ent_npc_on_tile<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    let (Some(npcs), Some(tile)) = (payload(scope, args.get(0)), payload(scope, args.get(1)))
    else {
        return;
    };
    let npcs = npcs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((json_i32(row.get("id"))?, json_tile(row.get("tile"))?)));
    rv.set_bool(
        json_tile(Some(&tile)).is_some_and(|tile| script::ent::ent_npc_on_tile(npcs, tile)),
    );
}

fn canvas_begin<'s>(_: &mut v8::PinScope<'s, '_>, _: Args<'s>, mut rv: v8::ReturnValue) {
    script::canvas::begin();
    rv.set_null();
}

fn canvas_get<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let prop = text(scope, &args, 0);
    reply(scope, rv, &script::canvas::get_style(&prop));
}

fn canvas_get_num<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    let prop = text(scope, &args, 0);
    rv.set_double(script::canvas::get_number(&prop));
}

fn canvas_fill_gradient_id<'s>(_: &mut v8::PinScope<'s, '_>, _: Args<'s>, mut rv: v8::ReturnValue) {
    rv.set_int32(script::canvas::fill_gradient_id());
}

fn canvas_measure_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let text = text(scope, &args, 0);
    match script::canvas::measure_text(&text) {
        Ok(width) => rv.set_double(width),
        Err(error) => throw_error(scope, &error.to_string()),
    }
}

fn canvas_onpaint_done<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let kind = small_integer(args.get(0)).unwrap_or(0);
    let message = string(scope, args.get(1));
    script::canvas::onpaint_done(kind, message.as_deref());
    rv.set_null();
}
