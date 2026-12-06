//! Direct bindings to the run's recorder. The Lua entry only shapes the
//! context and gradient handles and raises the errors returned by Rust.

use mlua::{BorrowedStr, Error, Lua, LuaString, Value};
use script::canvas::{CanvasError, CanvasRecorder};

pub(crate) type CanvasArgs = (LuaString, Value, Value, Value, Value, Value, Value);

pub(crate) fn record(
    lua: &Lua,
    recorder: &mut CanvasRecorder,
    args: CanvasArgs,
) -> mlua::Result<Value> {
    let name = args.0.to_str()?;
    match name.as_ref() {
        "getStyle" | "getNumber" | "measureText" => {
            return read_state(lua, recorder, name.as_ref(), &args);
        }
        "createLinearGradient" | "createRadialGradient" => {
            return create_gradient(recorder, name.as_ref(), &args);
        }
        "setStyle" | "setNumber" | "setFillGradient" => {
            set_state(recorder, name.as_ref(), &args)?;
        }
        "fillRect" | "fillText" => fill_op(recorder, name.as_ref(), &args)?,
        "beginPath" | "closePath" | "moveTo" | "lineTo" | "quadraticCurveTo" | "arc" => {
            path_op(recorder, name.as_ref(), &args)?
        }
        "fill" | "stroke" | "clip" | "save" | "restore" => paint_op(recorder, name.as_ref())?,
        "addColorStop" => color_stop(recorder, &args)?,
        _ => return Err(Error::runtime("canvas: unknown operation")),
    }
    Ok(Value::Nil)
}

fn read_state(
    lua: &Lua,
    recorder: &mut CanvasRecorder,
    name: &str,
    args: &CanvasArgs,
) -> mlua::Result<Value> {
    let (_, a, _, _, _, _, _) = args;
    match name {
        "getStyle" => get_style(lua, recorder, a),
        "getNumber" => Ok(Value::Number(recorder.get_number(canvas_text(a)?.as_ref()))),
        "measureText" => recorder
            .measure_text(canvas_text(a)?.as_ref())
            .map_err(canvas_error)
            .map(Value::Number),
        _ => Err(Error::runtime("canvas: unknown operation")),
    }
}

fn get_style(lua: &Lua, recorder: &mut CanvasRecorder, value: &Value) -> mlua::Result<Value> {
    let prop = canvas_text(value)?;
    let id = recorder.fill_gradient_id();
    if prop.as_ref() == "fillStyle" && id >= 0 {
        return Ok(Value::Integer(i64::from(id)));
    }
    let css = lua.create_string(recorder.get_style(prop.as_ref()))?;
    Ok(Value::String(css))
}

fn create_gradient(
    recorder: &mut CanvasRecorder,
    name: &str,
    args: &CanvasArgs,
) -> mlua::Result<Value> {
    let (_, a, b, c, d, e, f) = args;
    match name {
        "createLinearGradient" => {
            let id = recorder
                .create_linear(
                    canvas_number(a)?,
                    canvas_number(b)?,
                    canvas_number(c)?,
                    canvas_number(d)?,
                )
                .map_err(canvas_error)?;
            Ok(Value::Integer(i64::from(id)))
        }
        "createRadialGradient" => {
            let id = recorder
                .create_radial(
                    canvas_number(a)?,
                    canvas_number(b)?,
                    canvas_number(c)?,
                    canvas_number(d)?,
                    canvas_number(e)?,
                    canvas_number(f)?,
                )
                .map_err(canvas_error)?;
            Ok(Value::Integer(i64::from(id)))
        }
        _ => Err(Error::runtime("canvas: unknown operation")),
    }
}

fn set_state(recorder: &mut CanvasRecorder, name: &str, args: &CanvasArgs) -> mlua::Result<()> {
    let (_, a, b, _, _, _, _) = args;
    match name {
        "setStyle" => recorder.set_style(canvas_text(a)?.as_ref(), canvas_text(b)?.as_ref()),
        "setNumber" => recorder.set_number(canvas_text(a)?.as_ref(), canvas_number(b)?),
        "setFillGradient" => recorder.set_fill_gradient(gradient_id(a)?),
        _ => return Err(Error::runtime("canvas: unknown operation")),
    }
    Ok(())
}

fn fill_op(recorder: &mut CanvasRecorder, name: &str, args: &CanvasArgs) -> mlua::Result<()> {
    let (_, a, b, c, d, _, _) = args;
    match name {
        "fillRect" => recorder.fill_rect(
            canvas_number(a)?,
            canvas_number(b)?,
            canvas_number(c)?,
            canvas_number(d)?,
        ),
        "fillText" => recorder.fill_text(
            canvas_text(a)?.as_ref(),
            canvas_number(b)?,
            canvas_number(c)?,
        ),
        _ => return Err(Error::runtime("canvas: unknown operation")),
    }
    Ok(())
}

fn path_op(recorder: &mut CanvasRecorder, name: &str, args: &CanvasArgs) -> mlua::Result<()> {
    let (_, a, b, c, d, _, _) = args;
    match name {
        "beginPath" => recorder.begin_path(),
        "closePath" => recorder.close_path(),
        "moveTo" => recorder.move_to(canvas_number(a)?, canvas_number(b)?),
        "lineTo" => recorder.line_to(canvas_number(a)?, canvas_number(b)?),
        "quadraticCurveTo" => recorder.quadratic_curve_to(
            canvas_number(a)?,
            canvas_number(b)?,
            canvas_number(c)?,
            canvas_number(d)?,
        ),
        "arc" => arc(recorder, args)?,
        _ => return Err(Error::runtime("canvas: unknown operation")),
    }
    Ok(())
}

fn arc(recorder: &mut CanvasRecorder, args: &CanvasArgs) -> mlua::Result<()> {
    let (_, a, b, c, d, e, f) = args;
    let x = canvas_number(a)?;
    let y = canvas_number(b)?;
    let width = canvas_number(c)?;
    let height = canvas_number(d)?;
    let radius = canvas_number(e)?;
    let counter_clockwise = match f {
        Value::Nil => false,
        Value::Boolean(ccw) => *ccw,
        _ => return Err(Error::runtime("canvas: arc direction must be a boolean")),
    };
    recorder
        .arc(x, y, width, height, radius, counter_clockwise)
        .map_err(canvas_error)?;
    Ok(())
}

fn paint_op(recorder: &mut CanvasRecorder, name: &str) -> mlua::Result<()> {
    match name {
        "fill" => recorder.fill(),
        "stroke" => recorder.stroke(),
        "clip" => recorder.clip(),
        "save" => recorder.save(),
        "restore" => recorder.restore(),
        _ => return Err(Error::runtime("canvas: unknown operation")),
    }
    Ok(())
}

fn color_stop(recorder: &mut CanvasRecorder, args: &CanvasArgs) -> mlua::Result<()> {
    let (_, a, b, c, _, _, _) = args;
    recorder
        .add_color_stop(gradient_id(a)?, canvas_number(b)?, canvas_text(c)?.as_ref())
        .map_err(canvas_error)?;
    Ok(())
}

fn canvas_number(value: &Value) -> mlua::Result<f64> {
    match value {
        Value::Integer(number) => Ok(*number as f64),
        Value::Number(number) if number.is_finite() => Ok(*number),
        Value::Number(_) => Ok(0.0),
        _ => Err(Error::runtime("canvas: expected a number")),
    }
}

fn canvas_text(value: &Value) -> mlua::Result<BorrowedStr> {
    match value {
        Value::String(text) => text.to_str(),
        _ => Err(Error::runtime("canvas: expected a string")),
    }
}

fn gradient_id(value: &Value) -> mlua::Result<u32> {
    match value {
        Value::Integer(id) => {
            u32::try_from(*id).map_err(|_| canvas_error(CanvasError::UnknownGradient))
        }
        _ => Err(canvas_error(CanvasError::UnknownGradient)),
    }
}

fn canvas_error(error: CanvasError) -> Error {
    Error::runtime(error.to_string())
}
