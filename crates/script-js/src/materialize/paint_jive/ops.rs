//! The paint calls a level block asks its caller to make, serialized as the
//! `{ m, a }` entries the shim applies in order.

use super::js::set;
use crate::materialize::js_values::js_string;

/// One paint call the caller's frame must make, with the arguments to make it
/// with. Which call, and in what order, is decided here; the shim only applies
/// them.
pub(super) enum PaintOp {
    Text(String),
    Bar(String, f64),
    Row(Vec<String>),
}

pub(super) fn js_paint_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ops: &[PaintOp],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, ops.len() as i32);
    for (i, op) in ops.iter().enumerate() {
        let obj = paint_op_object(scope, op)?;
        arr.set_index(scope, i as u32, obj.into())
            .ok_or_else(|| "v8 op set failed".to_string())?;
    }
    Ok(arr.into())
}

fn paint_op_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &PaintOp,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let obj = v8::Object::new(scope);
    let (method, args) = match op {
        PaintOp::Text(text) => ("text", text_args(scope, text)?),
        PaintOp::Bar(label, fraction) => ("bar", bar_args(scope, label, *fraction)?),
        PaintOp::Row(cells) => ("row", row_args(scope, cells)?),
    };
    let method = js_string(scope, method)?;
    set(scope, obj, "m", method)?;
    set(scope, obj, "a", args.into())?;
    Ok(obj)
}

fn text_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: &str,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let args = v8::Array::new(scope, 1);
    let text = js_string(scope, text)?;
    args.set_index(scope, 0, text)
        .ok_or_else(|| "v8 text arg set failed".to_string())?;
    Ok(args)
}

fn bar_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    label: &str,
    fraction: f64,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let args = v8::Array::new(scope, 2);
    let label = js_string(scope, label)?;
    args.set_index(scope, 0, label)
        .ok_or_else(|| "v8 bar label set failed".to_string())?;
    let fraction = v8::Number::new(scope, fraction).into();
    args.set_index(scope, 1, fraction)
        .ok_or_else(|| "v8 bar fraction set failed".to_string())?;
    Ok(args)
}

fn row_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cells: &[String],
) -> Result<v8::Local<'s, v8::Array>, String> {
    let args = v8::Array::new(scope, cells.len() as i32);
    for (j, cell) in cells.iter().enumerate() {
        let value = js_string(scope, cell)?;
        args.set_index(scope, j as u32, value)
            .ok_or_else(|| "v8 row cell set failed".to_string())?;
    }
    Ok(args)
}
