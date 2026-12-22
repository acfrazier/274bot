//! Typed JS marshalling for world tiles and shared tile-distance callers.
//!
//! Frozen `Tile.distanceTo` (`Tile.ts`) is Chebyshev on the plane and
//! `1_000_000 + xz` across planes. Entity-query `withinOf` uses the same
//! calculation without the level penalty. Script-supplied coordinates are JS
//! numbers, computed in `f64` the same way `Math.abs` would.

use super::callback_v8::{self as cb, CallArgs, Callback, JsResult, Scope, Throw, Val};
use crate::js_engine::Obj;
use crate::runtime::v8_runtime::Runtime;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_tile", tile_callback)?;
    cb::install(runtime, "__rs2b0t_distance", distance_callback)?;
    cb::install(runtime, "__rs2b0t_clue_tiles_to", tiles_to_callback)
}

fn distance_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let from = required_tile(scope, &args.get(scope, 0), "from").map_err(|e| error(scope, &e))?;
    let to = required_tile(scope, &args.get(scope, 1), "to").map_err(|e| error(scope, &e))?;
    let planar = cb::truthy(&args.get(scope, 2));
    Ok(scope.num(js_tile_distance(from, to, planar)))
}

/// A thrown plain `Error` carrying `message`.
fn error<'js>(scope: &Scope<'js>, message: &str) -> Throw<'js> {
    Throw::Value(scope.new_error(message))
}

/// Query a native posted tile without allocating an echoed Tile-like object.
pub(super) fn planar_from_posted<'js>(
    scope: &Scope<'js>,
    from: crate::scene::observed::Tile,
    to: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let to = required_tile(scope, to, "to").map_err(|e| error(scope, &e))?;
    let from = JsTile {
        x: f64::from(from.x),
        z: f64::from(from.z),
        level: f64::from(from.level),
    };
    Ok(cb::num(scope, js_tile_distance(from, to, true)))
}

fn tiles_to_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    tiles_to_distance(scope, &args)
}

/// `Tile.tilesTo`'s distance from the posted `worldTile()` to `target`, or
/// `null` when either side is missing.
fn tiles_to_distance<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let target = args.get(scope, 0);
    if !cb::truthy(&target) {
        return Ok(scope.null());
    }
    let world_tile = Callback::plain(scope, args.get(scope, 1), "worldTile");
    let here = world_tile.call(scope, &[])?;
    if !cb::truthy(&here) {
        return Ok(scope.null());
    }
    let from = required_tile(scope, &here, "here").map_err(|e| cb::type_error(scope, &e))?;
    let to = required_tile(scope, &target, "target").map_err(|e| cb::type_error(scope, &e))?;
    Ok(scope.num(js_tile_distance(from, to, true)))
}

fn tile_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let operation = args
        .get(scope, 0)
        .as_small_integer()
        .and_then(|operation| i32::try_from(operation).ok());
    match operation {
        Some(0) => copy_tile(scope, &args.get(scope, 1), &args.get(scope, 2)),
        Some(1) => offset_tile(scope, &args),
        Some(2) => same_tile(scope, &args),
        Some(3) => tile_text(scope, &args),
        Some(4) => posted_tile(scope, &args.get(scope, 1), &args.get(scope, 2)),
        _ => Err(cb::type_error(scope, "invalid tile operation")),
    }
}

/// Operation 1: a new `Tile` offset from `args[2]` by `args[3]` and `args[4]`.
fn offset_tile<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let source = args.get(scope, 2);
    let x = cb::get(scope, &source, "x")?;
    let x = cb::add(scope, x, args.get(scope, 3))?;
    let z = cb::get(scope, &source, "z")?;
    let z = cb::add(scope, z, args.get(scope, 4))?;
    let level = cb::get(scope, &source, "level")?;
    cb::construct(scope, &args.get(scope, 1), &[x, z, level], "Tile")
}

/// Operation 2: whether two tile-like objects agree on `x`, `z` and `level`.
fn same_tile<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    for field in ["x", "z", "level"] {
        let left = cb::get(scope, &args.get(scope, 1), field)?;
        let right = cb::get(scope, &args.get(scope, 2), field)?;
        if !left.strict_equals(&right) {
            return Ok(scope.bool(false));
        }
    }
    Ok(scope.bool(true))
}

/// Operation 3: the `(x, z, level)` string of a tile-like object.
fn tile_text<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let mut text = cb::string(scope, "(");
    for (field, suffix) in [("x", ", "), ("z", ", "), ("level", ")")] {
        let value = cb::get(scope, &args.get(scope, 1), field)?;
        let value = cb::string(scope, &cb::to_string(scope, &value)?);
        text = cb::add(scope, text, value)?;
        let suffix = cb::string(scope, suffix);
        text = cb::add(scope, text, suffix)?;
    }
    Ok(text)
}

fn copy_tile<'js>(
    scope: &Scope<'js>,
    constructor: &Val<'js>,
    source: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let x = cb::get(scope, source, "x")?;
    let z = cb::get(scope, source, "z")?;
    let level = cb::get(scope, source, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    cb::construct(scope, constructor, &[x, z, level], "Tile")
}

fn posted_tile<'js>(
    scope: &Scope<'js>,
    constructor: &Val<'js>,
    value: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !value.is_object() || value.is_function() {
        return Ok(scope.null());
    }
    for (field, maximum) in [("x", 16_383.0), ("z", 16_383.0), ("level", 3.0)] {
        if !posted_field_in_range(scope, value, field, maximum)? {
            return Ok(scope.null());
        }
    }
    let constructor_object = constructor
        .as_obj()
        .ok_or_else(|| cb::type_error(scope, "Tile is not a constructor"))?;
    if instance_of(scope, value, &constructor_object)? {
        Ok(value.clone())
    } else {
        copy_tile(scope, constructor, value)
    }
}

/// `value instanceof constructor` by the constructor's `prototype` on the
/// value's prototype chain.
fn instance_of<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    constructor: &Obj<'js>,
) -> JsResult<'js, bool> {
    let Some(prototype) = constructor.get(scope, "prototype")?.as_obj() else {
        return Ok(false);
    };
    let mut link = value.as_obj().and_then(|object| object.get_prototype());
    while let Some(candidate) = link {
        if candidate.strict_equals(&prototype) {
            return Ok(true);
        }
        link = candidate.get_prototype();
    }
    Ok(false)
}

/// Whether one coordinate of a posted tile is a safe integer in `0..=maximum`
/// (`level` may be absent). Each check reads the property again: script getters
/// may change values or throw between the comparisons.
fn posted_field_in_range<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    field: &str,
    maximum: f64,
) -> JsResult<'js, bool> {
    if field == "level" && cb::get(scope, value, field)?.is_undefined() {
        return Ok(true);
    }
    let coordinate = cb::get(scope, value, field)?;
    if !is_safe_integer(&coordinate) {
        return Ok(false);
    }
    let coordinate = cb::get(scope, value, field)?;
    let zero = cb::num(scope, 0.0);
    if cb::lt(scope, coordinate, zero)? {
        return Ok(false);
    }
    let coordinate = cb::get(scope, value, field)?;
    let maximum = cb::num(scope, maximum);
    Ok(!cb::gt(scope, coordinate, maximum)?)
}

fn is_safe_integer(value: &Val<'_>) -> bool {
    value.as_f64().is_some_and(|number| {
        number.is_finite() && number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0
    })
}

#[derive(Clone, Copy)]
struct JsTile {
    x: f64,
    z: f64,
    level: f64,
}

fn js_tile_distance(from: JsTile, to: JsTile, ignore_level: bool) -> f64 {
    let (dx, dz) = ((from.x - to.x).abs(), (from.z - to.z).abs());
    let planar = if dx.is_nan() || dz.is_nan() {
        f64::NAN
    } else {
        dx.max(dz)
    };
    if !ignore_level && from.level != to.level {
        1_000_000.0 + planar
    } else {
        planar
    }
}

fn required_tile<'js>(scope: &Scope<'js>, value: &Val<'js>, side: &str) -> Result<JsTile, String> {
    if !value.is_object() {
        return Err(format!(
            "invalid tile distance: {side} must be a Tile-like object"
        ));
    }
    Ok(JsTile {
        x: required_number_field(scope, value, side, "x")?,
        z: required_number_field(scope, value, side, "z")?,
        level: match optional_field(scope, value, "level")? {
            None => 0.0,
            Some(v) if v.is_null_or_undefined() => 0.0,
            Some(v) => required_number(&v, side, "level")?,
        },
    })
}

fn optional_field<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    name: &str,
) -> Result<Option<Val<'js>>, String> {
    let obj = scope
        .to_object(value)
        .map_err(|_| "invalid tile distance: not an object".to_string())?;
    Ok(obj.get(scope, name).ok())
}

fn required_number_field<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    side: &str,
    field: &str,
) -> Result<f64, String> {
    let v = optional_field(scope, value, field)?
        .ok_or_else(|| format!("invalid tile distance: {side}.{field} must be a number"))?;
    required_number(&v, side, field)
}

fn required_number(value: &Val<'_>, side: &str, field: &str) -> Result<f64, String> {
    value
        .as_f64()
        .ok_or_else(|| format!("invalid tile distance: {side}.{field} must be a number"))
}
