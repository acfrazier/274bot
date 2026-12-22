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

use super::callback_v8::{
    self as cb, not_impl, number, CallArgs, Callback, JsResult, Scope, Throw, Val,
};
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
fn dragon_melee_style<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let requested = args.get(scope, 0);
    let weapon = args.get(scope, 1);
    if weapon.is_null_or_undefined()
        || !cb::to_string(scope, &weapon)?
            .trim()
            .eq_ignore_ascii_case("dragon longsword")
    {
        return Ok(requested);
    }
    let active = args.get(scope, 3);
    let dragons = if cb::truthy(&active) {
        dragon_name(&cb::to_string(scope, &active)?)
    } else {
        let targets = args.get(scope, 2);
        let len = cb::array_length(scope, &targets)?;
        if len == 0 {
            return Ok(requested);
        }
        let poll = cb::Poll::default();
        for i in 0..len {
            poll.check(scope)?;
            let target = cb::get_index(scope, &targets, i)?;
            if !dragon_name(&cb::to_string(scope, &target)?) {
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
fn js_number(value: &Val<'_>) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}

/// An `AttackClock` instance slot; an unknown or malformed one is `not impl`.
fn clock_slot<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, usize> {
    let slot = number(scope, value)?;
    if slot.is_finite() && slot >= 0.0 && slot.fract() == 0.0 {
        Ok(slot as usize)
    } else {
        Err(not_impl(scope, "AttackClock"))
    }
}

fn unknown_clock<'js>(scope: &Scope<'js>) -> Throw<'js> {
    not_impl(scope, "AttackClock")
}

/// Frozen `swingStartedThisTick()` (`fightUpkeep.ts:16-19`): the module clock.
fn swing_started<'js>(scope: &mut Scope<'js>, _args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    Ok(scope.bool(crate::scene::attack_clock::swing_started_this_tick()))
}

/// `new AttackClock()` (`eatTiming.ts:27-29`): the new instance's slot.
fn clock_new<'js>(scope: &mut Scope<'js>, _args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    Ok(cb::num(
        scope,
        crate::scene::attack_clock::clock_new() as f64,
    ))
}

/// `clock.observe(anim, tick)` (`eatTiming.ts:31-39`) with the caller's anim.
fn clock_observe<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let slot = clock_slot(scope, &args.get(scope, 0))?;
    let anim = js_number(&args.get(scope, 1));
    let tick = js_number(&args.get(scope, 2));
    crate::scene::attack_clock::clock_observe(slot, anim, tick)
        .map(|()| scope.undefined())
        .ok_or_else(|| unknown_clock(scope))
}

/// `clock.attackedThisTick(tick)` (`eatTiming.ts:42-44`).
fn clock_attacked<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let slot = clock_slot(scope, &args.get(scope, 0))?;
    let tick = js_number(&args.get(scope, 1));
    crate::scene::attack_clock::clock_attacked(slot, tick)
        .map(|attacked| scope.bool(attacked))
        .ok_or_else(|| unknown_clock(scope))
}

/// `clock.reset()` (`eatTiming.ts:46-49`).
fn clock_reset<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let slot = clock_slot(scope, &args.get(scope, 0))?;
    crate::scene::attack_clock::clock_reset(slot)
        .map(|()| scope.undefined())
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
fn parse_combat_style<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let name = cb::to_string(scope, &args.get(scope, 0))?;
    Ok(cb::string(scope, melee_style(&name).unwrap_or("strength")))
}

/// Frozen `tryParseCombatStyle` (`CombatStyle.ts:47-49`): unknown is `null`.
fn try_parse_combat_style<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = cb::to_string(scope, &args.get(scope, 0))?;
    Ok(match melee_style(&name) {
        Some(style) => cb::string(scope, style),
        None => scope.null(),
    })
}

/// Frozen `parseRangeStyle` (`CombatStyle.ts:181-183`): unknown is mode 1.
fn parse_range_style<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let name = cb::to_string(scope, &args.get(scope, 0))?;
    Ok(cb::num(scope, range_mode(&name).unwrap_or(1.0)))
}

pub(crate) fn melee_levels<'js>(
    scope: &mut Scope<'js>,
    levels: Val<'js>,
) -> JsResult<'js, [f64; 3]> {
    let attack = cb::get(scope, &levels, "attack")?;
    let strength = cb::get(scope, &levels, "strength")?;
    let defence = cb::get(scope, &levels, "defence")?;
    Ok([
        number(scope, &attack)?,
        number(scope, &strength)?,
        number(scope, &defence)?,
    ])
}

fn minimum_melee_style_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let attack = number(scope, &args.get(scope, 0))?;
    let strength = number(scope, &args.get(scope, 1))?;
    let defence = number(scope, &args.get(scope, 2))?;
    Ok(cb::string(
        scope,
        minimum_melee_style(attack, strength, defence),
    ))
}

/// Frozen `describeCombatStyle(resolution)` (`api/combat/CombatStyle.ts:148-169`):
/// the trained skills of the style the weapon actually offers (`effective`,
/// `:150-163`), with `; <requested> unavailable` when the requested style
/// fell back (`:165-167`).
fn describe_combat_style<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let resolution = args.get(scope, 0);
    let effective = cb::get(scope, &resolution, "effective")?;
    let description = effective
        .as_rust_string()
        .and_then(|effective| match effective.as_str() {
            "attack" => Some("attack (training Attack)"),
            "strength" => Some("strength (training Strength)"),
            "controlled" => Some("controlled (training Attack, Strength & Defence)"),
            "defence" => Some("defence (training Defence)"),
            "minimum" => Some("minimum"),
            _ => None,
        });
    let requested = cb::get(scope, &resolution, "requested")?;
    if requested
        .as_rust_string()
        .is_some_and(|text| text == "minimum")
    {
        return Ok(cb::string(
            scope,
            &format!("minimum → {}", description.unwrap_or("undefined")),
        ));
    }
    if requested.strict_equals(&effective) {
        return Ok(match description {
            Some(description) => cb::string(scope, description),
            None => scope.undefined(),
        });
    }
    let Some(description) = description else {
        return Err(cb::type_error(
            scope,
            "Cannot read properties of undefined (reading 'slice')",
        ));
    };
    let requested = cb::to_string(scope, &requested)?;
    let open = &description[..description.len() - 1];
    Ok(cb::string(
        scope,
        &format!("{open}; {requested} unavailable)"),
    ))
}

fn combat_style<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let op = scope.to_js_string(&args.get(scope, 0)).unwrap_or_default();
    let costs = remaining_costs(scope, &args.get(scope, 1), &args.get(scope, 2))?;
    match op.as_str() {
        "castsAvailable" => casts_available(scope, costs, args.get(scope, 3)),
        "runeWithdrawList" => rune_withdraw_list(scope, costs, &args.get(scope, 3)),
        _ => Err(not_impl(scope, "CombatStyleLogic")),
    }
}

fn remaining_costs<'js>(
    scope: &Scope<'js>,
    spell: &Val<'js>,
    wielded: &Val<'js>,
) -> JsResult<'js, Option<Vec<RemainingRuneCost>>> {
    let spell = cb::to_string(scope, spell)?;
    let mut names = Vec::new();
    if let Some(list) = wielded.as_arr() {
        for index in 0..list.len() {
            let item = list.get(scope, index)?;
            names.push(cb::to_string(scope, &item)?);
        }
    }
    Ok(crate::scene::selected_data::selected_data()
        .and_then(|data| data.runes_per_cast(&spell, &names)))
}

fn casts_available<'js>(
    scope: &Scope<'js>,
    costs: Option<Vec<RemainingRuneCost>>,
    held: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(costs) = costs else {
        return Ok(cb::num(scope, 0.0));
    };
    let held = Callback::plain(scope, held, "held");
    let mut least = f64::INFINITY;
    for cost in &costs {
        let rune = cb::string(scope, &cost.rune);
        let have = held.call(scope, &[rune])?;
        let per_cast = cb::num(scope, f64::from(cost.count));
        let casts = cb::div(scope, have, per_cast)?;
        let casts = number(scope, &casts)?.floor();
        least = if casts.is_nan() || least.is_nan() {
            f64::NAN
        } else {
            least.min(casts)
        };
    }
    Ok(cb::num(scope, least))
}

fn rune_withdraw_list<'js>(
    scope: &Scope<'js>,
    costs: Option<Vec<RemainingRuneCost>>,
    casts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let mut rows = Vec::new();
    for cost in costs.unwrap_or_default() {
        let per_cast = cb::num(scope, f64::from(cost.count));
        let count = cb::mul(scope, per_cast, casts.clone())?;
        let rune = cb::string(scope, &cost.rune);
        rows.push(cb::object(scope, &[("rune", rune), ("count", count)])?);
    }
    Ok(scope.new_array_from(&rows)?.into_val())
}

fn combat_style_controller<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let op = scope.to_js_string(&args.get(scope, 0)).unwrap_or_default();
    let backend = args.get(scope, 1);
    let resolution = controller_resolution(scope, &backend, &args.get(scope, 2))?;
    match op.as_str() {
        "resolution" => Ok(resolution),
        "mode" => {
            if resolution.is_null_or_undefined() {
                Ok(scope.null())
            } else {
                cb::get(scope, &resolution, "mode")
            }
        }
        "has" => {
            if resolution.is_null_or_undefined() {
                return Ok(scope.bool(false));
            }
            let mode = cb::get(scope, &resolution, "mode")?;
            let current = cb::call_method(scope, &backend, "currentMode", &[], "currentMode")?;
            Ok(scope.bool(current.strict_equals(&mode)))
        }
        "set" => {
            if resolution.is_null_or_undefined() {
                return Ok(scope.bool(false));
            }
            let mode = cb::get(scope, &resolution, "mode")?;
            cb::call_method(scope, &backend, "selectMode", &[mode], "selectMode")
        }
        _ => Err(not_impl(scope, "CombatStyleController")),
    }
}

fn controller_resolution<'js>(
    scope: &Scope<'js>,
    backend: &Val<'js>,
    style: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let offered = cb::call_method(scope, backend, "offeredModes", &[], "offeredModes")?;
    if offered.is_null() {
        return Ok(scope.null());
    }
    let offered = controller_modes(scope, &offered)?;
    let style = style.as_rust_string().unwrap_or_default();
    let resolution = crate::runtime::bindings::resolve_combat_style_modes(&style, &offered, None);
    let Some(requested) = resolution
        .get("requested")
        .and_then(serde_json::Value::as_str)
    else {
        return Ok(scope.null());
    };
    let Some(effective) = resolution
        .get("effective")
        .and_then(serde_json::Value::as_str)
    else {
        return Ok(scope.null());
    };
    let Some(mode) = resolution.get("mode").and_then(serde_json::Value::as_f64) else {
        return Ok(scope.null());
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

fn controller_modes<'js>(
    scope: &Scope<'js>,
    offered: &Val<'js>,
) -> JsResult<'js, serde_json::Value> {
    let Some(rows) = offered.as_arr() else {
        return Ok(serde_json::Value::Null);
    };
    let mut modes = Vec::with_capacity(rows.len());
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        let label = cb::get(scope, &row, "label")?;
        let label = label
            .as_rust_string()
            .map_or(serde_json::Value::Null, serde_json::Value::String);
        let mode = cb::get(scope, &row, "mode")?;
        let mode = mode
            .as_f64()
            .map_or(serde_json::Value::Null, serde_json::Value::from);
        modes.push(serde_json::json!({ "mode": mode, "label": label }));
    }
    Ok(serde_json::Value::Array(modes))
}
