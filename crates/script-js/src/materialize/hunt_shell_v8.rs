//! Native half of the upstream HuntingBot and Parked compatibility shim.
//!
//! The bot object remains the authored instance state: subclasses and the
//! scheduler read and write its public fields directly. This helper owns the
//! frozen base-class methods and delegates XP and frame operations to the
//! existing adapters passed by the shim.

use super::callback_v8 as cb;
use crate::js_engine::{Arr, CallArgs, Scope, Val};
use crate::runtime::v8_runtime::Runtime;

const PARK_TICKS: f64 = 10.0;
const LOOT_SHOWN: usize = 6;
const PARK_ROWS: f64 = 2.0;
const CONTROL_ROWS: f64 = 2.0;
const PARK_FG: &str = "#e0705a";
const TARGET_STROKE: &str = "rgba(255, 224, 64, 0.55)";

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_hunt_shell", hunt_shell_callback)
}

fn hunt_shell_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    dispatch(scope, args)
}

fn dispatch<'s>(scope: &mut Scope<'s>, args: CallArgs<'s>) -> cb::JsResult<'s, Val<'s>> {
    let op_value = args.get(scope, 0);
    let op = cb::to_string(scope, &op_value)?;
    match op.as_str() {
        "outlineTarget" | "paintLevels" | "paintLoot" | "paintParkReason" => {
            paint_dispatch(scope, &op, &args)
        }
        _ => bot_dispatch(scope, &op, &args),
    }
}

/// The painting operations: each draws onto the paint context the shim passes.
fn paint_dispatch<'s>(
    scope: &mut Scope<'s>,
    op: &str,
    args: &CallArgs<'s>,
) -> cb::JsResult<'s, Val<'s>> {
    let bot = args.get(scope, 1);
    match op {
        "outlineTarget" => outline_target(scope, bot, args.get(scope, 2), args.get(scope, 3)),
        "paintLevels" => paint_levels(
            scope,
            bot,
            args.get(scope, 2),
            args.get(scope, 3),
            args.get(scope, 4),
        ),
        "paintLoot" => paint_loot(scope, bot, args.get(scope, 2), args.get(scope, 3)),
        "paintParkReason" => paint_park_reason(
            scope,
            bot,
            args.get(scope, 2),
            args.get(scope, 3),
            args.get(scope, 4),
        ),
        _ => Err(cb::type_error(scope, "unknown HuntingBot operation")),
    }
}

/// The bot's state operations; counters and trip bookkeeping fall through to
/// [`counter_dispatch`].
fn bot_dispatch<'s>(
    scope: &mut Scope<'s>,
    op: &str,
    args: &CallArgs<'s>,
) -> cb::JsResult<'s, Val<'s>> {
    let bot = args.get(scope, 1);
    match op {
        "parkedValidate" => cb::get(scope, &bot, "parked"),
        "parkedExecute" => parked_execute(scope, args.get(scope, 1)),
        "beginHunt" => begin_hunt(scope, bot, args.get(scope, 2)),
        "setStatus" => {
            set_property(scope, &bot, "status", args.get(scope, 2))?;
            Ok(undefined(scope))
        }
        "parkFor" => {
            park_for(scope, bot, args.get(scope, 2))?;
            Ok(undefined(scope))
        }
        "safespotIndex" => cb::get(scope, &bot, "safespotIdx"),
        "setSafespotIndex" => {
            set_property(scope, &bot, "safespotIdx", args.get(scope, 2))?;
            Ok(undefined(scope))
        }
        _ => counter_dispatch(scope, op, args),
    }
}

/// Kill, bank-trip, loot and trip counters and the known-empty reads.
fn counter_dispatch<'s>(
    scope: &mut Scope<'s>,
    op: &str,
    args: &CallArgs<'s>,
) -> cb::JsResult<'s, Val<'s>> {
    let bot = args.get(scope, 1);
    match op {
        "countKill" => {
            increment_property(scope, bot, "killsTotal")?;
            Ok(undefined(scope))
        }
        "countBankTrip" => {
            increment_property(scope, bot, "bankTrips")?;
            Ok(undefined(scope))
        }
        "countLoot" => {
            count_loot(scope, bot, args.get(scope, 2))?;
            Ok(undefined(scope))
        }
        "recordTrip" => {
            record_trip(
                scope,
                bot,
                args.get(scope, 2),
                args.get(scope, 3),
                args.get(scope, 4),
                args.get(scope, 5),
            )?;
            Ok(undefined(scope))
        }
        "bankKnownEmpty" => cb::get(scope, &bot, "bankEmpty"),
        "supplyKnownEmpty" => cb::get(scope, &bot, "supplyEmpty"),
        _ => Err(cb::type_error(scope, "unknown HuntingBot operation")),
    }
}

fn undefined<'js>(scope: &Scope<'js>) -> Val<'js> {
    scope.undefined()
}

fn set_property<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
    name: &str,
    value: Val<'js>,
) -> cb::JsResult<'js, ()> {
    scope.to_object(target)?.set(scope, name, value)
}

fn increment_property<'s>(scope: &Scope<'s>, target: Val<'s>, name: &str) -> cb::JsResult<'s, ()> {
    let current = cb::get(scope, &target, name)?;
    let next = cb::number(scope, &current)? + 1.0;
    let next = cb::num(scope, next);
    set_property(scope, &target, name, next)
}

fn begin_hunt<'s>(
    scope: &Scope<'s>,
    bot: Val<'s>,
    started_at: Val<'s>,
) -> cb::JsResult<'s, Val<'s>> {
    set_property(scope, &bot, "startedAt", started_at)?;
    let xp = cb::get(scope, &bot, "xp")?;
    cb::call_method(scope, &xp, "begin", &[], "begin")?;
    let zero = cb::num(scope, 0.0);
    set_property(scope, &bot, "safespotIdx", zero)?;
    Ok(undefined(scope))
}

fn park_for<'s>(scope: &Scope<'s>, bot: Val<'s>, reason: Val<'s>) -> cb::JsResult<'s, ()> {
    let parked = cb::get(scope, &bot, "parked")?;
    if cb::truthy(&parked) {
        return Ok(());
    }
    let parked_value = scope.bool(true);
    set_property(scope, &bot, "parked", parked_value)?;
    set_property(scope, &bot, "parkReason", reason.clone())?;
    let status = cb::string(scope, "parked");
    cb::call_method(scope, &bot, "setStatus", &[status], "setStatus")?;
    let reason = cb::to_string(scope, &reason)?;
    let message = cb::string(scope, &format!("PARKED: {reason}"));
    cb::call_method(scope, &bot, "log", &[message], "log")?;
    Ok(())
}

fn count_loot<'s>(scope: &Scope<'s>, bot: Val<'s>, name: Val<'s>) -> cb::JsResult<'s, ()> {
    increment_property(scope, bot.clone(), "looted")?;
    if !cb::truthy(&name) {
        return Ok(());
    }
    let counts = cb::get(scope, &bot, "lootCounts")?;
    let old = cb::call_method(scope, &counts, "get", std::slice::from_ref(&name), "get")?;
    let value = if old.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        old
    };
    let one = cb::num(scope, 1.0);
    let next = cb::add(scope, value, one)?;
    cb::call_method(scope, &counts, "set", &[name, next], "set")?;
    Ok(())
}

fn record_trip<'s>(
    scope: &Scope<'s>,
    bot: Val<'s>,
    food: Val<'s>,
    supplies: Val<'s>,
    food_name: Val<'s>,
    route: Val<'s>,
) -> cb::JsResult<'s, ()> {
    let has_food = cb::truthy(&food);
    let has_supplies = cb::truthy(&supplies);
    let bank_empty = scope.bool(!has_food);
    set_property(scope, &bot, "bankEmpty", bank_empty)?;
    let supply_empty = scope.bool(!has_supplies);
    set_property(scope, &bot, "supplyEmpty", supply_empty)?;
    if !has_food {
        let food_name = cb::to_string(scope, &food_name)?;
        let route = cb::to_string(scope, &route)?;
        let reason = format!(
            "no '{food_name}' left in the bank after a full trip. The run stopped at the booth rather than {route} with no way to heal. Deposit food, or point the loadout at food the bank has, and restart."
        );
        let reason = cb::string(scope, &reason);
        cb::call_method(scope, &bot, "parkFor", &[reason], "parkFor")?;
    }
    Ok(())
}

fn parked_execute<'s>(scope: &Scope<'s>, execution: Val<'s>) -> cb::JsResult<'s, Val<'s>> {
    let ticks = cb::num(scope, PARK_TICKS);
    cb::call_method(
        scope,
        &execution,
        "delayTicks",
        &[ticks],
        "Execution.delayTicks",
    )
}

fn paint_levels<'s>(
    scope: &Scope<'s>,
    bot: Val<'s>,
    paint: Val<'s>,
    minutes: Val<'s>,
    paint_levels_fn: Val<'s>,
) -> cb::JsResult<'s, Val<'s>> {
    let xp = cb::get(scope, &bot, "xp")?;
    let gains = cb::call_method(scope, &xp, "gains", &[], "gains")?;
    let reserve = cb::num(scope, CONTROL_ROWS);
    let args = [paint, gains, minutes, reserve];
    cb::call(
        scope,
        &paint_levels_fn,
        scope.undefined(),
        &args,
        "paintLevels",
    )
}

fn outline_target<'s>(
    scope: &Scope<'s>,
    bot: Val<'s>,
    context: Val<'s>,
    reader: Val<'s>,
) -> cb::JsResult<'s, Val<'s>> {
    let target = cb::get(scope, &bot, "targetIdx")?;
    if target.is_null() {
        return Ok(undefined(scope));
    }
    let box_value = cb::call_method(
        scope,
        &reader,
        "npcBox",
        std::slice::from_ref(&target),
        "npcBox",
    )?;
    if !cb::truthy(&box_value) {
        return Ok(undefined(scope));
    }
    cb::call_method(scope, &context, "save", &[], "save")?;
    let stroke_style = cb::string(scope, TARGET_STROKE);
    set_property(scope, &context, "strokeStyle", stroke_style)?;
    let line_width = cb::num(scope, 1.5);
    set_property(scope, &context, "lineWidth", line_width)?;
    let line_join = cb::string(scope, "round");
    set_property(scope, &context, "lineJoin", line_join)?;
    for index in 0..4_u32 {
        draw_edge(
            scope,
            context.clone(),
            box_value.clone(),
            index,
            (index + 1) % 4,
        )?;
        draw_edge(
            scope,
            context.clone(),
            box_value.clone(),
            4 + index,
            4 + ((index + 1) % 4),
        )?;
        draw_edge(scope, context.clone(), box_value.clone(), index, 4 + index)?;
    }
    cb::call_method(scope, &context, "restore", &[], "restore")?;
    Ok(undefined(scope))
}

fn draw_edge<'s>(
    scope: &Scope<'s>,
    context: Val<'s>,
    box_value: Val<'s>,
    a: u32,
    b: u32,
) -> cb::JsResult<'s, ()> {
    cb::call_method(scope, &context, "beginPath", &[], "beginPath")?;
    let origin = cb::get_index(scope, &box_value, a)?;
    let ax = cb::get(scope, &origin, "x")?;
    let ay = cb::get(scope, &origin, "y")?;
    cb::call_method(
        scope,
        &context,
        "moveTo",
        &[ax.clone(), ay.clone()],
        "moveTo",
    )?;
    let destination = cb::get_index(scope, &box_value, b)?;
    let bx = cb::get(scope, &destination, "x")?;
    let by = cb::get(scope, &destination, "y")?;
    cb::call_method(
        scope,
        &context,
        "lineTo",
        &[bx.clone(), by.clone()],
        "lineTo",
    )?;
    cb::call_method(scope, &context, "stroke", &[], "stroke")?;
    Ok(())
}

#[derive(Clone)]
struct LootEntry<'s> {
    name: Val<'s>,
    count: Val<'s>,
}

fn paint_loot<'js>(
    scope: &mut Scope<'js>,
    bot: Val<'js>,
    paint: Val<'js>,
    extra: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let top = top_loot(scope, &bot)?;
    let looted_value = cb::get(scope, &bot, "looted")?;
    let looted = cb::to_string(scope, &looted_value)?;
    let header = text_cell(scope, &format!("Looted: {looted}"))?;
    let extra = extra
        .as_arr()
        .ok_or_else(|| cb::type_error(scope, "paintLoot extra cells are not an array"))?;
    let first_row = loot_first_row(scope, header, extra)?;
    let rows = loot_rows(scope, first_row, &top)?;
    cb::call_method(scope, &paint, "statGrid", &[rows.into_val()], "statGrid")
}

/// The `LOOT_SHOWN` largest `lootCounts` entries, largest first, ties in map order.
fn top_loot<'js>(scope: &mut Scope<'js>, bot: &Val<'js>) -> cb::JsResult<'js, Vec<LootEntry<'js>>> {
    let counts = cb::get(scope, bot, "lootCounts")?;
    let entries = cb::call_method(scope, &counts, "entries", &[], "this.lootCounts.entries")?;
    let array = scope.global().get(scope, "Array")?;
    let from = cb::get(scope, &array, "from")?;
    let pairs = cb::call(scope, &from, array, &[entries], "Array.from")?
        .as_arr()
        .ok_or_else(|| cb::type_error(scope, "Map entries are not an array"))?;
    let pair_count = pairs.len();
    let mut top: Vec<LootEntry<'js>> = Vec::with_capacity(pair_count.min(LOOT_SHOWN));
    let poll = cb::Poll::default();
    for pair in 0..pair_count {
        poll.check(scope)?;
        let tuple = pairs.get(scope, pair)?;
        let tuple = tuple
            .as_arr()
            .ok_or_else(|| cb::type_error(scope, "Map entry is not an array"))?;
        let name = tuple.get(scope, 0)?;
        let count = tuple.get(scope, 1)?;
        let mut insert_at = top.len();
        for (index, prior) in top.iter().enumerate() {
            let difference = cb::sub(scope, count.clone(), prior.count.clone())?;
            if cb::number(scope, &difference)? > 0.0 {
                insert_at = index;
                break;
            }
        }
        if insert_at < LOOT_SHOWN {
            top.insert(insert_at, LootEntry { name, count });
            if top.len() > LOOT_SHOWN {
                top.pop();
            }
        }
    }
    Ok(top)
}

/// The first grid row: the header cell, then the `extra` cells.
fn loot_first_row<'js>(
    scope: &Scope<'js>,
    header: Val<'js>,
    extra: Arr<'js>,
) -> cb::JsResult<'js, Arr<'js>> {
    let first_row = scope.new_array()?;
    first_row.set(scope, 0, header)?;
    for index in 0..extra.len() {
        let cell = extra.get(scope, index)?;
        first_row.set(scope, index + 1, cell)?;
    }
    Ok(first_row)
}

/// The stat grid: the first row, then the loot entries two per row.
fn loot_rows<'js>(
    scope: &Scope<'js>,
    first_row: Arr<'js>,
    top: &[LootEntry<'js>],
) -> cb::JsResult<'js, Arr<'js>> {
    let rows = scope.new_array()?;
    rows.set(scope, 0, first_row.into_val())?;
    for (row, chunk) in top.chunks(2).enumerate() {
        let row_array = scope.new_array()?;
        for (column, entry) in chunk.iter().enumerate() {
            let count = cb::to_string(scope, &entry.count)?;
            let name = cb::to_string(scope, &entry.name)?;
            let cell = text_cell(scope, &format!("{count}x {name}"))?;
            row_array.set(scope, column, cell)?;
        }
        rows.set(scope, row + 1, row_array.into_val())?;
    }
    Ok(rows)
}

fn text_cell<'js>(scope: &Scope<'js>, text: &str) -> cb::JsResult<'js, Val<'js>> {
    let cell = scope.new_object()?;
    cell.set(scope, "text", cb::string(scope, text))?;
    Ok(cell.into_val())
}

fn paint_park_reason<'s>(
    scope: &mut Scope<'s>,
    bot: Val<'s>,
    paint: Val<'s>,
    extra_rows: Val<'s>,
    wrap_text_fn: Val<'s>,
) -> cb::JsResult<'s, Val<'s>> {
    let parked = cb::get(scope, &bot, "parked")?;
    if !cb::truthy(&parked) {
        return Ok(undefined(scope));
    }

    let rows_left = cb::call_method(scope, &paint, "rowsLeft", &[], "rowsLeft")?;
    let room = (cb::number(scope, &rows_left)? - CONTROL_ROWS - cb::number(scope, &extra_rows)?)
        .clamp(0.0, PARK_ROWS);

    let reason = cb::get(scope, &bot, "parkReason")?;
    let columns = cb::call_method(scope, &paint, "cols", &[], "cols")?;
    let max_lines = cb::num(scope, PARK_ROWS);
    let args = [reason, columns, max_lines];
    let lines = cb::call(scope, &wrap_text_fn, scope.undefined(), &args, "wrapText")?;
    let Some(lines) = lines.as_arr() else {
        return Err(cb::type_error(
            scope,
            "wrapText(...).slice is not a function",
        ));
    };
    paint_park_lines(scope, &paint, lines, room)?;
    Ok(undefined(scope))
}

/// Paint the wrapped park-reason lines that fit in `room` rows; the last one
/// gets an ellipsis when the text was clipped.
fn paint_park_lines<'s>(
    scope: &mut Scope<'s>,
    paint: &Val<'s>,
    lines: Arr<'s>,
    room: f64,
) -> cb::JsResult<'s, ()> {
    let limit = if room.is_nan() || room <= 0.0 {
        0
    } else {
        (room.trunc() as usize).min(lines.len())
    };
    let clipped = lines.len() as f64 > room;
    for index in 0..limit {
        let line = lines.get(scope, index)?;
        let line = if (index as f64) == room - 1.0 && clipped {
            let ellipsis = cb::string(scope, "…");
            cb::add(scope, line, ellipsis)?
        } else {
            line
        };
        let color = cb::string(scope, PARK_FG);
        cb::call_method(scope, paint, "text", &[line, color], "text")?;
    }
    Ok(())
}
