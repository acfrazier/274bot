//! Dock layout ops: `begin` opens a frame, and the title, body rows, gaps,
//! button rows, `rowsLeft` and `cols` spend or report the dock's rows.

use super::js::{
    consume_paint_click, js_opt_i32, js_string, measure_char_width, panel_rect, set_property,
};
use super::state::{chrome_set, STATE};
use super::{BUTTON_H, BUTTON_TRAIL, DEFAULT_GAP, TITLE_H};
use crate::js_engine::{CallArgs, Scope, Val};

pub(super) fn run<'js>(
    scope: &Scope<'js>,
    op: &str,
    args: &CallArgs<'js>,
) -> Result<Val<'js>, String> {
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

fn begin_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let panel = panel_rect(scope, &args.get(scope, 1))?;
    let ctx = args.get(scope, 2);
    if !ctx.is_null_or_undefined() {
        set_text_style(scope, &ctx)?;
    }
    let char_w = measure_char_width(scope, &ctx);
    STATE.with(|s| s.borrow_mut().begin(scope, panel, char_w))?;
    Ok(scope.undefined())
}

/// Sets the monospace font and middle baseline on the caller's canvas context.
fn set_text_style<'js>(scope: &Scope<'js>, ctx: &Val<'js>) -> Result<(), String> {
    let context = scope
        .to_object(ctx)
        .map_err(|_| "paint context is not an object".to_string())?;
    let font = js_string(scope, "12px monospace")?;
    set_property(scope, &context, "font", font)?;
    let baseline = js_string(scope, "middle")?;
    set_property(scope, &context, "textBaseline", baseline)
}

fn title_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let toggle = consume_paint_click(scope, &args.get(scope, 1), "paint:toggle")?;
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
    Ok(scope.undefined())
}

fn rows_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let count = js_opt_i32(scope, &args.get(scope, 1), 0);
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        if !state.collapsed {
            state.consume_lines(i64::from(count));
        }
    });
    Ok(scope.undefined())
}

fn gap_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let px = js_opt_i32(scope, &args.get(scope, 1), DEFAULT_GAP);
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        if !state.collapsed {
            state.consume(px);
        }
    });
    Ok(scope.undefined())
}

fn buttons_op<'js>(scope: &Scope<'js>) -> Result<Val<'js>, String> {
    STATE.with(|s| s.borrow_mut().consume(BUTTON_H + BUTTON_TRAIL));
    Ok(scope.undefined())
}

fn rows_left_op<'js>(scope: &Scope<'js>) -> Result<Val<'js>, String> {
    let left = STATE.with(|s| s.borrow().rows_left());
    Ok(scope.num(f64::from(left)))
}

fn cols_op<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let pending = js_opt_i32(scope, &args.get(scope, 1), 0);
    let cols = STATE.with(|s| {
        let mut state = s.borrow_mut();
        if !state.collapsed {
            state.consume_lines(i64::from(pending));
        }
        state.cols()
    });
    Ok(scope.num(f64::from(cols)))
}
