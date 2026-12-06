//! Scrolling lists, fill lists, grids and the statGrid table. Each keeps its
//! scroll offset in the singleton store and reports a `from to of total`
//! counter when it cannot show every row.

use super::js::{
    as_array, js_cell_rows, js_number, js_opt_i32, js_property, js_string_arg,
    js_string_array_value, js_truthy, push_line, push_units, record_lines,
};
use super::state::{chrome_get, chrome_set, ChromeState, STATE};
use super::text::{append_paint_line, clipped_units};
use super::{DEFAULT_STAT_COLUMNS, LINE, PAD};

pub(super) fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    match op {
        "list" => list_op(scope, args),
        "fill" => fill_op(scope, args),
        "grid" => grid_op(scope, args),
        "statGrid" => stat_grid_op(scope, args),
        other => Err(format!("unknown paint chrome list op {other}")),
    }
}

fn js_number_string(n: f64) -> String {
    if n == 0.0 {
        "0".to_owned()
    } else if n.is_nan() {
        "NaN".to_owned()
    } else if n == f64::INFINITY {
        "Infinity".to_owned()
    } else if n == f64::NEG_INFINITY {
        "-Infinity".to_owned()
    } else {
        n.to_string()
    }
}

fn parse_number(text: Option<&str>, fallback: f64) -> f64 {
    text.map(str::trim)
        .filter(|text| !text.is_empty())
        .map_or(fallback, |text| text.parse().unwrap_or(f64::NAN))
}

fn list_scroll(
    scope: &mut v8::PinScope,
    key: &str,
    len: usize,
    rows: f64,
    focus: f64,
) -> Result<f64, String> {
    let manual_key = format!("{key}:manual");
    let focus_key = format!("{key}:focus");
    let stored_offset = parse_number(chrome_get(scope, key)?.as_deref(), 0.0);
    let manual = chrome_get(scope, &manual_key)?.is_some_and(|value| value == "1");
    let old_focus = parse_number(chrome_get(scope, &focus_key)?.as_deref(), -1.0);
    let manual = if focus != old_focus { false } else { manual };
    let max = (len as f64 - rows).max(0.0);
    let clamp = |number: f64| number.max(0.0).min(max);
    let mut offset = clamp(if stored_offset.is_finite() {
        stored_offset.trunc()
    } else {
        0.0
    });
    if !manual && rows > 0.0 && focus >= 0.0 && focus < len as f64 {
        if focus < offset {
            offset = clamp(focus);
        } else if focus >= offset + rows {
            offset = clamp(focus - rows + 1.0);
        }
    }
    chrome_set(scope, key, &js_number_string(offset))?;
    chrome_set(scope, &manual_key, if manual { "1" } else { "0" })?;
    chrome_set(scope, &focus_key, &js_number_string(focus))?;
    Ok(offset)
}

fn fill_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ChromeState,
    total: f64,
    options: v8::Local<'s, v8::Value>,
) -> Result<f64, String> {
    let reserve = js_property(scope, options, "reserve")?;
    let reserve = if reserve.is_null_or_undefined() {
        0.0
    } else {
        js_number(scope, reserve)
    };
    let footer = js_property(scope, options, "footer")?;
    let bottom = state.panel.y + state.panel.h - reserve;
    let cursor_y = state.panel.y + f64::from(state.consumed);
    let available = ((bottom - cursor_y) / f64::from(LINE)).floor();
    Ok((if total > available || js_truthy(scope, footer) {
        available - 1.0
    } else {
        available
    })
    .max(1.0))
}

fn slice_index(index: f64, len: usize) -> usize {
    if index.is_nan() {
        return 0;
    }
    if !index.is_finite() {
        return if index.is_sign_positive() { len } else { 0 };
    }
    let index = index.trunc();
    if index < 0.0 {
        (len as f64 + index).max(0.0).min(len as f64) as usize
    } else {
        index.min(len as f64) as usize
    }
}

/// The `from to of total` window a list or grid footer reports.
struct Counter {
    from: f64,
    to: f64,
    total: f64,
}

fn append_counter(
    scope: &mut v8::PinScope,
    rec_lines: v8::Local<v8::Array>,
    state: &mut ChromeState,
    counter: Counter,
    footer: v8::Local<v8::Value>,
) -> Result<(), String> {
    let counter_text = if counter.from > 0.0 {
        format!(
            "{} to {} of {}",
            js_number_string(counter.from),
            js_number_string(counter.to),
            js_number_string(counter.total)
        )
    } else {
        String::new()
    };
    let footer = if js_truthy(scope, footer) {
        js_string_arg(scope, footer)
    } else {
        String::new()
    };
    let line = match (counter_text.is_empty(), footer.is_empty()) {
        (true, true) => return Ok(()),
        (true, false) => footer,
        (false, true) => counter_text,
        (false, false) => format!("{counter_text} · {footer}"),
    };
    push_line(scope, rec_lines, &line)?;
    state.consume(LINE);
    Ok(())
}

/// Appends the counter line to the record, spending its dock row.
fn finish_counter(
    scope: &mut v8::PinScope,
    rec_lines: v8::Local<v8::Array>,
    counter: Counter,
    footer: v8::Local<v8::Value>,
) -> Result<(), String> {
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        append_counter(scope, rec_lines, &mut state, counter, footer)
    })
}

pub(super) fn pending_rows(scope: &mut v8::PinScope, pending: v8::Local<v8::Value>) {
    let count = js_opt_i32(scope, pending, 0);
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        if !state.collapsed {
            state.consume_lines(i64::from(count));
        }
    });
}

fn is_collapsed() -> bool {
    STATE.with(|s| s.borrow().collapsed)
}

/// The focus index a list reads from its options, or -1 when none is given.
fn read_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Value>,
) -> Result<f64, String> {
    let focus = js_property(scope, options, "focus")?;
    Ok(if focus.is_null_or_undefined() {
        -1.0
    } else {
        js_number(scope, focus)
    })
}

/// A list widget's view: the record it writes into, its id and lines, the
/// rows it shows, and its focus and footer.
struct ListView<'s> {
    record: v8::Local<'s, v8::Value>,
    id: String,
    lines: v8::Local<'s, v8::Array>,
    rows: f64,
    focus: f64,
    footer: v8::Local<'s, v8::Value>,
}

/// `list(record, id, values, rows, options, pending)`.
fn list_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    pending_rows(scope, args.get(6));
    if is_collapsed() {
        return Ok(v8::Number::new(scope, 0.0).into());
    }
    let id = js_string_arg(scope, args.get(2));
    let rows = js_number(scope, args.get(4));
    let lines = as_array(scope, args.get(3), "lines")?;
    let options = args.get(5);
    let focus = read_focus(scope, options)?;
    let footer = js_property(scope, options, "footer")?;
    list_impl(
        scope,
        ListView {
            record: args.get(1),
            id,
            lines,
            rows,
            focus,
            footer,
        },
    )
}

/// `fill(record, id, values, options, pending)`: the row count comes from the
/// space left in the dock.
fn fill_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    pending_rows(scope, args.get(5));
    let id = js_string_arg(scope, args.get(2));
    if is_collapsed() {
        return Ok(v8::Number::new(scope, 0.0).into());
    }
    let options = args.get(4);
    let lines = as_array(scope, args.get(3), "lines")?;
    let len = lines.length() as usize;
    let rows = STATE.with(|s| {
        let state = s.borrow();
        fill_rows(scope, &state, len as f64, options)
    })?;
    let focus = read_focus(scope, options)?;
    let footer = js_property(scope, options, "footer")?;
    list_impl(
        scope,
        ListView {
            record: args.get(1),
            id,
            lines,
            rows,
            focus,
            footer,
        },
    )
}

/// The scroll offset and column count for a list, or None when the dock is
/// collapsed.
fn list_window(
    scope: &mut v8::PinScope,
    id: &str,
    len: usize,
    rows: f64,
    focus: f64,
) -> Result<Option<(f64, i32)>, String> {
    STATE.with(|s| -> Result<Option<(f64, i32)>, String> {
        let state = s.borrow();
        if state.collapsed {
            return Ok(None);
        }
        let key = format!("list:{id}");
        let offset = list_scroll(scope, &key, len, rows, focus)?;
        Ok(Some((offset, state.cols())))
    })
}

fn list_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    view: ListView<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let ListView {
        record,
        id,
        lines,
        rows,
        focus,
        footer,
    } = view;
    let len = lines.length() as usize;
    let Some((offset, cols)) = list_window(scope, &id, len, rows, focus)? else {
        return Ok(v8::Number::new(scope, 0.0).into());
    };
    let record_lines = record_lines(scope, record)?;
    list_body(scope, lines, record_lines, offset, rows, cols)?;
    let counter = list_counter(len, offset, rows);
    finish_counter(scope, record_lines, counter, footer)?;
    Ok(v8::Number::new(scope, offset).into())
}

/// Appends the visible rows of a list, or the empty marker when it has none.
fn list_body(
    scope: &mut v8::PinScope,
    lines: v8::Local<v8::Array>,
    record_lines: v8::Local<v8::Array>,
    offset: f64,
    rows: f64,
    cols: i32,
) -> Result<(), String> {
    let len = lines.length() as usize;
    if len == 0 {
        push_line(scope, record_lines, "nothing yet")?;
        STATE.with(|s| s.borrow_mut().consume(LINE));
        return Ok(());
    }
    let max_offset = (len as f64 - rows).max(0.0);
    let room = cols - if max_offset > 0.0 { 1 } else { 0 };
    let start = slice_index(offset, len);
    let end = slice_index(offset + rows, len);
    list_rows(scope, lines, record_lines, start, end, room)?;
    STATE.with(|s| {
        s.borrow_mut()
            .consume_lines(end.saturating_sub(start) as i64)
    });
    Ok(())
}

/// The `from to of total` window a list footer reports.
fn list_counter(len: usize, offset: f64, rows: f64) -> Counter {
    let scrolls = (len as f64 - rows).max(0.0) > 0.0;
    Counter {
        from: if scrolls { offset + 1.0 } else { 0.0 },
        to: if scrolls {
            (len as f64).min(offset + rows)
        } else {
            0.0
        },
        total: len as f64,
    }
}

/// Appends the visible `start..end` lines of a list, each clipped to `room`.
fn list_rows(
    scope: &mut v8::PinScope,
    lines: v8::Local<v8::Array>,
    record_lines: v8::Local<v8::Array>,
    start: usize,
    end: usize,
    room: i32,
) -> Result<(), String> {
    let mut visible = Vec::with_capacity(end.saturating_sub(start));
    for index in start..end {
        visible.push(
            lines
                .get_index(scope, index as u32)
                .ok_or_else(|| "paint line read failed".to_string())?,
        );
    }
    let mut units = Vec::new();
    for line in visible {
        units.clear();
        append_paint_line(scope, line, f64::from(room), &mut units)?;
        push_units(scope, record_lines, &units)?;
    }
    Ok(())
}

/// The column count a grid asks for: a whole number of at least one.
fn grid_columns(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> f64 {
    let requested_columns = js_number(scope, value).trunc();
    if requested_columns.is_finite() {
        requested_columns.max(1.0)
    } else {
        1.0
    }
}

/// The focused grid row, or -1 when no cell is focused.
fn grid_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Value>,
    columns: f64,
) -> Result<f64, String> {
    let focus_value = js_property(scope, options, "focus")?;
    Ok(
        if focus_value.is_undefined() || js_number(scope, focus_value) < 0.0 {
            -1.0
        } else {
            (js_number(scope, focus_value) / columns).floor()
        },
    )
}

/// A grid's values and the scroll window it shows.
struct GridFrame<'s> {
    lines: v8::Local<'s, v8::Array>,
    len: usize,
    columns: f64,
    total: f64,
    rows: f64,
    offset: f64,
    footer: v8::Local<'s, v8::Value>,
}

/// Reads a grid's values, column count, visible rows and scroll offset.
fn grid_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: &str,
    values: v8::Local<'s, v8::Value>,
    columns: v8::Local<'s, v8::Value>,
    options: v8::Local<'s, v8::Value>,
) -> Result<GridFrame<'s>, String> {
    let lines = as_array(scope, values, "lines")?;
    let len = lines.length() as usize;
    let columns = grid_columns(scope, columns);
    let total = (len as f64 / columns).ceil();
    let rows = STATE.with(|s| fill_rows(scope, &s.borrow(), total, options))?;
    let focus = grid_focus(scope, options, columns)?;
    let footer = js_property(scope, options, "footer")?;
    let key = format!("list:{id}");
    let offset = list_scroll(scope, &key, total.max(0.0) as usize, rows, focus)?;
    Ok(GridFrame {
        lines,
        len,
        columns,
        total,
        rows,
        offset,
        footer,
    })
}

/// `grid(record, id, values, columns, options, pending)`: lays the values out
/// in columns, scrolled by rows.
fn grid_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    pending_rows(scope, args.get(6));
    let id = js_string_arg(scope, args.get(2));
    if is_collapsed() {
        return Ok(v8::Number::new(scope, 0.0).into());
    }
    let frame = grid_frame(scope, &id, args.get(3), args.get(4), args.get(5))?;
    let record_lines = record_lines(scope, args.get(1))?;
    if frame.len == 0 {
        push_line(scope, record_lines, "nothing yet")?;
        STATE.with(|s| s.borrow_mut().consume(LINE));
    } else {
        grid_rows(scope, record_lines, &frame)?;
    }
    let counter = grid_counter(&frame);
    finish_counter(scope, record_lines, counter, frame.footer)?;
    Ok(v8::Number::new(scope, frame.offset).into())
}

/// The `from to of total` window a grid footer reports.
fn grid_counter(frame: &GridFrame) -> Counter {
    let max_offset = (frame.total - frame.rows).max(0.0);
    let from = if max_offset > 0.0 {
        frame.offset * frame.columns + 1.0
    } else {
        0.0
    };
    let to = if max_offset > 0.0 {
        (frame.len as f64).min((frame.offset + frame.rows) * frame.columns)
    } else {
        0.0
    };
    Counter {
        from,
        to,
        total: frame.len as f64,
    }
}

/// Lays out the visible grid rows, one dock line per row.
fn grid_rows(
    scope: &mut v8::PinScope,
    record_lines: v8::Local<v8::Array>,
    frame: &GridFrame,
) -> Result<(), String> {
    let (char_w, cell_width) = STATE.with(|s| {
        let state = s.borrow();
        (
            state.char_w,
            ((state.panel.w - PAD - state.body_x).max(0.0) / frame.columns).max(0.0),
        )
    });
    let column_count = frame.columns.min(usize::MAX as f64) as usize;
    let mut row_items = Vec::new();
    let mut text = Vec::new();
    let mut row = frame.offset;
    let last_row = frame.total.min(frame.offset + frame.rows);
    while row < last_row {
        let start = slice_index(row * frame.columns, frame.len);
        let end = slice_index(row * frame.columns + frame.columns, frame.len);
        row_items.clear();
        for index in start..end {
            row_items.push(
                frame
                    .lines
                    .get_index(scope, index as u32)
                    .ok_or_else(|| "paint line read failed".to_string())?,
            );
        }
        let cells = GridCells {
            column_count,
            char_w,
            cell_width,
        };
        grid_row_text(scope, &row_items, &cells, &mut text)?;
        push_units(scope, record_lines, &text)?;
        STATE.with(|s| s.borrow_mut().consume(LINE));
        row += 1.0;
    }
    Ok(())
}

/// The cell geometry one grid row is laid out with.
struct GridCells {
    column_count: usize,
    char_w: f64,
    cell_width: f64,
}

/// Builds one grid row's text: each cell clipped to its slot, separated by
/// ` | `. Missing cells are padded with blanks.
fn grid_row_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row_items: &[v8::Local<'s, v8::Value>],
    cells: &GridCells,
    text: &mut Vec<u16>,
) -> Result<(), String> {
    text.clear();
    for column in 0..cells.column_count {
        if column > 0 {
            text.extend(" | ".encode_utf16());
        }
        let slot_width = if cells.char_w <= 0.0 {
            f64::INFINITY
        } else {
            (cells.cell_width / cells.char_w).floor()
                - if column + 1 < cells.column_count {
                    1.0
                } else {
                    0.0
                }
        };
        if let Some(line) = row_items.get(column) {
            append_paint_line(scope, *line, slot_width.max(0.0), text)?;
        } else {
            let clipped = clipped_units(&[], slot_width.max(0.0));
            text.extend_from_slice(clipped.as_ref());
        }
    }
    Ok(())
}

/// `statGrid(rows, columns)`: a table of cell text, clipped to the column count.
fn stat_grid_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let columns = js_opt_i32(scope, args.get(2), DEFAULT_STAT_COLUMNS).max(0) as usize;
    let rows = js_cell_rows(scope, args.get(1))?;
    let mut lines = Vec::with_capacity(rows.len());
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        for row in &rows {
            let taken: Vec<&str> = row.iter().take(columns).map(String::as_str).collect();
            lines.push(taken.join(" | "));
            st.consume(LINE);
        }
    });
    js_string_array_value(scope, &lines)
}
