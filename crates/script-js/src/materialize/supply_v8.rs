//! Typed local JS marshalling for v1 food supply helpers.

use super::callback_v8 as cb;
use crate::food_policy::{self, InvItemName};
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use crate::scene::selected_data;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_food_count", food_count_v1_callback)?;
    cb::install(runtime, "__rs2b0t_food_heal_amount", food_heal_v1_callback)?;
    cb::install(
        runtime,
        "__rs2b0t_should_eat_to_use_food",
        should_eat_to_use_food,
    )?;
    cb::install(runtime, "__rs2b0t_eat_at_hp_threshold", eat_at_hp_threshold)?;
    cb::install(runtime, "__rs2b0t_food_is_edible", food_is_edible)
}

/// JS `Math.max(a, b)`: NaN wins, and `+0` beats `-0`.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_positive() {
            a
        } else {
            b
        }
    } else {
        a.max(b)
    }
}

/// JS `Math.min(a, b)`: NaN wins, and `-0` beats `+0`.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() {
            a
        } else {
            b
        }
    } else {
        a.min(b)
    }
}

/// Frozen `eatAtHpThreshold(maxHp, heal, minHp = MIN_EAT_HP)`.
fn eat_at_hp_threshold<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    #[cfg(feature = "memory-profile")]
    let capture_max_hp = number_or_none(&args.get(scope, 0));
    #[cfg(feature = "memory-profile")]
    let capture_heal = number_or_none(&args.get(scope, 1));
    #[cfg(feature = "memory-profile")]
    let capture_min_hp = {
        let value = args.get(scope, 2);
        if value.is_undefined() {
            Some(f64::from(food_policy::MIN_EAT_HP))
        } else {
            value.as_f64()
        }
    };
    let result = eat_at_hp_threshold_value(scope, &args);
    #[cfg(feature = "memory-profile")]
    {
        let returned_hp = result.as_ref().ok().and_then(Val::as_f64);
        crate::runtime::memory_profile::capture_eat_threshold(
            capture_max_hp,
            capture_heal,
            capture_min_hp,
            returned_hp,
        );
    }
    result
}

#[cfg(feature = "memory-profile")]
fn number_or_none(value: &Val<'_>) -> Option<f64> {
    value.as_f64()
}

fn eat_at_hp_threshold_value<'js>(
    scope: &mut Scope<'js>,
    args: &CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let max_hp = args.get(scope, 0);
    let heal = args.get(scope, 1);
    let min_hp = match args.get(scope, 2) {
        min_hp if min_hp.is_undefined() => cb::num(scope, f64::from(food_policy::MIN_EAT_HP)),
        min_hp => min_hp,
    };
    let zero = cb::num(scope, 0.0);
    if cb::le(scope, max_hp.clone(), zero.clone())? {
        return Ok(min_hp);
    }
    let heal = js_max(0.0, cb::number(scope, &heal)?);
    let full_use = cb::sub(scope, max_hp.clone(), cb::num(scope, heal))?;
    let below_max = cb::number(scope, &cb::sub(scope, max_hp, cb::num(scope, 1.0))?)?;
    let full_use = cb::number(scope, &full_use)?;
    let floor = cb::number(scope, &min_hp)?;
    Ok(cb::num(scope, js_max(floor, js_min(below_max, full_use))))
}

/// Frozen `shouldEatToUseFood` with the caller's option values under JS comparison semantics.
fn should_eat_to_use_food<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let opts = args.get(scope, 0);
    let zero = cb::num(scope, 0.0);
    let food_count = cb::get(scope, &opts, "foodCount")?;
    if cb::le(scope, food_count, zero.clone())? {
        return Ok(cb::boolean(scope, false));
    }
    let hp = cb::get(scope, &opts, "hp")?;
    if cb::le(scope, hp.clone(), zero.clone())? {
        return Ok(cb::boolean(scope, false));
    }
    let max_hp = cb::get(scope, &opts, "maxHp")?;
    if cb::le(scope, max_hp.clone(), zero)? {
        return Ok(cb::boolean(scope, false));
    }
    let min_hp = cb::get(scope, &opts, "minHp")?;
    let min_hp = if min_hp.is_null_or_undefined() {
        cb::num(scope, f64::from(food_policy::MIN_EAT_HP))
    } else {
        min_hp
    };
    if cb::le(scope, hp.clone(), min_hp)? {
        return Ok(cb::boolean(scope, true));
    }
    let heal = cb::get(scope, &opts, "heal")?;
    let heal = js_max(0.0, cb::number(scope, &heal)?);
    if heal <= 0.0 {
        return Ok(cb::boolean(scope, false));
    }
    let room = cb::sub(scope, max_hp, hp)?;
    cb::ge(scope, room, cb::num(scope, heal)).map(|eat| cb::boolean(scope, eat))
}

fn food_count_v1_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let count = run_food_count_v1(scope, &args)?;
    Ok(cb::num(
        scope,
        i32::try_from(count).unwrap_or(i32::MAX) as f64,
    ))
}

/// Frozen v1 `foodHealAmount`.
fn food_heal_v1_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let food_name = cb::to_string(scope, &args.get(scope, 0))?;
    match food_policy::frozen_food_heal_amount(
        selected_data::selected_data().as_deref(),
        &food_name,
    ) {
        Some(heal) => Ok(cb::num(scope, f64::from(heal))),
        None => Err(cb::type_error(scope, selected_data::GAME_DATA_UNAVAILABLE)),
    }
}

fn run_food_count_v1<'js>(scope: &mut Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, usize> {
    let items_val = args.get(scope, 0);
    let Some(items) = items_val.as_arr() else {
        return Ok(0);
    };
    let items = parse_v1_items(scope, &items)?;
    if items.is_empty() {
        return Ok(0);
    }
    let food_name = cb::to_string(scope, &args.get(scope, 1))?;
    Ok(food_policy::food_count(
        selected_data::selected_data().as_deref(),
        &items,
        &food_name,
    ))
}

fn food_is_edible<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let item = args.get(scope, 0);
    if item.is_null_or_undefined() {
        return Err(cb::type_error(scope, "invalid-args"));
    }
    let noted = item_noted(scope, &item)?;
    if noted {
        return Ok(cb::boolean(scope, false));
    }
    let food_name = cb::to_string(scope, &args.get(scope, 1))?;
    let item = InvItemName {
        name: item_name(scope, &item)?,
        noted,
    };
    let edible =
        food_policy::is_edible_food(selected_data::selected_data().as_deref(), &item, &food_name);
    Ok(cb::boolean(scope, edible))
}

fn parse_v1_items<'js>(
    scope: &Scope<'js>,
    values: &crate::js_engine::Arr<'js>,
) -> JsResult<'js, Vec<InvItemName>> {
    let mut out = Vec::new();
    for index in 0..values.len() {
        let item = values.get(scope, index)?;
        if !item.is_truthy() {
            continue;
        }
        out.push(InvItemName {
            name: item_name(scope, &item)?,
            noted: item_noted(scope, &item)?,
        });
    }
    Ok(out)
}

fn item_noted<'js>(scope: &Scope<'js>, item: &Val<'js>) -> JsResult<'js, bool> {
    let Some(obj) = item.as_obj() else {
        return Ok(false);
    };
    Ok(cb::truthy(&obj.get(scope, "noted")?))
}

fn item_name<'js>(scope: &Scope<'js>, item: &Val<'js>) -> JsResult<'js, Option<String>> {
    let Some(obj) = item.as_obj() else {
        return Ok(None);
    };
    let name = obj.get(scope, "name")?;
    if name.is_null_or_undefined() {
        return Ok(None);
    }
    Ok(Some(cb::to_string(scope, &name)?))
}
