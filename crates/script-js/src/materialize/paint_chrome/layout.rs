//! Dock layout ops: `begin` opens a frame, and the title, body rows, gaps,
//! button rows, `rowsLeft` and `cols` spend or report the dock's rows.

use super::js::{
    consume_paint_click, js_opt_i32, js_string, measure_char_width, panel_rect, set_property,
};
use super::state::{chrome_set, STATE};
use super::{BUTTON_H, BUTTON_TRAIL, DEFAULT_GAP, TITLE_H};

pub(super) fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    match op {
        "begin" => begin_op(scope, args),
        "title" => title_op(scope, args),
        "rows" => rows_op(scope, args),
        "gap" => gap_op(scope, args),
        "buttons" | "select" => buttons_op(scope),
        "rowsLeft" => rows_left_op(scope),
        "cols" => cols_op(scope, args),
        other => Err(format!("unknown paint chrome layout op {other}")),
    }
}

fn begin_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let panel = panel_rect(scope, args.get(1))?;
    let ctx = args.get(2);
    if !ctx.is_null_or_undefined() {
        set_text_style(scope, ctx)?;
    }
    let char_w = measure_char_width(scope, ctx);
    STATE.with(|s| s.borrow_mut().begin(scope, panel, char_w))?;
    Ok(v8::undefined(scope).into())
}

/// Sets the monospace font and middle baseline on the caller's canvas context.
fn set_text_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    let context = ctx
        .to_object(scope)
        .ok_or_else(|| "paint context is not an object".to_string())?;
    let font = js_string(scope, "12px monospace")?;
    set_property(scope, context, "font", font)?;
    let baseline = js_string(scope, "middle")?;
    set_property(scope, context, "textBaseline", baseline)
}

fn title_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let toggle = consume_paint_click(scope, args.get(1), "paint:toggle")?;
    let collapsed = STATE.with(|s| {
        let mut state = s.borrow_mut();
        state.consume(TITLE_H);
        if toggle {
            state.collapsed = !state.collapsed;
            Some(state.collapsed)
        } else {
            None
        }
    });
    if let Some(collapsed) = collapsed {
        chrome_set(scope, "paint:collapsed", if collapsed { "1" } else { "0" })?;
    }
    Ok(v8::undefined(scope).into())
}

// Batched body rows: one crossing spends the pending line count.
fn rows_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let count = js_opt_i32(scope, args.get(1), 0);
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        if !state.collapsed {
            state.consume_lines(i64::from(count));
        }
    });
    Ok(v8::undefined(scope).into())
}

fn gap_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let px = js_opt_i32(scope, args.get(1), DEFAULT_GAP);
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        if !state.collapsed {
            state.consume(px);
        }
    });
    Ok(v8::undefined(scope).into())
}

fn buttons_op<'s>(scope: &mut v8::PinScope<'s, '_>) -> Result<v8::Local<'s, v8::Value>, String> {
    STATE.with(|s| s.borrow_mut().consume(BUTTON_H + BUTTON_TRAIL));
    Ok(v8::undefined(scope).into())
}

fn rows_left_op<'s>(scope: &mut v8::PinScope<'s, '_>) -> Result<v8::Local<'s, v8::Value>, String> {
    let left = STATE.with(|s| s.borrow().rows_left());
    Ok(v8::Number::new(scope, f64::from(left)).into())
}

fn cols_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let pending = js_opt_i32(scope, args.get(1), 0);
    let cols = STATE.with(|s| {
        let mut state = s.borrow_mut();
        if !state.collapsed {
            state.consume_lines(i64::from(pending));
        }
        state.cols()
    });
    Ok(v8::Number::new(scope, f64::from(cols)).into())
}
