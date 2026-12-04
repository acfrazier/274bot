//! Typed V8 marshalling for `Reachability.{walkable,canReach,canStep}`,
//! v2 `api.walkable` / `api.canStep` / `api.canReach`, and walk arrival.
//!
//! The isolate caches the last posted [`ReachQueryView`]. Helpers read it;
//! JS does not re-implement bit math or arrival.

use crate::runtime::v8_runtime::Runtime;
use api::query::{ReachQueryView, SceneReachOptions};
use api::snapshot::WorldTile;
use std::cell::RefCell;

use crate::wire::{Reach, Snapshot};

const PENDING: &str = "__pending__";

struct CachedReach {
    stamp: Option<crate::scene::observed::Stamp>,
    view: ReachQueryView,
}

thread_local! {
    static REACH: RefCell<CachedReach> = RefCell::new(CachedReach {
        stamp: None,
        view: ReachQueryView::unavailable(),
    });
}

/// Refresh the cached view when [`crate::scene::observed::Lens::reach_stamp`] moves.
/// An omitted delta keeps the last stamp and the last view.
pub(crate) fn apply(snap: &Snapshot<'_>) {
    let stamp = crate::scene::observed::with(|scene| scene.latest().reach_stamp());
    REACH.with(|slot| {
        let mut cached = slot.borrow_mut();
        if cached.stamp == stamp {
            return;
        }
        cached.stamp = stamp;
        cached.view = match snap.reach() {
            Some(r) => view_from_reader(r),
            None => ReachQueryView::unavailable(),
        };
    });
}

pub(crate) fn on_reset() {
    REACH.with(|slot| {
        *slot.borrow_mut() = CachedReach {
            stamp: None,
            view: ReachQueryView::unavailable(),
        };
    });
}

/// Test-only: install a packed reach view without a snapshot stamp.
/// `observed::post` does not call [`apply`], so this stays until [`on_reset`].
#[cfg(test)]
pub(crate) fn set_view_for_tests(view: ReachQueryView) {
    REACH.with(|slot| slot.borrow_mut().view = view);
}

/// Read the posted reach view (Rust helpers and machine families).
pub(crate) fn with_view<R>(f: impl FnOnce(&ReachQueryView) -> R) -> R {
    REACH.with(|slot| f(&slot.borrow().view))
}

/// The last posted player tile (the tile walk arrival is measured from).
pub(crate) fn posted_here() -> Option<WorldTile> {
    crate::scene::observed::with(|scene| {
        scene.latest().here().map(|here| WorldTile {
            x: here.x,
            z: here.z,
            level: here.level,
        })
    })
}

/// Shared `isArrived` ([`api::query::is_arrived`]) from the last posted
/// player tile over the cached reach view. Legacy/compat walks carry no loc
/// identity, so this stays anchor-based; native Walk selects tile or explicit
/// loc arrival from its request. No posted tile is not arrived.
pub(crate) fn arrived(dest: WorldTile, radius: i32) -> bool {
    let Some(here) = posted_here() else {
        return false;
    };
    with_view(|view| api::query::is_arrived(here, dest, radius, || view))
}

/// [`arrived`] for a caller's JS numbers, with frozen `isArrived`'s
/// comparisons (`arrival.ts`, `Reachability.ts`, `ClientAdapter.toLocal` /
/// `collisionFlags`):
/// - `me.level !== dest.level` is not arrived;
/// - `dist > radius` is not arrived, so a NaN radius or coordinate passes on
///   (`NaN > r` is false); `dist === 0` arrives;
/// - an on-grid dest takes the reach probes ([`api::query::is_arrived`]);
/// - an off-grid dest (fractional or NaN `x`/`z`): with no scene, or outside
///   the scene window, `toLocal` is `null` and the dest is unprobeable, so
///   it arrives; inside (NaN fails every bound check, so it is inside),
///   `collisionFlags` reads `undefined`, which frozen `walkable` takes as
///   walkable and unreached, so it does not.
pub(crate) fn arrived_at(x: f64, z: f64, level: f64, radius: f64) -> bool {
    let Some(here) = posted_here() else {
        return false;
    };
    if f64::from(here.level) != level {
        return false;
    }
    // JS `Math.max(Math.abs(dx), Math.abs(dz))`: NaN in, NaN out.
    let (dx, dz) = ((f64::from(here.x) - x).abs(), (f64::from(here.z) - z).abs());
    let dist = if dx.is_nan() || dz.is_nan() {
        f64::NAN
    } else {
        dx.max(dz)
    };
    if dist > radius {
        return false;
    }
    if dist == 0.0 {
        return true;
    }
    let on_grid = |n: f64| n.fract() == 0.0 && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX);
    if on_grid(x) && on_grid(z) {
        let dest = WorldTile {
            x: x as i32,
            z: z as i32,
            level: here.level,
        };
        // Preserve the requested integer goal region for the shared reach
        // budget. NaN keeps the comparison-only fallback; fractional radii
        // cover the same integer tiles as their floor.
        let bound = if radius.is_nan() {
            dist as i32
        } else {
            radius.floor() as i32
        };
        return with_view(|view| api::query::is_arrived(here, dest, bound, || view));
    }
    with_view(|view| {
        if !view.available {
            return true;
        }
        let lx = x - f64::from(view.base_x);
        let lz = z - f64::from(view.base_z);
        lx < 0.0 || lz < 0.0 || lx >= f64::from(view.width) || lz >= f64::from(view.height)
    })
}

fn view_from_reader(r: Reach<'_>) -> ReachQueryView {
    ReachQueryView {
        available: r.available(),
        base_x: r.base_x(),
        base_z: r.base_z(),
        level: r.level(),
        width: r.width(),
        height: r.height(),
        walkable: r.walkable().map(|v| v.iter().collect()).unwrap_or_default(),
        reachable: r
            .reachable()
            .map(|v| v.iter().collect())
            .unwrap_or_default(),
        reachable_adj: r
            .reachable_adj()
            .map(|v| v.iter().collect())
            .unwrap_or_default(),
        exact_rank: r
            .exact_rank()
            .map(|v| v.iter().collect())
            .unwrap_or_default(),
        adjacent_rank: r
            .adjacent_rank()
            .map(|v| v.iter().collect())
            .unwrap_or_default(),
        step: r.step().map(|v| v.iter().collect()).unwrap_or_default(),
        canlight: r.canlight().map(|v| v.iter().collect()).unwrap_or_default(),
    }
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, "__rs2b0t_reach").ok_or_else(|| "reach name".to_string())?;
    let func = v8::Function::new(scope, reach_callback).ok_or_else(|| "reach fn".to_string())?;
    global
        .set(scope, name.into(), func.into())
        .ok_or_else(|| "reach set".to_string())?;
    Ok(())
}

fn reach_callback(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    match run_reach(scope, &args) {
        Ok(value) => rv.set(value),
        Err(err) if err == PENDING => {}
        Err(err) => match helper_err(scope, &err) {
            Ok(value) => rv.set(value),
            Err(_) => rv.set(v8::null(scope).into()),
        },
    }
}

fn run_reach<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let kind = js_to_string(scope, args.get(0))?;
    match kind.as_str() {
        "walkable" => v1_walkable(scope, args.get(1)),
        "probeable" => v1_probeable(scope, args.get(1)),
        "canStep" => v1_can_step(scope, args.get(1), args.get(2)),
        "canReach" => v1_can_reach(scope, args.get(1), args.get(2)),
        "routeProbe" => v1_route_probe(scope, args.get(1), args.get(2)),
        "arrivalProbe" => v1_arrival_probe(scope),
        "v2-walkable" => v2_walkable(scope, args.get(1)),
        "v2-canStep" => v2_can_step(scope, args.get(1)),
        "v2-canReach" => v2_can_reach(scope, args.get(1)),
        "arrived" => v1_arrived(scope, args.get(1), args.get(2)),
        _ => Err("invalid-args".into()),
    }
}

fn v1_probeable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(tile) = tile_or_none(scope, tile)? else {
        return bool_val(scope, false);
    };
    bool_val(scope, with_view(|view| view.probeable(tile)))
}

fn v1_walkable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(tile) = tile_or_none(scope, tile)? else {
        return bool_val(scope, false);
    };
    bool_val(scope, with_view(|view| view.walkable(tile)))
}

fn v1_can_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    from: v8::Local<v8::Value>,
    to: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(from) = tile_or_none(scope, from)? else {
        return bool_val(scope, false);
    };
    let Some(to) = tile_or_none(scope, to)? else {
        return bool_val(scope, false);
    };
    bool_val(scope, with_view(|view| view.can_step(from, to)))
}

fn v1_can_reach<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile: v8::Local<v8::Value>,
    opts: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(tile) = tile_or_none(scope, tile)? else {
        return bool_val(scope, false);
    };
    let Some(options) = v1_reach_options(scope, opts)? else {
        return bool_val(scope, false);
    };
    bool_val(scope, with_view(|view| view.can_reach(tile, &options)))
}

fn v1_route_probe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    start: v8::Local<v8::Value>,
    max_steps: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let mut data = v8::undefined(scope).into();
    if let Some(start) = tile_or_none(scope, start)? {
        let max_steps = to_number(scope, Some(max_steps)) as usize;
        if let Some((bits, frame)) = with_view(|view| {
            let bits = view.route_probe(start, max_steps);
            (!bits.is_empty()).then_some((
                bits,
                [
                    view.base_x,
                    view.base_z,
                    view.width,
                    view.height,
                    view.level,
                ],
            ))
        }) {
            let store = v8::ArrayBuffer::new_backing_store_from_vec(bits).make_shared();
            let bits = v8::ArrayBuffer::with_backing_store(scope, &store);
            let [x, z, width, height, level] = frame.map(|n| v8::Integer::new(scope, n).into());
            data = v8::Array::new_with_elements(scope, &[bits.into(), x, z, width, height, level])
                .into();
        }
    }
    v8::Function::builder(route_predicate)
        .data(data)
        .length(1)
        .build(scope)
        .map(Into::into)
        .ok_or_else(|| "route probe function".to_string())
}

fn route_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(tile) = tile_or_none(scope, args.get(0)) else {
        return;
    };
    let matched = (|| {
        let tile = tile?;
        let data = v8::Local::<v8::Array>::try_from(args.data()).ok()?;
        let bits = v8::Local::<v8::ArrayBuffer>::try_from(data.get_index(scope, 0)?).ok()?;
        let read = |index| data.get_index(scope, index)?.int32_value(scope);
        let (lx, lz) = (tile.x.checked_sub(read(1)?)?, tile.z.checked_sub(read(2)?)?);
        let (width, height, level) = (read(3)?, read(4)?, read(5)?);
        if tile.level != level || lx < 0 || lz < 0 || lx >= width || lz >= height {
            return None;
        }
        let i = lx as usize * height as usize + lz as usize;
        let store = bits.get_backing_store();
        store
            .get(i / 8)
            .map(|word| word.get() & (1 << (i % 8)) != 0)
    })();
    rv.set(v8::Boolean::new(scope, matched.unwrap_or(false)).into());
}

const ARRIVAL_MAX_STEPS: u32 = 512;

fn v1_arrival_probe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let result = v8::Object::new(scope);
    for (operation, name) in ["canReach", "walkable", "canReachAdjacent", "probeable"]
        .into_iter()
        .enumerate()
    {
        let key = v8::String::new(scope, name).ok_or_else(|| "arrival probe key".to_string())?;
        let mode = v8::Integer::new_from_unsigned(scope, operation as u32);
        let check = v8::Function::builder(arrival_predicate)
            .data(mode.into())
            .length(1)
            .build(scope)
            .ok_or_else(|| "arrival probe function".to_string())?;
        result
            .create_data_property(scope, key.into(), check.into())
            .ok_or_else(|| "arrival probe property".to_string())?;
    }
    Ok(result.into())
}

fn arrival_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(tile) = tile_or_none(scope, args.get(0)) else {
        return;
    };
    let operation = args.data().uint32_value(scope);
    let matched = tile.is_some_and(|tile| {
        with_view(|view| match operation {
            Some(0 | 2) => view.can_reach(
                tile,
                &SceneReachOptions {
                    max_steps: Some(ARRIVAL_MAX_STEPS),
                    adjacent_ok: operation == Some(2),
                },
            ),
            Some(1) => view.walkable(tile),
            Some(3) => view.probeable(tile),
            _ => false,
        })
    });
    rv.set(v8::Boolean::new(scope, matched).into());
}

/// `__rs2b0t_reach('arrived', dest, radius)`: [`arrived_at`] over JS
/// `ToNumber` of `dest.x`, `dest.z` and `radius`, and a numeric
/// `dest.level` (absent: 0; any other type is never equal).
/// A missing dest is not arrived.
fn v1_arrived<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dest: v8::Local<v8::Value>,
    radius: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if dest.is_null_or_undefined() || !dest.is_object() {
        return bool_val(scope, false);
    }
    let x = optional_field(scope, dest, "x")?;
    let z = optional_field(scope, dest, "z")?;
    let level = optional_field(scope, dest, "level")?;
    let x = to_number(scope, x);
    let z = to_number(scope, z);
    // `me.level !== dest.level` is strict: only a number can be equal. An
    // absent level is the shim's `?? 0`.
    let level = match level {
        Some(level) if !level.is_null_or_undefined() => {
            if level.is_number() {
                level.number_value(scope).unwrap_or(f64::NAN)
            } else {
                f64::NAN
            }
        }
        _ => 0.0,
    };
    let radius = to_number(scope, Some(radius));
    bool_val(scope, arrived_at(x, z, level, radius))
}

/// JS `ToNumber` (`undefined` → NaN, `null` → 0); a failed read is NaN.
fn to_number(scope: &mut v8::PinScope, value: Option<v8::Local<v8::Value>>) -> f64 {
    value
        .and_then(|value| value.number_value(scope))
        .unwrap_or(f64::NAN)
}

fn v2_walkable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let tile = v2_tile_arg(scope, input, "tile")?;
    match with_view(|view| {
        if !view.available {
            None
        } else {
            Some(ReachQueryView::bit_at(
                &view.walkable,
                view.width,
                view.height,
                view.base_x,
                view.base_z,
                view.level,
                tile,
            ))
        }
    }) {
        None => helper_err(scope, "missing-observation"),
        Some(hit) => helper_ok_bool(scope, hit),
    }
}

fn v2_can_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !input.is_object() || input.is_null() || input.is_undefined() {
        return helper_err(scope, "invalid-args");
    }
    let from_v = field(scope, input, "from")?;
    let from = required_tile(scope, from_v)?;
    let to_v = field(scope, input, "to")?;
    let to = required_tile(scope, to_v)?;
    match with_view(|view| {
        if !view.available {
            None
        } else {
            Some(view.can_step(from, to))
        }
    }) {
        None => helper_err(scope, "missing-observation"),
        Some(hit) => helper_ok_bool(scope, hit),
    }
}

fn v2_can_reach<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let tile = v2_tile_arg(scope, input, "tile")?;
    let options = v2_reach_options(scope, input)?;
    match with_view(|view| {
        if !view.available {
            None
        } else {
            Some(view.can_reach(tile, &options))
        }
    }) {
        None => helper_err(scope, "missing-observation"),
        Some(hit) => helper_ok_bool(scope, hit),
    }
}

fn v2_tile_arg(
    scope: &mut v8::PinScope,
    input: v8::Local<v8::Value>,
    name: &str,
) -> Result<WorldTile, String> {
    if !input.is_object() || input.is_null() || input.is_undefined() {
        return Err("invalid-args".into());
    }
    let tile = field(scope, input, name)?;
    if tile.is_undefined() {
        required_tile(scope, input)
    } else {
        required_tile(scope, tile)
    }
}

fn v1_reach_options(
    scope: &mut v8::PinScope,
    opts: v8::Local<v8::Value>,
) -> Result<Option<SceneReachOptions>, String> {
    if opts.is_null() || opts.is_undefined() {
        return Ok(Some(SceneReachOptions {
            max_steps: Some(400),
            adjacent_ok: false,
        }));
    }
    if !opts.is_object() {
        return Ok(None);
    }
    let adjacent_ok = match optional_field(scope, opts, "adjacentOk")? {
        None => false,
        Some(v) if v.is_undefined() => false,
        Some(v) => v.boolean_value(scope),
    };
    let max_steps = match optional_field(scope, opts, "maxSteps")? {
        None => Some(400),
        Some(v) if v.is_undefined() => Some(400),
        Some(v) => match optional_u32(scope, v)? {
            Some(n) => Some(n),
            None => return Ok(None),
        },
    };
    Ok(Some(SceneReachOptions {
        max_steps,
        adjacent_ok,
    }))
}

fn v2_reach_options(
    scope: &mut v8::PinScope,
    input: v8::Local<v8::Value>,
) -> Result<SceneReachOptions, String> {
    let adjacent_ok = match optional_field(scope, input, "adjacentOk")? {
        None => false,
        Some(v) if v.is_undefined() => false,
        Some(v) => v.boolean_value(scope),
    };
    let max_steps = match optional_field(scope, input, "maxSteps")? {
        None => Some(400),
        Some(v) if v.is_undefined() => Some(400),
        Some(v) => Some(required_u32(scope, v)?),
    };
    Ok(SceneReachOptions {
        max_steps,
        adjacent_ok,
    })
}

fn required_tile(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<WorldTile, String> {
    tile_or_none(scope, value)?.ok_or_else(|| "invalid-args".to_string())
}

fn tile_or_none(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Option<WorldTile>, String> {
    if value.is_null() || value.is_undefined() || !value.is_object() {
        return Ok(None);
    }
    let x = match required_i32_field(scope, value, "x") {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let z = match required_i32_field(scope, value, "z") {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let level = match optional_field(scope, value, "level")? {
        None => 0,
        Some(v) if v.is_null() || v.is_undefined() => 0,
        Some(v) => match required_i32(scope, v) {
            Ok(n) => n,
            Err(_) => return Ok(None),
        },
    };
    Ok(Some(WorldTile { x, z, level }))
}

fn optional_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<v8::Value>,
    name: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let obj = value
        .to_object(scope)
        .ok_or_else(|| "invalid-args".to_string())?;
    let key = v8::String::new(scope, name).ok_or_else(|| "string".to_string())?;
    Ok(obj.get(scope, key.into()))
}

fn field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<v8::Value>,
    name: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    optional_field(scope, value, name)?.ok_or_else(|| PENDING.to_string())
}

fn required_i32_field(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    name: &str,
) -> Result<i32, String> {
    let v = field(scope, value, name)?;
    required_i32(scope, v)
}

fn required_i32(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Result<i32, String> {
    if !value.is_number() {
        return Err("invalid-args".into());
    }
    let n = value
        .number_value(scope)
        .ok_or_else(|| PENDING.to_string())?;
    if !n.is_finite() || n.fract() != 0.0 {
        return Err("invalid-args".into());
    }
    if n < (i32::MIN as f64) || n > (i32::MAX as f64) {
        return Err("invalid-args".into());
    }
    Ok(n as i32)
}

fn optional_u32(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Option<u32>, String> {
    if !value.is_number() {
        return Ok(None);
    }
    let n = value
        .number_value(scope)
        .ok_or_else(|| PENDING.to_string())?;
    if !n.is_finite() || n.fract() != 0.0 || n < 0.0 || n > (u32::MAX as f64) {
        return Ok(None);
    }
    Ok(Some(n as u32))
}

fn required_u32(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Result<u32, String> {
    optional_u32(scope, value)?.ok_or_else(|| "invalid-args".to_string())
}

fn js_to_string(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Result<String, String> {
    match value.to_string(scope) {
        Some(s) => Ok(s.to_rust_string_lossy(scope)),
        None => Err(PENDING.into()),
    }
}

fn helper_ok_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: bool,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = v8::Object::new(scope);
    let ok = v8::Boolean::new(scope, true);
    set_key(scope, obj, "ok", ok.into());
    let value = v8::Boolean::new(scope, value);
    set_key(scope, obj, "value", value.into());
    Ok(obj.into())
}

fn helper_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    error: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = v8::Object::new(scope);
    let ok = v8::Boolean::new(scope, false);
    set_key(scope, obj, "ok", ok.into());
    let msg = v8::String::new(scope, error).ok_or_else(|| "string".to_string())?;
    set_key(scope, obj, "error", msg.into());
    Ok(obj.into())
}

fn bool_val<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: bool,
) -> Result<v8::Local<'s, v8::Value>, String> {
    Ok(v8::Boolean::new(scope, value).into())
}

fn set_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) {
    if let Some(k) = v8::String::new(scope, key) {
        obj.set(scope, k.into(), value);
    }
}
