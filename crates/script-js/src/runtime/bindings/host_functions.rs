//! The compat shims' host functions: native globals (`__rs2b0t_*`) a shim
//! module calls for a fact or a decision Rust owns.
//!
//! Each is one V8 function installed on the isolate's global object before
//! any module runs. A scalar argument is read straight from its V8 value. A
//! structured argument is read into the `serde_json::Value` its Rust owner
//! already takes, and an answer is built from its Rust type. Nothing is
//! routed by name and nothing crosses to the host: the FlatBuffer stays the
//! only isolate/host wire.

#[path = "host_functions/bank.rs"]
mod bank;
#[path = "host_functions/canvas.rs"]
mod canvas;
#[path = "host_functions/combat.rs"]
mod combat;
#[path = "host_functions/compat.rs"]
mod compat;
#[path = "host_functions/entities.rs"]
mod entities;
#[path = "host_functions/loadout.rs"]
mod loadout;
#[path = "host_functions/walk.rs"]
mod walk;

use self::bank::*;
use self::canvas::*;
use self::combat::*;
use self::compat::*;
use self::entities::*;
use self::loadout::*;
use self::walk::*;
use super::CLOCK_START;
use crate::materialize::{callback_v8, value_v8};
use crate::runtime::v8_runtime::{slot, Runtime};
use api::game_data::SelectedGameData;
use serde::Serialize;
use serde_json::Value;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

type Args<'s> = v8::FunctionCallbackArguments<'s>;

/// The selected facts the host functions answer from (a context slot).
struct HostFacts {
    game_data: Option<Arc<SelectedGameData>>,
    wilderness: Arc<dyn script::surface::WildernessLevels>,
}

/// The facts of the script `scope` runs.
fn facts(scope: &v8::PinScope) -> Option<Rc<HostFacts>> {
    slot(scope)
}

fn selected(scope: &v8::PinScope) -> Option<Arc<SelectedGameData>> {
    facts(scope)?.game_data.clone()
}

pub(super) fn install(
    runtime: &mut Runtime,
    game_data: Option<Arc<SelectedGameData>>,
    wilderness: Arc<dyn script::surface::WildernessLevels>,
) -> Result<(), String> {
    runtime.set_slot(Rc::new(HostFacts {
        game_data,
        wilderness,
    }));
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
    let answer = answer(selected(scope).as_deref(), &request);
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
