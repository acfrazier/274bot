use super::callback_v8 as cb;
use crate::runtime::v8_runtime::Runtime;
use rand::random;

const RECTANGULAR: f64 = 0.0;
const CIRCULAR: f64 = 1.0;
const RANDOM_ATTEMPTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Tile {
    x: f64,
    z: f64,
    level: f64,
}

#[derive(Clone, Copy, Debug)]
enum Area {
    Rectangular {
        min_x: f64,
        max_x: f64,
        min_z: f64,
        max_z: f64,
        level: f64,
    },
    Circular {
        center: Tile,
        radius: f64,
    },
}

impl Area {
    fn rectangular(a: Tile, b: Tile) -> Self {
        Self::Rectangular {
            min_x: js_min(a.x, b.x),
            max_x: js_max(a.x, b.x),
            min_z: js_min(a.z, b.z),
            max_z: js_max(a.z, b.z),
            level: a.level,
        }
    }

    fn circular(center: Tile, radius: f64) -> Self {
        Self::Circular { center, radius }
    }

    fn contains(self, tile: Tile, live_center: Option<Tile>) -> bool {
        match self {
            Self::Rectangular {
                min_x,
                max_x,
                min_z,
                max_z,
                level,
            } => {
                tile.level == level
                    && tile.x >= min_x
                    && tile.x <= max_x
                    && tile.z >= min_z
                    && tile.z <= max_z
            }
            Self::Circular {
                center: stored_center,
                radius,
            } => {
                let center = live_center.unwrap_or(stored_center);
                let dx = tile.x - center.x;
                let dz = tile.z - center.z;
                tile.level == center.level && dx * dx + dz * dz <= radius * radius
            }
        }
    }

    fn random_tile(self, live_center: Option<Tile>) -> Tile {
        let mut sample = || random::<f64>();
        self.random_tile_with(live_center, &mut sample)
    }

    fn random_tile_with(self, live_center: Option<Tile>, sample: &mut impl FnMut() -> f64) -> Tile {
        match self {
            Self::Rectangular {
                min_x,
                max_x,
                min_z,
                max_z,
                level,
            } => Tile {
                x: min_x + (sample() * (max_x - min_x + 1.0)).floor(),
                z: min_z + (sample() * (max_z - min_z + 1.0)).floor(),
                level,
            },
            Self::Circular {
                center: stored_center,
                radius,
            } => {
                let center = live_center.unwrap_or(stored_center);
                for _ in 0..RANDOM_ATTEMPTS {
                    let tile = Tile {
                        x: center.x + (sample() * (2.0 * radius + 1.0)).floor() - radius,
                        z: center.z + (sample() * (2.0 * radius + 1.0)).floor() - radius,
                        level: center.level,
                    };
                    if self.contains(tile, Some(center)) {
                        return tile;
                    }
                }
                center
            }
        }
    }
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() || b.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else if a < b {
        a
    } else {
        b
    }
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() && b.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else if a > b {
        a
    } else {
        b
    }
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, "__rs2b0t_area").ok_or_else(|| "area name".to_string())?;
    let func =
        v8::Function::new(scope, area_callback).ok_or_else(|| "area function".to_string())?;
    global
        .set(scope, name.into(), func.into())
        .ok_or_else(|| "area set".to_string())?;
    Ok(())
}

fn area_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = run_area(scope, &args);
    cb::finish(scope, rv, result);
}

fn area_error<'s>(scope: &mut v8::PinScope<'s, '_>, error: String) -> cb::Throw<'s> {
    let message = v8::String::new(scope, &error).unwrap_or_else(|| v8::String::empty(scope));
    cb::Throw::Value(v8::Exception::error(scope, message))
}

fn run_area<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args
        .get(0)
        .int32_value(scope)
        .ok_or_else(|| area_error(scope, "invalid area operation".to_string()))?;
    match operation {
        0 => rectangular_area(scope, args),
        1 => circular_area(scope, args),
        2 => area_contains(scope, args),
        3 => area_random_tile(scope, args),
        _ => Err(area_error(scope, "invalid area operation".to_string())),
    }
}

/// Operation 0: the rectangle spanned by two tiles.
fn rectangular_area<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let a = required_tile(scope, args.get(1), "a").map_err(|error| area_error(scope, error))?;
    let b = required_tile(scope, args.get(2), "b").map_err(|error| area_error(scope, error))?;
    area_value(scope, Area::rectangular(a, b)).map_err(|error| area_error(scope, error))
}

/// Operation 1: the circle around a center tile.
fn circular_area<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let center =
        required_tile(scope, args.get(1), "center").map_err(|error| area_error(scope, error))?;
    let radius =
        required_number(scope, args.get(2), "radius").map_err(|error| area_error(scope, error))?;
    area_value(scope, Area::circular(center, radius)).map_err(|error| area_error(scope, error))
}

/// Operation 2: whether an area contains a tile.
fn area_contains<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let area = required_area(scope, args.get(1)).map_err(|error| area_error(scope, error))?;
    let Some(tile) =
        contains_tile(scope, args.get(2), "tile").map_err(|error| area_error(scope, error))?
    else {
        return Ok(v8::Boolean::new(scope, false).into());
    };
    let live_center = live_center_of(scope, area, args.get(3))?;
    Ok(v8::Boolean::new(scope, area.contains(tile, live_center)).into())
}

/// Operation 3: a random tile inside an area.
fn area_random_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let area = required_area(scope, args.get(1)).map_err(|error| area_error(scope, error))?;
    let live_center = live_center_of(scope, area, args.get(2))?;
    tile_value(scope, args.get(3), area.random_tile(live_center))
}

/// The live center a circular area reads from `value`; a rectangle reads none.
fn live_center_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    area: Area,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, Option<Tile>> {
    if !matches!(area, Area::Circular { .. }) {
        return Ok(None);
    }
    required_tile(scope, value, "center")
        .map(Some)
        .map_err(|error| area_error(scope, error))
}

fn area_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    area: Area,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let value = v8::Object::new(scope);
    match area {
        Area::Rectangular {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        } => {
            set_number_field(scope, value, "kind", RECTANGULAR)?;
            set_number_field(scope, value, "minX", min_x)?;
            set_number_field(scope, value, "maxX", max_x)?;
            set_number_field(scope, value, "minZ", min_z)?;
            set_number_field(scope, value, "maxZ", max_z)?;
            set_number_field(scope, value, "level", level)?;
        }
        Area::Circular { center, radius } => {
            set_number_field(scope, value, "kind", CIRCULAR)?;
            set_number_field(scope, value, "centerX", center.x)?;
            set_number_field(scope, value, "centerZ", center.z)?;
            set_number_field(scope, value, "level", center.level)?;
            set_number_field(scope, value, "radius", radius)?;
        }
    }
    Ok(value.into())
}

fn required_area(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Result<Area, String> {
    if value.is_null() || value.is_undefined() || !value.is_object() {
        return Err("invalid area: expected an Area value".to_string());
    }
    let kind = required_number_field(scope, value, "area", "kind")?;
    if kind == RECTANGULAR {
        Ok(Area::Rectangular {
            min_x: required_number_field(scope, value, "area", "minX")?,
            max_x: required_number_field(scope, value, "area", "maxX")?,
            min_z: required_number_field(scope, value, "area", "minZ")?,
            max_z: required_number_field(scope, value, "area", "maxZ")?,
            level: required_number_field(scope, value, "area", "level")?,
        })
    } else if kind == CIRCULAR {
        Ok(Area::Circular {
            center: Tile {
                x: required_number_field(scope, value, "area", "centerX")?,
                z: required_number_field(scope, value, "area", "centerZ")?,
                level: required_number_field(scope, value, "area", "level")?,
            },
            radius: required_number_field(scope, value, "area", "radius")?,
        })
    } else {
        Err("invalid area: unknown Area kind".to_string())
    }
}

fn required_tile(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    side: &str,
) -> Result<Tile, String> {
    if value.is_null() || value.is_undefined() || !value.is_object() {
        return Err(format!("invalid area: {side} must be a Tile-like object"));
    }
    Ok(Tile {
        x: required_number_field(scope, value, side, "x")?,
        z: required_number_field(scope, value, side, "z")?,
        level: required_number_field(scope, value, side, "level")?,
    })
}
fn contains_tile(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    side: &str,
) -> Result<Option<Tile>, String> {
    if value.is_null() || value.is_undefined() || !value.is_object() {
        return Err(format!("invalid area: {side} must be a Tile-like object"));
    }
    let Some(level_value) = optional_field(scope, value, "level")? else {
        return Ok(None);
    };
    if !level_value.is_number() {
        return Ok(None);
    }
    let Some(level) = level_value.number_value(scope) else {
        return Ok(None);
    };
    Ok(Some(Tile {
        x: required_number_field(scope, value, side, "x")?,
        z: required_number_field(scope, value, side, "z")?,
        level,
    }))
}

fn optional_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<v8::Value>,
    name: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let obj = value
        .to_object(scope)
        .ok_or_else(|| "invalid area: not an object".to_string())?;
    let key = v8::String::new(scope, name).ok_or_else(|| "area field name".to_string())?;
    Ok(obj.get(scope, key.into()))
}

fn required_number_field(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    side: &str,
    field: &str,
) -> Result<f64, String> {
    let value = optional_field(scope, value, field)?
        .ok_or_else(|| format!("invalid area: {side}.{field} must be a number"))?;
    if !value.is_number() {
        return Err(format!("invalid area: {side}.{field} must be a number"));
    }
    value
        .number_value(scope)
        .ok_or_else(|| format!("invalid area: {side}.{field} must be a number"))
}
fn required_number(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    field: &str,
) -> Result<f64, String> {
    if !value.is_number() {
        return Err(format!("invalid area: {field} must be a number"));
    }
    value
        .number_value(scope)
        .ok_or_else(|| format!("invalid area: {field} must be a number"))
}

fn set_number_field(
    scope: &mut v8::PinScope,
    object: v8::Local<v8::Object>,
    field: &str,
    value: f64,
) -> Result<(), String> {
    let key = v8::String::new(scope, field).ok_or_else(|| "area field name".to_string())?;
    let number = v8::Number::new(scope, value);
    let set = object
        .set(scope, key.into(), number.into())
        .ok_or_else(|| format!("area field {field} set"))?;
    if !set {
        return Err(format!("area field {field} set"));
    }
    Ok(())
}

fn tile_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::Value>,
    tile: Tile,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let x = cb::num(scope, tile.x);
    let z = cb::num(scope, tile.z);
    let level = cb::num(scope, tile.level);
    cb::construct(scope, constructor, &[x, z, level], "Tile")
}
