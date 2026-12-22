//! Native recipe facts and calculations shared by smelting and Superheat Item.

use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use serde::Serialize;

type Value<'s> = Val<'s>;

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

const MAGIC_REQUIRED: i32 = 43;
const SUPERHEAT_FIRES: i32 = 4;
const SUPERHEAT_SLOTS: i32 = 28 - 1;

pub(crate) fn smelting<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    smelting_result(scope, args)
}

fn smelting_result<'s>(scope: &mut Scope<'s>, args: CallArgs<'s>) -> JsResult<'s, Value<'s>> {
    let operation = args.get(scope, 0);
    let Some(operation) = operation.as_i32() else {
        return Err(cb::not_impl(scope, "smelting operation"));
    };
    match operation {
        0 => recipes(scope),
        1..=6 => ingredient_operation(scope, &args, operation),
        7 => superheat_constants(scope),
        _ => Err(cb::not_impl(scope, "smelting operation")),
    }
}

/// `RECIPES` as JS rows.
fn recipes<'s>(scope: &mut Scope<'s>) -> JsResult<'s, Value<'s>> {
    crate::js_engine::to_js(scope, RECIPES).map_err(|err| cb::type_error(scope, &err.to_string()))
}

/// Operations 1 through 6, each over the `ingredients` of the recipe argument.
fn ingredient_operation<'s>(
    scope: &mut Scope<'s>,
    args: &CallArgs<'s>,
    operation: i32,
) -> JsResult<'s, Value<'s>> {
    let field = cb::get(scope, &args.get(scope, 1), "ingredients")?;
    let ingredients = field
        .as_arr()
        .ok_or_else(|| cb::type_error(scope, "expected recipe.ingredients"))?;
    match operation {
        1 => total(scope, &ingredients).map(|n| cb::num(scope, n)),
        2 => quantities(scope, &ingredients, args.get(scope, 2)),
        3 => {
            let main = cb::get_index(scope, &field, 0)?;
            cb::get(scope, &main, "ore")
        }
        4 => smeltable(scope, &ingredients, args.get(scope, 2)).map(|n| cb::num(scope, n)),
        5 => trip(scope, &ingredients, args.get(scope, 2)).map(|n| cb::num(scope, n)),
        _ => {
            let funded = cb::number(scope, &args.get(scope, 2))?;
            let trip = trip(scope, &ingredients, args.get(scope, 3))?;
            let held = smeltable(scope, &ingredients, args.get(scope, 4))?;
            Ok(cb::num(scope, minimum(minimum(funded, trip), held)))
        }
    }
}

/// Operation 7: the superheat constants.
fn superheat_constants<'s>(scope: &mut Scope<'s>) -> JsResult<'s, Value<'s>> {
    let fields = [
        ("MAGIC_REQUIRED", cb::num(scope, f64::from(MAGIC_REQUIRED))),
        (
            "SUPERHEAT_FIRES",
            cb::num(scope, f64::from(SUPERHEAT_FIRES)),
        ),
        (
            "SUPERHEAT_SLOTS",
            cb::num(scope, f64::from(SUPERHEAT_SLOTS)),
        ),
    ];
    cb::object(scope, &fields)
}

fn per_bar<'s>(scope: &mut Scope<'s>, row: &Value<'s>) -> JsResult<'s, f64> {
    let count = cb::get(scope, row, "perBar")?;
    cb::number(scope, &count)
}

fn total<'s>(scope: &mut Scope<'s>, rows: &crate::js_engine::Arr<'s>) -> JsResult<'s, f64> {
    let mut total = 0.0;
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        total += per_bar(scope, &row)?;
    }
    Ok(total)
}

fn quantities<'s>(
    scope: &mut Scope<'s>,
    rows: &crate::js_engine::Arr<'s>,
    bars: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let bars = cb::number(scope, &bars)?;
    let mut output = Vec::with_capacity(rows.len());
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        let ore = cb::get(scope, &row, "ore")?;
        let need = bars * per_bar(scope, &row)?;
        let fields = [("ore", ore), ("count", cb::num(scope, need))];
        output.push(cb::object(scope, &fields)?);
    }
    let array = scope.new_array()?;
    for (index, value) in output.into_iter().enumerate() {
        array.set(scope, index, value)?;
    }
    Ok(array.into_val())
}

fn minimum(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

fn smeltable<'s>(
    scope: &mut Scope<'s>,
    rows: &crate::js_engine::Arr<'s>,
    count: Value<'s>,
) -> JsResult<'s, f64> {
    let this = scope.undefined();
    let mut limit = f64::INFINITY;
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        let ore = cb::get(scope, &row, "ore")?;
        let held = cb::call(scope, &count, this.clone(), &[ore], "oreCount")?;
        let held = cb::number(scope, &held)?;
        limit = minimum(limit, (held / per_bar(scope, &row)?).floor());
    }
    Ok(limit)
}

fn trip<'s>(
    scope: &mut Scope<'s>,
    rows: &crate::js_engine::Arr<'s>,
    use_fire_runes: Value<'s>,
) -> JsResult<'s, f64> {
    let available = f64::from(SUPERHEAT_SLOTS) - cb::number(scope, &use_fire_runes)?;
    Ok((available / total(scope, rows)?).floor())
}
