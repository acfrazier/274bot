//! Typed V8 marshalling for `api.lineOfSight` and v1 `Reachability.lineOfSight`.

use super::reach_query::js_envelope::{
    bool_val, field, helper_err, helper_ok_bool, js_to_string, required_i32, required_i32_field,
};
use crate::runtime::v8_runtime::Runtime;
use api::line_of_sight::LineOfSightError;
use api::snapshot::WorldTile;

const PENDING: &str = "__pending__";

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    super::lineage_v8::eval::<()>(
        runtime,
        r#"
globalThis.__rs2b0t_flags_view = function (u8) {
  const ints = (u8 && u8.byteLength)
    ? new Int32Array(u8.buffer, u8.byteOffset, u8.byteLength >> 2)
    : new Int32Array(0);
  const length = ints.length;
  return {
    length: length,
    at: function (index) {
      if (typeof index !== 'number' || !Number.isFinite(index) || !Number.isInteger(index)) {
        return undefined;
      }
      if (index < 0 || index >= length) return undefined;
      return ints[index];
    }
  };
};
"#,
    )
    .map_err(|e| format!("flags view: {e}"))?;
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let name =
        v8::String::new(scope, "__rs2b0t_line_of_sight").ok_or_else(|| "los name".to_string())?;
    let func = v8::Function::new(scope, los_callback).ok_or_else(|| "los fn".to_string())?;
    global
        .set(scope, name.into(), func.into())
        .ok_or_else(|| "los set".to_string())?;
    Ok(())
}

fn los_callback(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    match run_los(scope, &args) {
        Ok(value) => rv.set(value),
        Err(err) if err == PENDING => {}
        Err(err) => match helper_err(scope, &err) {
            Ok(value) => rv.set(value),
            Err(_) => rv.set(v8::null(scope).into()),
        },
    }
}

fn run_los<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let kind = js_to_string(scope, args.get(0))?;
    match kind.as_str() {
        "v2" => v2(scope, args.get(1)),
        "v1" => v1(scope, args.get(1), args.get(2), args.get(3)),
        _ => Err("invalid-args".into()),
    }
}

fn v2<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !input.is_object() || input.is_null() || input.is_undefined() {
        return helper_err(scope, LineOfSightError::InvalidArgs.as_str());
    }
    let from_v = field(scope, input, "from")?;
    let from = required_tile(scope, from_v)?;
    let to_v = field(scope, input, "to")?;
    let to = required_tile(scope, to_v)?;
    let size = optional_size(scope, input)?;
    match crate::scene::line_of_sight::query_v2(from, to, size) {
        Ok(v) => helper_ok_bool(scope, v),
        Err(e) => helper_err(scope, e.as_str()),
    }
}

fn v1<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    from: v8::Local<v8::Value>,
    to: v8::Local<v8::Value>,
    size: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(from) = tile_or_none(scope, from)? else {
        return bool_val(scope, false);
    };
    let Some(to) = tile_or_none(scope, to)? else {
        return bool_val(scope, false);
    };
    let size = if size.is_undefined() {
        None
    } else if !size.is_number() {
        return bool_val(scope, false);
    } else {
        let n = size
            .number_value(scope)
            .ok_or_else(|| PENDING.to_string())?;
        if !n.is_finite() || n.fract() != 0.0 {
            return bool_val(scope, false);
        }
        Some(n as i32)
    };
    bool_val(scope, crate::scene::line_of_sight::query_v1(from, to, size))
}

fn required_tile(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<WorldTile, String> {
    tile_or_none(scope, value)?.ok_or_else(|| LineOfSightError::InvalidArgs.as_str().to_string())
}

fn tile_or_none(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Option<WorldTile>, String> {
    if value.is_null() || value.is_undefined() || !value.is_object() {
        return Ok(None);
    }
    let x = required_i32_field(scope, value, "x")?;
    let z = required_i32_field(scope, value, "z")?;
    let level = required_i32_field(scope, value, "level")?;
    Ok(Some(WorldTile { x, z, level }))
}

fn optional_size(
    scope: &mut v8::PinScope,
    input: v8::Local<v8::Value>,
) -> Result<Option<i32>, String> {
    let v = field(scope, input, "size")?;
    if v.is_undefined() {
        return Ok(None);
    }
    required_i32(scope, v).map(Some)
}
