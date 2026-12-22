//! The compat shims' host functions: native globals (`__rs2b0t_*`) a shim
//! module calls for a fact or a decision Rust owns.
//!
//! Each is one engine-agnostic JavaScript function installed on the isolate's
//! global object before any module runs. Structured arguments are read into
//! the `serde_json::Value` their Rust owner already takes.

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
use crate::js_engine::{from_js, to_js, CallArgs, JsResult, Scope, Throw, Val};
use crate::materialize::callback_v8;
use crate::runtime::v8_runtime::Runtime;
use api::game_data::SelectedGameData;
use serde::Serialize;
use serde_json::Value;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

type Args<'js> = CallArgs<'js>;

/// The selected facts the host functions answer from (a context slot).
struct HostFacts {
    game_data: Option<Arc<SelectedGameData>>,
    wilderness: Arc<dyn script::surface::WildernessLevels>,
}

fn facts(scope: &Scope<'_>) -> Option<Rc<HostFacts>> {
    scope.slot()
}

fn selected(scope: &Scope<'_>) -> Option<Arc<SelectedGameData>> {
    facts(scope)?.game_data.clone()
}

pub(super) fn install(
    runtime: &mut Runtime,
    game_data: Option<Arc<SelectedGameData>>,
    wilderness: Arc<dyn script::surface::WildernessLevels>,
) -> Result<(), String> {
    let facts = Rc::new(HostFacts {
        game_data,
        wilderness,
    });
    runtime.with_scope(|scope| {
        scope.set_slot(Rc::clone(&facts));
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
    })
}

fn string(_: &Scope<'_>, value: Val<'_>) -> Option<String> {
    value.as_rust_string()
}

fn text<'js>(scope: &Scope<'js>, args: &Args<'js>, index: usize) -> String {
    string(scope, args.get(scope, index)).unwrap_or_default()
}

fn number(value: &Val<'_>) -> Option<f64> {
    value.as_f64()
}

fn int32(value: &Val<'_>) -> Option<i32> {
    let number = number(value).filter(|number| number.is_finite() && number.fract() == 0.0)?;
    i32::try_from(number as i64).ok()
}

fn small_integer(value: &Val<'_>) -> Option<i64> {
    value.as_small_integer()
}

fn throw_error<'js>(scope: &Scope<'js>, message: &str) -> Throw<'js> {
    scope.error_val(message)
}

fn payload<'js>(scope: &Scope<'js>, value: Val<'js>) -> JsResult<'js, Value> {
    from_js(scope, value).map_err(|error| error.into_throw(scope))
}

fn payloads<'js>(scope: &Scope<'js>, args: &Args<'js>) -> JsResult<'js, Vec<Value>> {
    (0..args.len())
        .map(|index| payload(scope, args.get(scope, index)))
        .collect()
}

fn reply<'js, T: Serialize + ?Sized>(scope: &Scope<'js>, value: &T) -> JsResult<'js, Val<'js>> {
    to_js(scope, value).map_err(|error| error.into_throw(scope))
}

fn dispatch<'js>(
    scope: &Scope<'js>,
    args: &Args<'js>,
    answer: impl FnOnce(Option<&SelectedGameData>, &Value) -> Value,
) -> JsResult<'js, Val<'js>> {
    let request = payload(scope, args.get(scope, 0))?;
    let answer = answer(selected(scope).as_deref(), &request);
    reply(scope, &answer)
}

fn now<'js>(scope: &mut Scope<'js>, _: Args<'js>) -> JsResult<'js, Val<'js>> {
    let start = CLOCK_START.get_or_init(Instant::now);
    Ok(scope.num(start.elapsed().as_millis() as f64))
}

fn wait_now<'js>(scope: &mut Scope<'js>, _: Args<'js>) -> JsResult<'js, Val<'js>> {
    let start = CLOCK_START.get_or_init(Instant::now);
    Ok(scope.num(crate::runtime::wait_clock::now_ms(*start, Instant::now())))
}

fn channel_encode<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    let message = payload(scope, args.get(scope, 0))?;
    match script::channel::encode(&message) {
        Ok(bytes) => reply(scope, &bytes),
        Err(error) => Err(scope.error_val(&error.to_string())),
    }
}
