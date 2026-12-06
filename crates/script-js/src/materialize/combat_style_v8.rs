//! v1 `CombatStyleLogic` rune helpers (frozen
//! `bot/api/combat/CombatStyleLogic.ts`) as one native call each:
//! `__rs2b0t_combat_style(op, spellName, wielded, heldOrCasts)`; and the
//! frozen `CombatStyle` tables: `__rs2b0t_describe_combat_style(resolution)`,
//! `__rs2b0t_parse_combat_style` / `__rs2b0t_try_parse_combat_style(name)`
//! and `__rs2b0t_parse_range_style(name)`; and the frozen `AttackClock`
//! ([`crate::scene::attack_clock`]): `__rs2b0t_swing_started()` and
//! `__rs2b0t_attack_clock_{new,observe,attacked,reset}`.
//!
//! The remaining per-cast costs are `SelectedGameData::runes_per_cast`; the
//! shim passes the spell name and wielded names already coerced to strings.
//!
//! ```text
//! castsAvailable:   costs ? (costs.length ? Math.min(...costs.map(c => Math.floor(held(c.rune) / c.count))) : Infinity) : 0
//! runeWithdrawList: (costs ?? []).map(c => ({ rune: c.rune, count: c.count * casts }))
//! ```

use super::callback_v8::{self as cb, not_impl, number, Callback, JsResult};
use crate::runtime::bindings::minimum_melee_style;
use crate::runtime::v8_runtime::Runtime;
use api::game_data::RemainingRuneCost;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_combat_style", combat_style)?;
    cb::install(
        runtime,
        "__rs2b0t_describe_combat_style",
        describe_combat_style,
    )?;
    cb::install(runtime, "__rs2b0t_parse_combat_style", parse_combat_style)?;
    cb::install(
        runtime,
        "__rs2b0t_try_parse_combat_style",
        try_parse_combat_style,
    )?;
    cb::install(runtime, "__rs2b0t_parse_range_style", parse_range_style)?;
    cb::install(runtime, "__rs2b0t_dragon_melee_style", dragon_melee_style)?;
    cb::install(
        runtime,
        "__rs2b0t_minimum_melee_style",
        minimum_melee_style_callback,
    )?;
    cb::install(runtime, "__rs2b0t_swing_started", swing_started)?;
    cb::install(runtime, "__rs2b0t_attack_clock_new", clock_new)?;
    cb::install(runtime, "__rs2b0t_attack_clock_observe", clock_observe)?;
    cb::install(runtime, "__rs2b0t_attack_clock_attacked", clock_attacked)?;
    cb::install(runtime, "__rs2b0t_attack_clock_reset", clock_reset)?;
    cb::install(
        runtime,
        "__rs2b0t_combat_style_controller",
        combat_style_controller,
    )
}

/// Main's `dragonStyle.ts:3–7`: a dragon longsword uses controlled
/// against a dragon; the current target takes precedence over the list.
fn dragon_melee_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let requested = args.get(0);
        let weapon = args.get(1);
        if weapon.is_null_or_undefined()
            || !cb::to_string(scope, weapon)?
                .trim()
                .eq_ignore_ascii_case("dragon longsword")
        {
            return Ok(requested);
        }
        let active = args.get(3);
        let dragons = if cb::truthy(scope, active) {
            dragon_name(&cb::to_string(scope, active)?)
        } else {
            let targets = args.get(2);
            let len = cb::array_length(scope, targets)?;
            if len == 0 {
                return Ok(requested);
            }
            let poll = cb::Poll::default();
            for i in 0..len {
                poll.check(scope)?;
                let target = cb::get_index(scope, targets, i)?;
                if !dragon_name(&cb::to_string(scope, target)?) {
                    return Ok(requested);
                }
            }
            true
        };
        Ok(if dragons {
            cb::string(scope, "controlled")
        } else {
            requested
        })
    })();
    cb::finish(scope, rv, result);
}

fn dragon_name(name: &str) -> bool {
    let name = name.trim().as_bytes();
    let suffix = b"dragon";
    let Some(start) = name.len().checked_sub(suffix.len()) else {
        return false;
    };
    name[start..].eq_ignore_ascii_case(suffix)
        && name[..start]
            .last()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && *c != b'_')
}

/// A JS number argument as the frozen clock compares it (`!==` / `===`): a
/// non-number never equals a number, which NaN reproduces.
fn js_number(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> f64 {
    if value.is_number() {
        value.number_value(scope).unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// An `AttackClock` instance slot; an unknown or malformed one is `not impl`.
fn clock_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, usize> {
    let slot = number(scope, value)?;
    if slot.is_finite() && slot >= 0.0 && slot.fract() == 0.0 {
        Ok(slot as usize)
    } else {
        Err(not_impl(scope, "AttackClock"))
    }
}

fn unknown_clock<'s>(scope: &mut v8::PinScope<'s, '_>) -> cb::Throw<'s> {
    not_impl(scope, "AttackClock")
}

/// Frozen `swingStartedThisTick()` (`fightUpkeep.ts:16-19`): the module clock.
fn swing_started<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let started = crate::scene::attack_clock::swing_started_this_tick();
    rv.set(v8::Boolean::new(scope, started).into());
}

/// `new AttackClock()` (`eatTiming.ts:27-29`): the new instance's slot.
fn clock_new<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(cb::num(
        scope,
        crate::scene::attack_clock::clock_new() as f64,
    ));
}

/// `clock.observe(anim, tick)` (`eatTiming.ts:31-39`) with the caller's anim.
fn clock_observe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = clock_observe_value(scope, &args);
    cb::finish(scope, rv, result);
}

fn clock_observe_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let slot = clock_slot(scope, args.get(0))?;
    let anim = js_number(scope, args.get(1));
    let tick = js_number(scope, args.get(2));
    crate::scene::attack_clock::clock_observe(slot, anim, tick)
        .map(|()| v8::undefined(scope).into())
        .ok_or_else(|| unknown_clock(scope))
}

/// `clock.attackedThisTick(tick)` (`eatTiming.ts:42-44`).
fn clock_attacked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = clock_attacked_value(scope, &args);
    cb::finish(scope, rv, result);
}

fn clock_attacked_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let slot = clock_slot(scope, args.get(0))?;
    let tick = js_number(scope, args.get(1));
    crate::scene::attack_clock::clock_attacked(slot, tick)
        .map(|attacked| v8::Boolean::new(scope, attacked).into())
        .ok_or_else(|| unknown_clock(scope))
}

/// `clock.reset()` (`eatTiming.ts:46-49`).
fn clock_reset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = clock_reset_value(scope, &args);
    cb::finish(scope, rv, result);
}

fn clock_reset_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let slot = clock_slot(scope, args.get(0))?;
    crate::scene::attack_clock::clock_reset(slot)
        .map(|()| v8::undefined(scope).into())
        .ok_or_else(|| unknown_clock(scope))
}

/// Frozen `COMBAT_STYLE` (`api/combat/CombatStyle.ts:3-13`): the melee style a
/// trimmed, lowercased token names.
pub(crate) fn melee_style(name: &str) -> Option<&'static str> {
    match name.trim().to_lowercase().as_str() {
        "attack" | "accurate" => Some("attack"),
        "strength" | "aggressive" => Some("strength"),
        "controlled" | "shared" => Some("controlled"),
        "defence" | "defense" | "defensive" => Some("defence"),
        "minimum" => Some("minimum"),
        _ => None,
    }
}

/// Frozen `RANGE_STYLE_MODE` (`CombatStyle.ts:171-177`).
fn range_mode(name: &str) -> Option<f64> {
    match name.trim().to_lowercase().as_str() {
        "accurate" => Some(0.0),
        "rapid" => Some(1.0),
        "longrange" | "long range" | "long-range" => Some(2.0),
        _ => None,
    }
}

/// Frozen `parseCombatStyle` (`CombatStyle.ts:39-41`): unknown is `strength`.
fn parse_combat_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = cb::to_string(scope, args.get(0))
        .map(|name| cb::string(scope, melee_style(&name).unwrap_or("strength")));
    cb::finish(scope, rv, result);
}

/// Frozen `tryParseCombatStyle` (`CombatStyle.ts:47-49`): unknown is `null`.
fn try_parse_combat_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = cb::to_string(scope, args.get(0)).map(|name| match melee_style(&name) {
        Some(style) => cb::string(scope, style),
        None => v8::null(scope).into(),
    });
    cb::finish(scope, rv, result);
}

/// Frozen `parseRangeStyle` (`CombatStyle.ts:181-183`): unknown is mode 1.
fn parse_range_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = cb::to_string(scope, args.get(0))
        .map(|name| cb::num(scope, range_mode(&name).unwrap_or(1.0)));
    cb::finish(scope, rv, result);
}

pub(crate) fn melee_levels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    levels: v8::Local<'s, v8::Value>,
) -> JsResult<'s, [f64; 3]> {
    let attack = cb::get(scope, levels, "attack")?;
    let strength = cb::get(scope, levels, "strength")?;
    let defence = cb::get(scope, levels, "defence")?;
    Ok([
        number(scope, attack)?,
        number(scope, strength)?,
        number(scope, defence)?,
    ])
}

fn minimum_melee_style_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let attack = number(scope, args.get(0))?;
        let strength = number(scope, args.get(1))?;
        let defence = number(scope, args.get(2))?;
        Ok(cb::string(
            scope,
            minimum_melee_style(attack, strength, defence),
        ))
    })();
    cb::finish(scope, rv, result);
}

/// Frozen `describeCombatStyle(resolution)` (`api/combat/CombatStyle.ts:148-169`):
/// the trained skills of the style the weapon actually offers (`effective`,
/// `:150-163`), with `; <requested> unavailable` when the requested style
/// fell back (`:165-167`).
fn describe_combat_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = describe_combat_style_value(scope, &args);
    cb::finish(scope, rv, result);
}

fn describe_combat_style_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let resolution = args.get(0);
    let effective = cb::get(scope, resolution, "effective")?;
    let description = effective
        .is_string()
        .then(|| effective.to_rust_string_lossy(scope))
        .and_then(|effective| match effective.as_str() {
            "attack" => Some("attack (training Attack)"),
            "strength" => Some("strength (training Strength)"),
            "controlled" => Some("controlled (training Attack, Strength & Defence)"),
            "defence" => Some("defence (training Defence)"),
            "minimum" => Some("minimum"),
            _ => None,
        });
    let requested = cb::get(scope, resolution, "requested")?;
    if requested.is_string() && requested.to_rust_string_lossy(scope) == "minimum" {
        return Ok(cb::string(
            scope,
            &format!("minimum → {}", description.unwrap_or("undefined")),
        ));
    }
    if requested.strict_equals(effective) {
        return Ok(match description {
            Some(description) => cb::string(scope, description),
            None => v8::undefined(scope).into(),
        });
    }
    let Some(description) = description else {
        return Err(cb::type_error(
            scope,
            "Cannot read properties of undefined (reading 'slice')",
        ));
    };
    let requested = cb::to_string(scope, requested)?;
    let open = &description[..description.len() - 1];
    Ok(cb::string(
        scope,
        &format!("{open}; {requested} unavailable)"),
    ))
}

fn combat_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = run(scope, &args);
    cb::finish(scope, rv, result);
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    let costs = remaining_costs(scope, args.get(1), args.get(2))?;
    match op.as_str() {
        "castsAvailable" => casts_available(scope, costs, args.get(3)),
        "runeWithdrawList" => rune_withdraw_list(scope, costs, args.get(3)),
        _ => Err(not_impl(scope, "CombatStyleLogic")),
    }
}

fn remaining_costs<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    spell: v8::Local<'s, v8::Value>,
    wielded: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<Vec<RemainingRuneCost>>> {
    let spell = cb::to_string(scope, spell)?;
    let mut names = Vec::new();
    if let Ok(list) = v8::Local::<v8::Array>::try_from(wielded) {
        for index in 0..list.length() {
            let item = cb::get_index(scope, wielded, index)?;
            names.push(cb::to_string(scope, item)?);
        }
    }
    Ok(crate::scene::selected_data::selected_data()
        .and_then(|data| data.runes_per_cast(&spell, &names)))
}

fn casts_available<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    costs: Option<Vec<RemainingRuneCost>>,
    held: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(costs) = costs else {
        return Ok(cb::num(scope, 0.0));
    };
    let held = Callback::plain(scope, held, "held");
    // `Math.min(...costs.map(...))`: every cost's `held` runs before the minimum.
    let mut least = f64::INFINITY;
    for cost in &costs {
        let rune = cb::string(scope, &cost.rune);
        let have = held.call(scope, &[rune])?;
        let per_cast = cb::num(scope, f64::from(cost.count));
        let casts = cb::div(scope, have, per_cast)?;
        // `Math.floor` is `ToNumber` then floor.
        let casts = number(scope, casts)?.floor();
        least = if casts.is_nan() || least.is_nan() {
            f64::NAN
        } else {
            least.min(casts)
        };
    }
    Ok(cb::num(scope, least))
}

fn rune_withdraw_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    costs: Option<Vec<RemainingRuneCost>>,
    casts: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let mut rows = Vec::new();
    for cost in costs.unwrap_or_default() {
        let per_cast = cb::num(scope, f64::from(cost.count));
        let count = cb::mul(scope, per_cast, casts)?;
        let rune = cb::string(scope, &cost.rune);
        rows.push(cb::object(scope, &[("rune", rune), ("count", count)])?);
    }
    Ok(v8::Array::new_with_elements(scope, &rows).into())
}

fn combat_style_controller<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = run_combat_style_controller(scope, &args);
    cb::finish(scope, rv, result);
}

fn run_combat_style_controller<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    let backend = args.get(1);
    let resolution = controller_resolution(scope, backend, args.get(2))?;
    match op.as_str() {
        "resolution" => Ok(resolution),
        "mode" => {
            if resolution.is_null_or_undefined() {
                Ok(v8::null(scope).into())
            } else {
                cb::get(scope, resolution, "mode")
            }
        }
        "has" => {
            if resolution.is_null_or_undefined() {
                return Ok(v8::Boolean::new(scope, false).into());
            }
            let mode = cb::get(scope, resolution, "mode")?;
            let current = cb::call_method(scope, backend, "currentMode", &[], "currentMode")?;
            Ok(v8::Boolean::new(scope, current.strict_equals(mode)).into())
        }
        "set" => {
            if resolution.is_null_or_undefined() {
                return Ok(v8::Boolean::new(scope, false).into());
            }
            let mode = cb::get(scope, resolution, "mode")?;
            cb::call_method(scope, backend, "selectMode", &[mode], "selectMode")
        }
        _ => Err(not_impl(scope, "CombatStyleController")),
    }
}

fn controller_resolution<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backend: v8::Local<'s, v8::Value>,
    style: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let offered = cb::call_method(scope, backend, "offeredModes", &[], "offeredModes")?;
    if offered.is_null() {
        return Ok(v8::null(scope).into());
    }
    let offered = controller_modes(scope, offered)?;
    let style = if style.is_string() {
        style.to_rust_string_lossy(scope)
    } else {
        String::new()
    };
    let resolution = crate::runtime::bindings::resolve_combat_style_modes(&style, &offered, None);
    let Some(requested) = resolution
        .get("requested")
        .and_then(serde_json::Value::as_str)
    else {
        return Ok(v8::null(scope).into());
    };
    let Some(effective) = resolution
        .get("effective")
        .and_then(serde_json::Value::as_str)
    else {
        return Ok(v8::null(scope).into());
    };
    let Some(mode) = resolution.get("mode").and_then(serde_json::Value::as_f64) else {
        return Ok(v8::null(scope).into());
    };
    let requested = cb::string(scope, requested);
    let effective = cb::string(scope, effective);
    let mode = cb::num(scope, mode);
    cb::object(
        scope,
        &[
            ("requested", requested),
            ("effective", effective),
            ("mode", mode),
        ],
    )
}

fn controller_modes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    offered: v8::Local<'s, v8::Value>,
) -> JsResult<'s, serde_json::Value> {
    let Ok(rows) = v8::Local::<v8::Array>::try_from(offered) else {
        return Ok(serde_json::Value::Null);
    };
    let mut modes = Vec::with_capacity(rows.length() as usize);
    for index in 0..rows.length() {
        let row = cb::get_index(scope, offered, index)?;
        let label = cb::get(scope, row, "label")?;
        let label = if label.is_string() {
            serde_json::Value::String(label.to_rust_string_lossy(scope))
        } else {
            serde_json::Value::Null
        };
        let mode = cb::get(scope, row, "mode")?;
        let mode = if mode.is_number() {
            mode.number_value(scope)
                .map(serde_json::Value::from)
                .unwrap_or(serde_json::Value::Null)
        } else {
            serde_json::Value::Null
        };
        modes.push(serde_json::json!({ "mode": mode, "label": label }));
    }
    Ok(serde_json::Value::Array(modes))
}
