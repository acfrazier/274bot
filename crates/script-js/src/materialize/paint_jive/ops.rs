//! The paint calls a level block asks its caller to make, serialized as the
//! `{ m, a }` entries the shim applies in order.

use super::js::set;
use crate::js_engine::{Obj, Scope, Val};
use crate::materialize::js_values::js_string;

/// One paint call the caller's frame must make, with the arguments to make it
/// with. Which call, and in what order, is decided here; the shim only applies
/// them.
pub(super) enum PaintOp {
    Text(String),
    Bar(String, f64),
    Row(Vec<String>),
}

pub(super) fn js_paint_ops<'js>(scope: &Scope<'js>, ops: &[PaintOp]) -> Result<Val<'js>, String> {
    let arr = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    for (i, op) in ops.iter().enumerate() {
        let obj = paint_op_object(scope, op)?;
        arr.set(scope, i, obj.into_val())
            .map_err(|_| "js op set failed".to_string())?;
    }
    Ok(arr.into_val())
}

fn paint_op_object<'js>(scope: &Scope<'js>, op: &PaintOp) -> Result<Obj<'js>, String> {
    let obj = scope
        .new_object()
        .map_err(|_| "js object alloc failed".to_string())?;
    let (method, args) = match op {
        PaintOp::Text(text) => ("text", text_args(scope, text)?),
        PaintOp::Bar(label, fraction) => ("bar", bar_args(scope, label, *fraction)?),
        PaintOp::Row(cells) => ("row", row_args(scope, cells)?),
    };
    let method = js_string(scope, method)?;
    set(scope, &obj, "m", method)?;
    set(scope, &obj, "a", args)?;
    Ok(obj)
}

fn text_args<'js>(scope: &Scope<'js>, text: &str) -> Result<Val<'js>, String> {
    let args = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    let text = js_string(scope, text)?;
    args.set(scope, 0, text)
        .map_err(|_| "js text arg set failed".to_string())?;
    Ok(args.into_val())
}

fn bar_args<'js>(scope: &Scope<'js>, label: &str, fraction: f64) -> Result<Val<'js>, String> {
    let args = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    let label = js_string(scope, label)?;
    args.set(scope, 0, label)
        .map_err(|_| "js bar label set failed".to_string())?;
    args.set(scope, 1, scope.num(fraction))
        .map_err(|_| "js bar fraction set failed".to_string())?;
    Ok(args.into_val())
}

fn row_args<'js>(scope: &Scope<'js>, cells: &[String]) -> Result<Val<'js>, String> {
    let args = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    for (j, cell) in cells.iter().enumerate() {
        let value = js_string(scope, cell)?;
        args.set(scope, j, value)
            .map_err(|_| "js row cell set failed".to_string())?;
    }
    Ok(args.into_val())
}
