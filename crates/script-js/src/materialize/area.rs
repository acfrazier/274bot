use super::callback_v8::{self as cb, CallArgs, JsResult, Scope, Throw, Val};
use crate::js_engine::Obj;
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
    cb::install(runtime, "__rs2b0t_area", area_callback)
}

fn area_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    run_area(scope, &args)
}

fn area_error<'js>(scope: &Scope<'js>, error: String) -> Throw<'js> {
    Throw::Value(scope.new_error(&error))
}

fn run_area<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let operation = cb::number(scope, &args.get(scope, 0))
        .map(|number| number as i32)
        .map_err(|_| area_error(scope, "invalid area operation".to_string()))?;
    match operation {
        0 => rectangular_area(scope, args),
        1 => circular_area(scope, args),
        2 => area_contains(scope, args),
        3 => area_random_tile(scope, args),
        _ => Err(area_error(scope, "invalid area operation".to_string())),
    }
}

/// Operation 0: the rectangle spanned by two tiles.
fn rectangular_area<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let a =
        required_tile(scope, &args.get(scope, 1), "a").map_err(|error| area_error(scope, error))?;
    let b =
        required_tile(scope, &args.get(scope, 2), "b").map_err(|error| area_error(scope, error))?;
    area_value(scope, Area::rectangular(a, b)).map_err(|error| area_error(scope, error))
}

/// Operation 1: the circle around a center tile.
fn circular_area<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let center = required_tile(scope, &args.get(scope, 1), "center")
        .map_err(|error| area_error(scope, error))?;
    let radius =
        required_number(&args.get(scope, 2), "radius").map_err(|error| area_error(scope, error))?;
    area_value(scope, Area::circular(center, radius)).map_err(|error| area_error(scope, error))
}

/// Operation 2: whether an area contains a tile.
fn area_contains<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let area =
        required_area(scope, &args.get(scope, 1)).map_err(|error| area_error(scope, error))?;
    let Some(tile) = contains_tile(scope, &args.get(scope, 2), "tile")
        .map_err(|error| area_error(scope, error))?
    else {
        return Ok(scope.bool(false));
    };
    let live_center = live_center_of(scope, area, &args.get(scope, 3))?;
    Ok(scope.bool(area.contains(tile, live_center)))
}

/// Operation 3: a random tile inside an area.
fn area_random_tile<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let area =
        required_area(scope, &args.get(scope, 1)).map_err(|error| area_error(scope, error))?;
    let live_center = live_center_of(scope, area, &args.get(scope, 2))?;
    tile_value(scope, &args.get(scope, 3), area.random_tile(live_center))
}

/// The live center a circular area reads from `value`; a rectangle reads none.
fn live_center_of<'js>(
    scope: &Scope<'js>,
    area: Area,
    value: &Val<'js>,
) -> JsResult<'js, Option<Tile>> {
    if !matches!(area, Area::Circular { .. }) {
        return Ok(None);
    }
    required_tile(scope, value, "center")
        .map(Some)
        .map_err(|error| area_error(scope, error))
}

fn area_value<'js>(scope: &Scope<'js>, area: Area) -> Result<Val<'js>, String> {
    let value = scope.new_object().map_err(|_| "area object".to_string())?;
    match area {
        Area::Rectangular {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        } => {
            set_number_field(scope, &value, "kind", RECTANGULAR)?;
            set_number_field(scope, &value, "minX", min_x)?;
            set_number_field(scope, &value, "maxX", max_x)?;
            set_number_field(scope, &value, "minZ", min_z)?;
            set_number_field(scope, &value, "maxZ", max_z)?;
            set_number_field(scope, &value, "level", level)?;
        }
        Area::Circular { center, radius } => {
            set_number_field(scope, &value, "kind", CIRCULAR)?;
            set_number_field(scope, &value, "centerX", center.x)?;
            set_number_field(scope, &value, "centerZ", center.z)?;
            set_number_field(scope, &value, "level", center.level)?;
            set_number_field(scope, &value, "radius", radius)?;
        }
    }
    Ok(value.into_val())
}

fn required_area<'js>(scope: &Scope<'js>, value: &Val<'js>) -> Result<Area, String> {
    if !value.is_object() {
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

fn required_tile<'js>(scope: &Scope<'js>, value: &Val<'js>, side: &str) -> Result<Tile, String> {
    if !value.is_object() {
        return Err(format!("invalid area: {side} must be a Tile-like object"));
    }
    Ok(Tile {
        x: required_number_field(scope, value, side, "x")?,
        z: required_number_field(scope, value, side, "z")?,
        level: required_number_field(scope, value, side, "level")?,
    })
}

fn contains_tile<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    side: &str,
) -> Result<Option<Tile>, String> {
    if !value.is_object() {
        return Err(format!("invalid area: {side} must be a Tile-like object"));
    }
    let Some(level_value) = optional_field(scope, value, "level")? else {
        return Ok(None);
    };
    let Some(level) = level_value.as_f64() else {
        return Ok(None);
    };
    Ok(Some(Tile {
        x: required_number_field(scope, value, side, "x")?,
        z: required_number_field(scope, value, side, "z")?,
        level,
    }))
}

fn optional_field<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    name: &str,
) -> Result<Option<Val<'js>>, String> {
    let obj = scope
        .to_object(value)
        .map_err(|_| "invalid area: not an object".to_string())?;
    Ok(obj.get(scope, name).ok())
}

fn required_number_field<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    side: &str,
    field: &str,
) -> Result<f64, String> {
    optional_field(scope, value, field)?
        .and_then(|field_value| field_value.as_f64())
        .ok_or_else(|| format!("invalid area: {side}.{field} must be a number"))
}

fn required_number(value: &Val<'_>, field: &str) -> Result<f64, String> {
    value
        .as_f64()
        .ok_or_else(|| format!("invalid area: {field} must be a number"))
}

fn set_number_field<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    field: &str,
    value: f64,
) -> Result<(), String> {
    object
        .set(scope, field, scope.num(value))
        .map_err(|_| format!("area field {field} set"))
}

fn tile_value<'js>(
    scope: &Scope<'js>,
    constructor: &Val<'js>,
    tile: Tile,
) -> JsResult<'js, Val<'js>> {
    let x = cb::num(scope, tile.x);
    let z = cb::num(scope, tile.z);
    let level = cb::num(scope, tile.level);
    cb::construct(scope, constructor, &[x, z, level], "Tile")
}
