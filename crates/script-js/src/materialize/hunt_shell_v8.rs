//! Native half of the upstream HuntingBot and Parked compatibility shim.
//!
//! The bot object remains the authored instance state: subclasses and the
//! scheduler read and write its public fields directly. This helper owns the
//! frozen base-class methods and delegates XP and frame operations to the
//! existing adapters passed by the shim.

use super::callback_v8 as cb;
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

fn hunt_shell_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, args);
    cb::finish(scope, rv, result);
}

fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    match op.as_str() {
        "outlineTarget" | "paintLevels" | "paintLoot" | "paintParkReason" => {
            paint_dispatch(scope, &op, &args)
        }
        _ => bot_dispatch(scope, &op, &args),
    }
}

/// The painting operations: each draws onto the paint context the shim passes.
fn paint_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let bot = args.get(1);
    match op {
        "outlineTarget" => outline_target(scope, bot, args.get(2), args.get(3)),
        "paintLevels" => paint_levels(scope, bot, args.get(2), args.get(3), args.get(4)),
        "paintLoot" => paint_loot(scope, bot, args.get(2), args.get(3)),
        "paintParkReason" => paint_park_reason(scope, bot, args.get(2), args.get(3), args.get(4)),
        _ => Err(cb::type_error(scope, "unknown HuntingBot operation")),
    }
}

/// The bot's state operations; counters and trip bookkeeping fall through to
/// [`counter_dispatch`].
fn bot_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let bot = args.get(1);
    match op {
        "parkedValidate" => cb::get(scope, bot, "parked"),
        "parkedExecute" => parked_execute(scope, args.get(1)),
        "beginHunt" => begin_hunt(scope, bot, args.get(2)),
        "setStatus" => {
            set_property(scope, bot, "status", args.get(2))?;
            Ok(undefined(scope))
        }
        "parkFor" => {
            park_for(scope, bot, args.get(2))?;
            Ok(undefined(scope))
        }
        "safespotIndex" => cb::get(scope, bot, "safespotIdx"),
        "setSafespotIndex" => {
            set_property(scope, bot, "safespotIdx", args.get(2))?;
            Ok(undefined(scope))
        }
        _ => counter_dispatch(scope, op, args),
    }
}

/// Kill, bank-trip, loot and trip counters and the known-empty reads.
fn counter_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let bot = args.get(1);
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
            count_loot(scope, bot, args.get(2))?;
            Ok(undefined(scope))
        }
        "recordTrip" => {
            record_trip(
                scope,
                bot,
                args.get(2),
                args.get(3),
                args.get(4),
                args.get(5),
            )?;
            Ok(undefined(scope))
        }
        "bankKnownEmpty" => cb::get(scope, bot, "bankEmpty"),
        "supplyKnownEmpty" => cb::get(scope, bot, "supplyEmpty"),
        _ => Err(cb::type_error(scope, "unknown HuntingBot operation")),
    }
}

fn undefined<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    v8::undefined(scope).into()
}

fn set_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    name: &str,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, ()> {
    let Some(key) = v8::String::new(scope, name) else {
        return Err(cb::type_error(scope, "HuntingBot property name"));
    };
    cb::catching(scope, |s| target.to_object(s)?.set(s, key.into(), value)).map(|_| ())
}

fn set_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Array>,
    index: u32,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, ()> {
    cb::catching(scope, |s| target.set_index(s, index, value)).map(|_| ())
}

fn increment_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    name: &str,
) -> cb::JsResult<'s, ()> {
    let current = cb::get(scope, target, name)?;
    let next = cb::number(scope, current)? + 1.0;
    let next = cb::num(scope, next);
    set_property(scope, target, name, next)
}

fn begin_hunt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
    started_at: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    set_property(scope, bot, "startedAt", started_at)?;
    let xp = cb::get(scope, bot, "xp")?;
    cb::call_method(scope, xp, "begin", &[], "begin")?;
    let zero = cb::num(scope, 0.0);
    set_property(scope, bot, "safespotIdx", zero)?;
    Ok(undefined(scope))
}

fn park_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
    reason: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, ()> {
    let parked = cb::get(scope, bot, "parked")?;
    if cb::truthy(scope, parked) {
        return Ok(());
    }
    let parked_value = v8::Boolean::new(scope, true).into();
    set_property(scope, bot, "parked", parked_value)?;
    set_property(scope, bot, "parkReason", reason)?;
    let status = cb::string(scope, "parked");
    cb::call_method(scope, bot, "setStatus", &[status], "setStatus")?;
    let reason = cb::to_string(scope, reason)?;
    let message = cb::string(scope, &format!("PARKED: {reason}"));
    cb::call_method(scope, bot, "log", &[message], "log")?;
    Ok(())
}

fn count_loot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
    name: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, ()> {
    increment_property(scope, bot, "looted")?;
    if !cb::truthy(scope, name) {
        return Ok(());
    }
    let counts = cb::get(scope, bot, "lootCounts")?;
    let old = cb::call_method(scope, counts, "get", &[name], "get")?;
    let value = if old.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        old
    };
    let one = cb::num(scope, 1.0);
    let next = cb::add(scope, value, one)?;
    cb::call_method(scope, counts, "set", &[name, next], "set")?;
    Ok(())
}

fn record_trip<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
    food: v8::Local<'s, v8::Value>,
    supplies: v8::Local<'s, v8::Value>,
    food_name: v8::Local<'s, v8::Value>,
    route: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, ()> {
    let has_food = cb::truthy(scope, food);
    let has_supplies = cb::truthy(scope, supplies);
    let bank_empty = v8::Boolean::new(scope, !has_food).into();
    set_property(scope, bot, "bankEmpty", bank_empty)?;
    let supply_empty = v8::Boolean::new(scope, !has_supplies).into();
    set_property(scope, bot, "supplyEmpty", supply_empty)?;
    if !has_food {
        let food_name = cb::to_string(scope, food_name)?;
        let route = cb::to_string(scope, route)?;
        let reason = format!(
            "no '{food_name}' left in the bank after a full trip. The run stopped at the booth rather than {route} with no way to heal. Deposit food, or point the loadout at food the bank has, and restart."
        );
        let reason = cb::string(scope, &reason);
        cb::call_method(scope, bot, "parkFor", &[reason], "parkFor")?;
    }
    Ok(())
}

fn parked_execute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    execution: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let ticks = cb::num(scope, PARK_TICKS);
    cb::call_method(
        scope,
        execution,
        "delayTicks",
        &[ticks],
        "Execution.delayTicks",
    )
}

fn paint_levels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
    paint: v8::Local<'s, v8::Value>,
    minutes: v8::Local<'s, v8::Value>,
    paint_levels_fn: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let xp = cb::get(scope, bot, "xp")?;
    let gains = cb::call_method(scope, xp, "gains", &[], "gains")?;
    let reserve = cb::num(scope, CONTROL_ROWS);
    let args = [paint, gains, minutes, reserve];
    let receiver = v8::undefined(scope).into();
    cb::call(scope, paint_levels_fn, receiver, &args, "paintLevels")
}

fn outline_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
    context: v8::Local<'s, v8::Value>,
    reader: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let target = cb::get(scope, bot, "targetIdx")?;
    if target.is_null() {
        return Ok(undefined(scope));
    }
    let box_value = cb::call_method(scope, reader, "npcBox", &[target], "npcBox")?;
    if !cb::truthy(scope, box_value) {
        return Ok(undefined(scope));
    }
    cb::call_method(scope, context, "save", &[], "save")?;
    let stroke_style = cb::string(scope, TARGET_STROKE);
    set_property(scope, context, "strokeStyle", stroke_style)?;
    let line_width = cb::num(scope, 1.5);
    set_property(scope, context, "lineWidth", line_width)?;
    let line_join = cb::string(scope, "round");
    set_property(scope, context, "lineJoin", line_join)?;
    for index in 0..4_u32 {
        draw_edge(scope, context, box_value, index, (index + 1) % 4)?;
        draw_edge(scope, context, box_value, 4 + index, 4 + ((index + 1) % 4))?;
        draw_edge(scope, context, box_value, index, 4 + index)?;
    }
    cb::call_method(scope, context, "restore", &[], "restore")?;
    Ok(undefined(scope))
}

fn draw_edge<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Value>,
    box_value: v8::Local<'s, v8::Value>,
    a: u32,
    b: u32,
) -> cb::JsResult<'s, ()> {
    cb::call_method(scope, context, "beginPath", &[], "beginPath")?;
    let origin = cb::get_index(scope, box_value, a)?;
    let ax = cb::get(scope, origin, "x")?;
    let ay = cb::get(scope, origin, "y")?;
    cb::call_method(scope, context, "moveTo", &[ax, ay], "moveTo")?;
    let destination = cb::get_index(scope, box_value, b)?;
    let bx = cb::get(scope, destination, "x")?;
    let by = cb::get(scope, destination, "y")?;
    cb::call_method(scope, context, "lineTo", &[bx, by], "lineTo")?;
    cb::call_method(scope, context, "stroke", &[], "stroke")?;
    Ok(())
}

#[derive(Clone, Copy)]
struct LootEntry<'s> {
    name: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
}

fn paint_loot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
    paint: v8::Local<'s, v8::Value>,
    extra: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let top = top_loot(scope, bot)?;
    let looted_value = cb::get(scope, bot, "looted")?;
    let looted = cb::to_string(scope, looted_value)?;
    let header = text_cell(scope, &format!("Looted: {looted}"))?;
    let extra = v8::Local::<v8::Array>::try_from(extra)
        .map_err(|_| cb::type_error(scope, "paintLoot extra cells are not an array"))?;
    let first_row = loot_first_row(scope, header, extra)?;
    let rows = loot_rows(scope, first_row, &top)?;
    cb::call_method(scope, paint, "statGrid", &[rows.into()], "statGrid")
}

/// The `LOOT_SHOWN` largest `lootCounts` entries, largest first, ties in map order.
fn top_loot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, Vec<LootEntry<'s>>> {
    let counts = cb::get(scope, bot, "lootCounts")?;
    let Ok(counts) = v8::Local::<v8::Map>::try_from(counts) else {
        return Err(cb::type_error(
            scope,
            "this.lootCounts.entries is not a function",
        ));
    };
    let pairs = counts.as_array(scope);
    let pair_count = pairs.length() / 2;
    let mut top: Vec<LootEntry<'s>> = Vec::with_capacity((pair_count as usize).min(LOOT_SHOWN));
    let poll = cb::Poll::default();
    for pair in 0..pair_count {
        poll.check(scope)?;
        let name = cb::get_index(scope, pairs.into(), pair.saturating_mul(2))?;
        let count = cb::get_index(
            scope,
            pairs.into(),
            pair.saturating_mul(2).saturating_add(1),
        )?;
        let mut insert_at = top.len();
        for (index, prior) in top.iter().enumerate() {
            let difference = cb::sub(scope, count, prior.count)?;
            if cb::number(scope, difference)? > 0.0 {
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
fn loot_first_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    header: v8::Local<'s, v8::Value>,
    extra: v8::Local<'s, v8::Array>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Array>> {
    let first_length = extra.length().saturating_add(1);
    let first_row = v8::Array::new(scope, array_length(first_length));
    set_index(scope, first_row, 0, header)?;
    for index in 0..extra.length() {
        let cell = cb::get_index(scope, extra.into(), index)?;
        set_index(scope, first_row, index + 1, cell)?;
    }
    Ok(first_row)
}

/// The stat grid: the first row, then the loot entries two per row.
fn loot_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    first_row: v8::Local<'s, v8::Array>,
    top: &[LootEntry<'s>],
) -> cb::JsResult<'s, v8::Local<'s, v8::Array>> {
    let row_count = 1 + top.len().div_ceil(2);
    let rows = v8::Array::new(scope, array_length(row_count as u32));
    set_index(scope, rows, 0, first_row.into())?;
    for (row, chunk) in top.chunks(2).enumerate() {
        let row_array = v8::Array::new(scope, chunk.len() as i32);
        for (column, entry) in chunk.iter().enumerate() {
            let count = cb::to_string(scope, entry.count)?;
            let name = cb::to_string(scope, entry.name)?;
            let cell = text_cell(scope, &format!("{count}x {name}"))?;
            set_index(scope, row_array, column as u32, cell)?;
        }
        set_index(scope, rows, row as u32 + 1, row_array.into())?;
    }
    Ok(rows)
}

fn array_length(length: u32) -> i32 {
    i32::try_from(length).unwrap_or(i32::MAX)
}

fn text_cell<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: &str,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let cell = v8::Object::new(scope);
    let text = cb::string(scope, text);
    set_property(scope, cell.into(), "text", text)?;
    Ok(cell.into())
}

fn paint_park_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
    paint: v8::Local<'s, v8::Value>,
    extra_rows: v8::Local<'s, v8::Value>,
    wrap_text_fn: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let parked = cb::get(scope, bot, "parked")?;
    if !cb::truthy(scope, parked) {
        return Ok(undefined(scope));
    }

    let rows_left = cb::call_method(scope, paint, "rowsLeft", &[], "rowsLeft")?;
    let room = (cb::number(scope, rows_left)? - CONTROL_ROWS - cb::number(scope, extra_rows)?)
        .clamp(0.0, PARK_ROWS);

    let reason = cb::get(scope, bot, "parkReason")?;
    let columns = cb::call_method(scope, paint, "cols", &[], "cols")?;
    let receiver = v8::undefined(scope).into();
    let max_lines = cb::num(scope, PARK_ROWS);
    let args = [reason, columns, max_lines];
    let lines = cb::call(scope, wrap_text_fn, receiver, &args, "wrapText")?;
    let Ok(lines) = v8::Local::<v8::Array>::try_from(lines) else {
        return Err(cb::type_error(
            scope,
            "wrapText(...).slice is not a function",
        ));
    };
    paint_park_lines(scope, paint, lines, room)?;
    Ok(undefined(scope))
}

/// Paint the wrapped park-reason lines that fit in `room` rows; the last one
/// gets an ellipsis when the text was clipped.
fn paint_park_lines<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    paint: v8::Local<'s, v8::Value>,
    lines: v8::Local<'s, v8::Array>,
    room: f64,
) -> cb::JsResult<'s, ()> {
    let limit = if room.is_nan() || room <= 0.0 {
        0
    } else {
        (room.trunc() as u32).min(lines.length())
    };
    let clipped = f64::from(lines.length()) > room;
    for index in 0..limit {
        let line = cb::get_index(scope, lines.into(), index)?;
        let line = if f64::from(index) == room - 1.0 && clipped {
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
