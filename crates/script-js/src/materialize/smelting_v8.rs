//! Native recipe facts and calculations shared by smelting and Superheat Item.

use super::{callback_v8 as cb, value_v8};
use serde::Serialize;

type Value<'s> = v8::Local<'s, v8::Value>;

#[derive(Serialize)]
struct Recipe {
    bar: &'static str,
    level: i32,
    ingredients: &'static [Ingredient],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Ingredient {
    ore: &'static str,
    per_bar: i32,
}

const fn raw(ore: &'static str) -> Ingredient {
    Ingredient { ore, per_bar: 1 }
}

const fn coal(per_bar: i32) -> Ingredient {
    Ingredient {
        ore: "Coal",
        per_bar,
    }
}

// skill_smithing/configs/smelting/smelting.struct:1–115.
// Card order: rs2b0t data/smelting.ts:12–21.
const RECIPES: &[Recipe] = &[
    Recipe {
        bar: "Bronze",
        level: 1,
        ingredients: &[raw("Copper ore"), raw("Tin ore")],
    },
    Recipe {
        bar: "Iron",
        level: 15,
        ingredients: &[raw("Iron ore")],
    },
    Recipe {
        bar: "Silver",
        level: 20,
        ingredients: &[raw("Silver ore")],
    },
    Recipe {
        bar: "Steel",
        level: 30,
        ingredients: &[raw("Iron ore"), coal(2)],
    },
    Recipe {
        bar: "Gold",
        level: 40,
        ingredients: &[raw("Gold ore")],
    },
    Recipe {
        bar: "Mithril",
        level: 50,
        ingredients: &[raw("Mithril ore"), coal(4)],
    },
    Recipe {
        bar: "Adamant",
        level: 70,
        ingredients: &[raw("Adamantite ore"), coal(6)],
    },
    Recipe {
        bar: "Rune",
        level: 85,
        ingredients: &[raw("Runite ore"), coal(8)],
    },
];

// skill_magic/configs/magic_spells.dbrow:181–187.
const MAGIC_REQUIRED: i32 = 43;
const SUPERHEAT_FIRES: i32 = 4;
// player/configs/player.inv:1–3, less the Nature rune stack.
const SUPERHEAT_SLOTS: i32 = 28 - 1;

pub(crate) fn smelting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = smelting_result(scope, &args);
    cb::finish(scope, rv, result);
}

fn smelting_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let operation = args.get(0);
    if !operation.is_int32() {
        return Err(cb::not_impl(scope, "smelting operation"));
    }
    let operation = operation.int32_value(scope).unwrap_or(-1);
    match operation {
        0 => recipes(scope),
        1..=6 => ingredient_operation(scope, args, operation),
        7 => superheat_constants(scope),
        _ => Err(cb::not_impl(scope, "smelting operation")),
    }
}

/// `RECIPES` as JS rows.
fn recipes<'s>(scope: &mut v8::PinScope<'s, '_>) -> cb::JsResult<'s, Value<'s>> {
    value_v8::to_v8(scope, RECIPES).map_err(|err| cb::type_error(scope, &err.to_string()))
}

/// Operations 1 through 6, each over the `ingredients` of the recipe argument.
fn ingredient_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    operation: i32,
) -> cb::JsResult<'s, Value<'s>> {
    let field = cb::get(scope, args.get(1), "ingredients")?;
    let ingredients = v8::Local::<v8::Array>::try_from(field)
        .map_err(|_| cb::type_error(scope, "expected recipe.ingredients"))?;
    match operation {
        1 => total(scope, ingredients).map(|n| cb::num(scope, n)),
        2 => quantities(scope, ingredients, args.get(2)),
        3 => {
            let main = cb::get_index(scope, field, 0)?;
            cb::get(scope, main, "ore")
        }
        4 => smeltable(scope, ingredients, args.get(2)).map(|n| cb::num(scope, n)),
        5 => trip(scope, ingredients, args.get(2)).map(|n| cb::num(scope, n)),
        _ => {
            let funded = cb::number(scope, args.get(2))?;
            let trip = trip(scope, ingredients, args.get(3))?;
            let held = smeltable(scope, ingredients, args.get(4))?;
            Ok(cb::num(scope, minimum(minimum(funded, trip), held)))
        }
    }
}

/// Operation 7: the superheat constants.
fn superheat_constants<'s>(scope: &mut v8::PinScope<'s, '_>) -> cb::JsResult<'s, Value<'s>> {
    let fields = [
        (
            "MAGIC_REQUIRED",
            v8::Integer::new(scope, MAGIC_REQUIRED).into(),
        ),
        (
            "SUPERHEAT_FIRES",
            v8::Integer::new(scope, SUPERHEAT_FIRES).into(),
        ),
        (
            "SUPERHEAT_SLOTS",
            v8::Integer::new(scope, SUPERHEAT_SLOTS).into(),
        ),
    ];
    cb::object(scope, &fields)
}

fn per_bar<'s>(scope: &mut v8::PinScope<'s, '_>, row: Value<'s>) -> cb::JsResult<'s, f64> {
    let count = cb::get(scope, row, "perBar")?;
    cb::number(scope, count)
}

fn total<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: v8::Local<'s, v8::Array>,
) -> cb::JsResult<'s, f64> {
    let mut total = 0.0;
    for index in 0..rows.length() {
        let row = cb::get_index(scope, rows.into(), index)?;
        total += per_bar(scope, row)?;
    }
    Ok(total)
}

fn quantities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: v8::Local<'s, v8::Array>,
    bars: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let bars = cb::number(scope, bars)?;
    let mut output = Vec::with_capacity(rows.length() as usize);
    for index in 0..rows.length() {
        let row = cb::get_index(scope, rows.into(), index)?;
        let ore = cb::get(scope, row, "ore")?;
        let need = bars * per_bar(scope, row)?;
        let fields = [("ore", ore), ("count", cb::num(scope, need))];
        output.push(cb::object(scope, &fields)?);
    }
    Ok(v8::Array::new_with_elements(scope, &output).into())
}

fn minimum(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

fn smeltable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: v8::Local<'s, v8::Array>,
    count: Value<'s>,
) -> cb::JsResult<'s, f64> {
    let this = v8::undefined(scope).into();
    let mut limit = f64::INFINITY;
    for index in 0..rows.length() {
        let row = cb::get_index(scope, rows.into(), index)?;
        let ore = cb::get(scope, row, "ore")?;
        let held = cb::call(scope, count, this, &[ore], "oreCount")?;
        let held = cb::number(scope, held)?;
        limit = minimum(limit, (held / per_bar(scope, row)?).floor());
    }
    Ok(limit)
}

fn trip<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: v8::Local<'s, v8::Array>,
    use_fire_runes: Value<'s>,
) -> cb::JsResult<'s, f64> {
    let available = f64::from(SUPERHEAT_SLOTS) - cb::number(scope, use_fire_runes)?;
    Ok((available / total(scope, rows)?).floor())
}
