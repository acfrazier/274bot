//! In-isolate paint chrome helper.
//!
//! Persistent strip/rail/tabs selection, dock `rowsLeft` budget, advertised
//! defaults and statGrid column clipping live here. JS only marshals widget
//! calls onto this typed callback. Not a FlatBuffer RPC and not a host
//! game-action wire.

use crate::runtime::v8_runtime::Runtime;

mod js;
mod layout;
mod list;
mod select;
mod state;
mod stepper;
mod text;

const LINE: i32 = 16;
const TITLE_H: i32 = 20;
const TAB_H: i32 = 18;
/// Source `tabs()` sets `ty = cursorY + 3` then `cursorY = ty + TAB_H + 2`.
const TAB_INSET: i32 = 3;
const TAB_TRAIL: i32 = 2;
const BUTTON_H: i32 = 16;
const BUTTON_TRAIL: i32 = 4;
const DEFAULT_GAP: i32 = 6;
const DEFAULT_STAT_COLUMNS: i32 = 2;
const CHATBOX_H: i32 = 150;
const TOPLEFT_H: i32 = 150;
const PAD: f64 = 8.0;
const RAIL_W: f64 = 72.0;
const DEFAULT_CHAR_W: f64 = 7.0;

pub(crate) fn reset() {
    state::STATE.with(|s| s.borrow_mut().reset_store());
}

pub(crate) fn store_select(key: &str, name: &str) {
    if key.is_empty() || name.is_empty() {
        return;
    }
    state::STATE.with(|s| {
        s.borrow_mut()
            .pending_store
            .push((key.to_owned(), name.to_owned()));
    });
}

/// Resolve a strip band's selection and spend its title row, for a caller that
/// records the frame itself (`paint_jive`'s frame plan) instead of marshalling
/// the call.
pub(super) fn strip_select(
    scope: &mut v8::PinScope,
    id: &str,
    names: &[String],
) -> Result<String, String> {
    state::STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.consume(TITLE_H);
        st.resolve(scope, &format!("strip:{id}"), names)
    })
}

/// Resolve a rail band's selection. The rail is vertical, so it spends no
/// dock rows.
pub(super) fn rail_select(
    scope: &mut v8::PinScope,
    id: &str,
    names: &[String],
) -> Result<String, String> {
    state::STATE.with(|s| {
        s.borrow()
            .resolve_rail(scope, &format!("rail:{id}"), names)
    })
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let shapes = state::build_shapes(runtime)?;
    if !runtime.isolate().set_slot(shapes) {
        return Err("paint chrome object shape cache already installed".to_string());
    }
    install_callback(runtime)
}

fn install_callback(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, "__rs2b0t_paint_chrome")
        .ok_or_else(|| "paint chrome name".to_string())?;
    let func = v8::Function::new(scope, paint_chrome_callback)
        .ok_or_else(|| "paint chrome function".to_string())?;
    global
        .set(scope, name.into(), func.into())
        .ok_or_else(|| "paint chrome set".to_string())?;
    Ok(())
}

fn paint_chrome_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match run(scope, &args) {
        Ok(value) => rv.set(value),
        Err(reason) => match v8::String::new(scope, &reason) {
            Some(msg) => {
                let exc = v8::Exception::error(scope, msg);
                scope.throw_exception(exc);
            }
            None => rv.set(v8::undefined(scope).into()),
        },
    }
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    state::apply_pending_state_store_reset(scope)?;
    state::apply_pending_store_selections(scope)?;
    let op = js::js_string_arg(scope, args.get(0));
    match op.as_str() {
        "begin" | "title" | "rows" | "gap" | "buttons" | "select" | "rowsLeft" | "cols" => {
            layout::run(scope, &op, args)
        }
        "strip" | "rail" | "tabs" => select::run(scope, &op, args),
        "clipText" | "paintClip" | "gatherPaintAccent" | "wrap" => text::run(scope, &op, args),
        "statGrid" | "list" | "fill" | "grid" => list::run(scope, &op, args),
        "stepper" => stepper::run(scope, args),
        "stateNew" | "stateGet" | "stateSet" => state::state_op(scope, &op, args),
        other => Err(format!("unknown paint chrome op {other}")),
    }
}
