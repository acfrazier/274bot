//! Typed engine marshalling for `api.lineOfSight` and v1 `Reachability.lineOfSight`.

use super::reach_query::js_envelope::{
    bool_val, field, helper_err, helper_ok_bool, into_js, js_to_string, required_i32,
    required_i32_field, EnvelopeResult,
};
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use api::line_of_sight::LineOfSightError;
use api::snapshot::WorldTile;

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
    super::callback_v8::install(runtime, "__rs2b0t_line_of_sight", los_callback)
}

fn los_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    into_js(scope, run_los(scope, args))
}

fn run_los<'js>(scope: &Scope<'js>, args: CallArgs<'js>) -> EnvelopeResult<'js, Val<'js>> {
    let kind = js_to_string(scope, &args.get(scope, 0))?;
    match kind.as_str() {
        "v2" => v2(scope, &args.get(scope, 1)),
        "v1" => v1(
            scope,
            &args.get(scope, 1),
            &args.get(scope, 2),
            &args.get(scope, 3),
        ),
        _ => Err(super::reach_query::js_envelope::EnvelopeError::invalid_args()),
    }
}

fn v2<'js>(scope: &Scope<'js>, input: &Val<'js>) -> EnvelopeResult<'js, Val<'js>> {
    if !input.is_object() || input.is_null_or_undefined() {
        return helper_err(scope, LineOfSightError::InvalidArgs.as_str());
    }
    let from_v = field(scope, input, "from")?;
    let from = required_tile(scope, &from_v)?;
    let to_v = field(scope, input, "to")?;
    let to = required_tile(scope, &to_v)?;
    let size = optional_size(scope, input)?;
    match crate::scene::line_of_sight::query_v2(from, to, size) {
        Ok(v) => helper_ok_bool(scope, v),
        Err(e) => helper_err(scope, e.as_str()),
    }
}

fn v1<'js>(
    scope: &Scope<'js>,
    from: &Val<'js>,
    to: &Val<'js>,
    size: &Val<'js>,
) -> EnvelopeResult<'js, Val<'js>> {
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
        let Some(n) = size.as_number() else {
            return bool_val(scope, false);
        };
        if !n.is_finite() || n.fract() != 0.0 {
            return bool_val(scope, false);
        }
        Some(n as i32)
    };
    bool_val(scope, crate::scene::line_of_sight::query_v1(from, to, size))
}

fn required_tile<'js>(scope: &Scope<'js>, value: &Val<'js>) -> EnvelopeResult<'js, WorldTile> {
    tile_or_none(scope, value)?
        .ok_or_else(super::reach_query::js_envelope::EnvelopeError::invalid_args)
}

fn tile_or_none<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> EnvelopeResult<'js, Option<WorldTile>> {
    if value.is_null_or_undefined() || !value.is_object() {
        return Ok(None);
    }
    let x = required_i32_field(scope, value, "x")?;
    let z = required_i32_field(scope, value, "z")?;
    let level = required_i32_field(scope, value, "level")?;
    Ok(Some(WorldTile { x, z, level }))
}

fn optional_size<'js>(scope: &Scope<'js>, input: &Val<'js>) -> EnvelopeResult<'js, Option<i32>> {
    let v = field(scope, input, "size")?;
    if v.is_undefined() {
        return Ok(None);
    }
    required_i32(scope, &v).map(Some)
}
