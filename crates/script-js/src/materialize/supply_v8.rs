//! Typed local V8 marshalling for v1 food supply helpers.
//! Not a rustyscript `register_function` JSON op.

use super::callback_v8;
use crate::scene::selected_data;
use rustyscript::Runtime;
use script::food_policy::{self, InvItemName};
const PENDING: &str = "__pending__";

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let context = runtime.deno_runtime().main_context();
    let mut scope = runtime.deno_runtime().handle_scope();
    let global = context.open(&mut scope).global(&mut scope);
    let count_name = v8::String::new(&mut scope, "__rs2b0t_food_count")
        .ok_or_else(|| "supply name food_count".to_string())?;
    let count_fn = v8::Function::new(&mut scope, food_count_v1_callback)
        .ok_or_else(|| "supply fn food_count".to_string())?;
    global
        .set(&mut scope, count_name.into(), count_fn.into())
        .ok_or_else(|| "supply set food_count".to_string())?;
    let heal_name = v8::String::new(&mut scope, "__rs2b0t_food_heal_amount")
        .ok_or_else(|| "supply name food_heal".to_string())?;
    let heal_fn = v8::Function::new(&mut scope, food_heal_v1_callback)
        .ok_or_else(|| "supply fn food_heal".to_string())?;
    global
        .set(&mut scope, heal_name.into(), heal_fn.into())
        .ok_or_else(|| "supply set food_heal".to_string())?;
    drop(scope);
    callback_v8::install(
        runtime,
        "__rs2b0t_should_eat_to_use_food",
        should_eat_to_use_food,
    )?;
    callback_v8::install(runtime, "__rs2b0t_eat_at_hp_threshold", eat_at_hp_threshold)?;
    callback_v8::install(runtime, "__rs2b0t_food_is_edible", food_is_edible)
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

/// Frozen `eatAtHpThreshold(maxHp, heal, minHp = MIN_EAT_HP)`
/// (`api/combat/food.ts:112-118`): `minHp` as given when `maxHp <= 0`; else
/// the HP a full heal fits under, kept below `maxHp` and at least `minHp`.
fn eat_at_hp_threshold<'s>(
    scope: &mut v8::HandleScope<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    #[cfg(feature = "memory-profile")]
    let capture_max_hp = {
        let value = args.get(0);
        value
            .is_number()
            .then(|| value.number_value(scope))
            .flatten()
    };
    #[cfg(feature = "memory-profile")]
    let capture_heal = {
        let value = args.get(1);
        value
            .is_number()
            .then(|| value.number_value(scope))
            .flatten()
    };
    #[cfg(feature = "memory-profile")]
    let capture_min_hp = {
        let value = args.get(2);
        if value.is_undefined() {
            Some(f64::from(food_policy::MIN_EAT_HP))
        } else if value.is_number() {
            value.number_value(scope)
        } else {
            None
        }
    };
    let result = (|| {
        let max_hp = args.get(0);
        let heal = args.get(1);
        let min_hp = match args.get(2) {
            min_hp if min_hp.is_undefined() => {
                callback_v8::num(scope, f64::from(food_policy::MIN_EAT_HP))
            }
            min_hp => min_hp,
        };
        let zero = callback_v8::num(scope, 0.0);
        if callback_v8::le(scope, max_hp, zero)? {
            return Ok(min_hp);
        }
        let heal = js_max(0.0, callback_v8::number(scope, heal)?);
        let heal = callback_v8::num(scope, heal);
        let full_use = callback_v8::sub(scope, max_hp, heal)?;
        let one = callback_v8::num(scope, 1.0);
        let below_max = callback_v8::sub(scope, max_hp, one)?;
        let below_max = callback_v8::number(scope, below_max)?;
        let full_use = callback_v8::number(scope, full_use)?;
        let capped = js_min(below_max, full_use);
        let floor = callback_v8::number(scope, min_hp)?;
        Ok(callback_v8::num(scope, js_max(floor, capped)))
    })();
    #[cfg(feature = "memory-profile")]
    {
        let returned_hp = result.as_ref().ok().and_then(|value| {
            value
                .is_number()
                .then(|| value.number_value(scope))
                .flatten()
        });
        crate::runtime::memory_profile::capture_eat_threshold(
            capture_max_hp,
            capture_heal,
            capture_min_hp,
            returned_hp,
        );
    }
    callback_v8::finish(scope, rv, result);
}

/// Frozen `shouldEatToUseFood` (`api/combat/food.ts:124-143`) with the
/// caller's option values under JS comparison semantics: nothing to eat or
/// no HP read (`:131-133`); at or below the floor (`:134-137`); a heal of
/// zero or less never eats (`:138-141`); else only when the full heal fits
/// (`:142`).
fn should_eat_to_use_food<'s>(
    scope: &mut v8::HandleScope<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let opts = args.get(0);
        let zero = callback_v8::num(scope, 0.0);
        let food_count = callback_v8::get(scope, opts, "foodCount")?;
        if callback_v8::le(scope, food_count, zero)? {
            return Ok(false);
        }
        let hp = callback_v8::get(scope, opts, "hp")?;
        if callback_v8::le(scope, hp, zero)? {
            return Ok(false);
        }
        let max_hp = callback_v8::get(scope, opts, "maxHp")?;
        if callback_v8::le(scope, max_hp, zero)? {
            return Ok(false);
        }
        let min_hp = callback_v8::get(scope, opts, "minHp")?;
        let min_hp = if min_hp.is_null_or_undefined() {
            callback_v8::num(scope, f64::from(food_policy::MIN_EAT_HP))
        } else {
            min_hp
        };
        if callback_v8::le(scope, hp, min_hp)? {
            return Ok(true);
        }
        let heal = callback_v8::get(scope, opts, "heal")?;
        // `Math.max(0, heal)`: NaN stays NaN, which is not `<= 0`.
        let heal = js_max(0.0, callback_v8::number(scope, heal)?);
        if heal <= 0.0 {
            return Ok(false);
        }
        let room = callback_v8::sub(scope, max_hp, hp)?;
        let heal = callback_v8::num(scope, heal);
        callback_v8::ge(scope, room, heal)
    })()
    .map(|eat| v8::Boolean::new(scope, eat).into());
    callback_v8::finish(scope, rv, result);
}

fn food_count_v1_callback(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    match run_food_count_v1(scope, &args) {
        Ok(count) => {
            rv.set(v8::Integer::new(scope, i32::try_from(count).unwrap_or(i32::MAX)).into())
        }
        Err(err) if err == PENDING => {}
        Err(err) => throw_error(scope, &err),
    }
}

/// Frozen v1 `foodHealAmount`: the heal as a number, or the explicit
/// "game data unavailable" error when the answer needs selected facts.
fn food_heal_v1_callback(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let food_name = match js_to_string(scope, args.get(0)) {
        Ok(name) => name,
        Err(err) if err == PENDING => return,
        Err(err) => {
            throw_error(scope, &err);
            return;
        }
    };
    match food_policy::frozen_food_heal_amount(
        selected_data::selected_data().as_deref(),
        &food_name,
    ) {
        Some(heal) => rv.set(v8::Integer::new(scope, heal).into()),
        None => throw_error(scope, selected_data::GAME_DATA_UNAVAILABLE),
    }
}

fn run_food_count_v1(
    scope: &mut v8::HandleScope,
    args: &v8::FunctionCallbackArguments,
) -> Result<usize, String> {
    let items_val = args.get(0);
    if !js_array_is_array(scope, items_val) {
        return Ok(0);
    }
    let items = parse_v1_items(scope, items_val)?;
    if items.is_empty() {
        return Ok(0);
    }
    let food_name = js_to_string(scope, args.get(1))?;
    Ok(food_policy::food_count(
        selected_data::selected_data().as_deref(),
        &items,
        &food_name,
    ))
}

fn food_is_edible(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let result = (|| {
        let item = args.get(0);
        if item.is_null_or_undefined() {
            return Err("invalid-args".to_string());
        }
        let noted = item_noted(scope, item)?;
        if noted {
            return Ok(false);
        }
        let item = InvItemName {
            name: item_name(scope, item)?,
            noted,
        };
        let food_name = js_to_string(scope, args.get(1))?;
        Ok(food_policy::is_edible_food(
            selected_data::selected_data().as_deref(),
            &item,
            &food_name,
        ))
    })();
    match result {
        Ok(edible) => rv.set(v8::Boolean::new(scope, edible).into()),
        Err(err) if err == PENDING => {}
        Err(err) => throw_error(scope, &err),
    }
}

fn parse_v1_items(
    scope: &mut v8::HandleScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<InvItemName>, String> {
    let Some(obj) = value.to_object(scope) else {
        return Ok(Vec::new());
    };
    let len = array_len(scope, obj)?;
    let mut out = Vec::new();
    for i in 0..len {
        let item = index_at(scope, obj, i)?;
        if js_is_falsy(scope, item) {
            continue;
        }
        out.push(InvItemName {
            name: item_name(scope, item)?,
            noted: item_noted(scope, item)?,
        });
    }
    Ok(out)
}

fn item_noted(scope: &mut v8::HandleScope, item: v8::Local<v8::Value>) -> Result<bool, String> {
    let Some(obj) = item.to_object(scope) else {
        return Ok(false);
    };
    let key = v8::String::new(scope, "noted").ok_or_else(|| "string".to_string())?;
    let Some(noted) = obj.get(scope, key.into()) else {
        return Err(PENDING.into());
    };
    Ok(noted.boolean_value(scope))
}

fn item_name(
    scope: &mut v8::HandleScope,
    item: v8::Local<v8::Value>,
) -> Result<Option<String>, String> {
    let Some(obj) = item.to_object(scope) else {
        return Ok(None);
    };
    let key = v8::String::new(scope, "name").ok_or_else(|| "string".to_string())?;
    let Some(name) = obj.get(scope, key.into()) else {
        return Err(PENDING.into());
    };
    if name.is_null_or_undefined() {
        return Ok(None);
    }
    Ok(Some(js_to_string(scope, name)?))
}

fn js_is_falsy(scope: &mut v8::HandleScope, value: v8::Local<v8::Value>) -> bool {
    if value.is_null_or_undefined() || value.is_false() {
        return true;
    }
    if value.is_number() {
        let n = value.number_value(scope).unwrap_or(f64::NAN);
        return n == 0.0 || n.is_nan();
    }
    if value.is_string() {
        return value.to_rust_string_lossy(scope).is_empty();
    }
    false
}

fn js_array_is_array(scope: &mut v8::HandleScope, value: v8::Local<v8::Value>) -> bool {
    if value.is_array() {
        return true;
    }
    let context = scope.get_current_context();
    let global = context.global(scope);
    let Some(array_key) = v8::String::new(scope, "Array") else {
        return false;
    };
    let Some(array_val) = global.get(scope, array_key.into()) else {
        return false;
    };
    let Some(array_obj) = array_val.to_object(scope) else {
        return false;
    };
    let Some(is_array_key) = v8::String::new(scope, "isArray") else {
        return false;
    };
    let Some(fn_val) = array_obj.get(scope, is_array_key.into()) else {
        return false;
    };
    let Ok(func) = v8::Local::<v8::Function>::try_from(fn_val) else {
        return false;
    };
    let Some(result) = func.call(scope, array_val, &[value]) else {
        return false;
    };
    result.boolean_value(scope)
}

fn array_len(scope: &mut v8::HandleScope, obj: v8::Local<v8::Object>) -> Result<u32, String> {
    let key = v8::String::new(scope, "length").ok_or_else(|| "string".to_string())?;
    let Some(len) = obj.get(scope, key.into()) else {
        return Err(PENDING.into());
    };
    let n = len
        .number_value(scope)
        .ok_or_else(|| "invalid-args".to_string())?;
    if !n.is_finite() || n < 0.0 {
        return Err("invalid-args".into());
    }
    Ok(n as u32)
}

fn index_at<'s>(
    scope: &mut v8::HandleScope<'s>,
    obj: v8::Local<'s, v8::Object>,
    i: u32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    obj.get_index(scope, i).ok_or_else(|| PENDING.to_string())
}

fn js_to_string(
    scope: &mut v8::HandleScope,
    value: v8::Local<v8::Value>,
) -> Result<String, String> {
    if value.is_null() {
        return Ok("null".into());
    }
    if value.is_undefined() {
        return Ok("undefined".into());
    }
    match value.to_string(scope) {
        Some(s) => Ok(s.to_rust_string_lossy(scope)),
        None => Err(PENDING.into()),
    }
}

fn throw_error(scope: &mut v8::HandleScope, message: &str) {
    if let Some(s) = v8::String::new(scope, message) {
        let exc = v8::Exception::error(scope, s);
        scope.throw_exception(exc);
    }
}
