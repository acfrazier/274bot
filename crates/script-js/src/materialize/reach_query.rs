//! Typed marshalling for `Reachability.{walkable,canReach,canStep}`,
//! v2 `api.walkable` / `api.canStep` / `api.canReach`, and walk arrival.
//!
//! The isolate caches the last posted [`ReachQueryView`]. Helpers read it;
//! JS does not re-implement bit math or arrival.

pub(crate) mod js_envelope;

use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use api::query::{ReachQueryView, SceneReachOptions};
use api::snapshot::WorldTile;
use std::cell::RefCell;

mod probes;
use crate::wire::{Reach, Snapshot};
use js_envelope::{
    bool_val, field, helper_err, helper_ok_bool, into_js, js_to_string, required_i32,
    required_i32_field, EnvelopeError, EnvelopeResult,
};
use probes::{v1_arrival_probe, v1_route_probe};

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

/// Read the posted reach view (Rust helpers and machine families).
pub(crate) fn with_view<R>(f: impl FnOnce(&ReachQueryView) -> R) -> R {
    REACH.with(|slot| f(&slot.borrow().view))
}

/// The last posted player tile (the tile walk arrival is measured from).
pub(crate) fn posted_here() -> Option<WorldTile> {
    crate::scene::observed::with(|scene| scene.latest().here()).map(|here| WorldTile {
        x: here.x,
        z: here.z,
        level: here.level,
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
    with_view(|view| is_arrived_over(here, dest, radius, view))
}

/// [`api::query::is_arrived`] over the cached reach `view`.
fn is_arrived_over(here: WorldTile, dest: WorldTile, radius: i32, view: &ReachQueryView) -> bool {
    api::query::is_arrived(here, dest, radius, || view)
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
        let bound = if radius.is_nan() {
            dist as i32
        } else {
            radius.floor() as i32
        };
        return with_view(|view| is_arrived_over(here, dest, bound, view));
    }
    with_view(|view| off_grid_arrived(view, x, z))
}

/// The off-grid case of [`arrived_at`] over the cached view: unavailable or
/// outside the scene window is unprobeable, so arrived; inside it is not.
fn off_grid_arrived(view: &ReachQueryView, x: f64, z: f64) -> bool {
    if !view.available {
        return true;
    }
    let lx = x - f64::from(view.base_x);
    let lz = z - f64::from(view.base_z);
    lx < 0.0 || lz < 0.0 || lx >= f64::from(view.width) || lz >= f64::from(view.height)
}

fn view_from_reader(r: Reach<'_>) -> ReachQueryView {
    let (walkable, reachable, reachable_adj) = view_masks(&r);
    let (exact_rank, adjacent_rank) = view_ranks(&r);
    ReachQueryView {
        available: r.available(),
        base_x: r.base_x(),
        base_z: r.base_z(),
        level: r.level(),
        width: r.width(),
        height: r.height(),
        walkable,
        reachable,
        reachable_adj,
        exact_rank,
        adjacent_rank,
        step: r.step().map(|v| v.iter().collect()).unwrap_or_default(),
        canlight: r.canlight().map(|v| v.iter().collect()).unwrap_or_default(),
    }
}

/// The walkable, reachable and adjacent-reachable masks of a posted reach
/// view; an absent column is empty.
fn view_masks(r: &Reach<'_>) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    (
        r.walkable().map(|v| v.iter().collect()).unwrap_or_default(),
        r.reachable()
            .map(|v| v.iter().collect())
            .unwrap_or_default(),
        r.reachable_adj()
            .map(|v| v.iter().collect())
            .unwrap_or_default(),
    )
}

/// The exact and adjacent dequeue-rank columns of a posted reach view.
fn view_ranks(r: &Reach<'_>) -> (Vec<u16>, Vec<u16>) {
    (
        r.exact_rank()
            .map(|v| v.iter().collect())
            .unwrap_or_default(),
        r.adjacent_rank()
            .map(|v| v.iter().collect())
            .unwrap_or_default(),
    )
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_reach", reach_callback)
}

fn reach_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let result = run_reach(scope, &args);
    into_js(scope, result)
}

fn run_reach<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> EnvelopeResult<'js, Val<'js>> {
    let kind = js_to_string(scope, &args.get(scope, 0))?;
    let input = args.get(scope, 1);
    match kind.as_str() {
        "v2-walkable" => v2_walkable(scope, &input),
        "v2-canStep" => v2_can_step(scope, &input),
        "v2-canReach" => v2_can_reach(scope, &input),
        _ => v1_reach(scope, &kind, args),
    }
}

/// The v1 operations, named by their `kind` string.
fn v1_reach<'js>(
    scope: &Scope<'js>,
    kind: &str,
    args: &CallArgs<'js>,
) -> EnvelopeResult<'js, Val<'js>> {
    let (first, second) = (args.get(scope, 1), args.get(scope, 2));
    match kind {
        "walkable" => v1_walkable(scope, &first),
        "probeable" => v1_probeable(scope, &first),
        "canStep" => v1_can_step(scope, &first, &second),
        "canReach" => v1_can_reach(scope, &first, &second),
        "routeProbe" => Ok(v1_route_probe(scope, &first, &second)?),
        "arrivalProbe" => Ok(v1_arrival_probe(scope)?),
        "arrived" => v1_arrived(scope, &first, &second),
        _ => Err(EnvelopeError::invalid_args()),
    }
}

fn v1_probeable<'js>(scope: &Scope<'js>, tile: &Val<'js>) -> EnvelopeResult<'js, Val<'js>> {
    let Some(tile) = tile_or_none(scope, tile)? else {
        return bool_val(scope, false);
    };
    bool_val(scope, with_view(|view| view.probeable(tile)))
}

fn v1_walkable<'js>(scope: &Scope<'js>, tile: &Val<'js>) -> EnvelopeResult<'js, Val<'js>> {
    let Some(tile) = tile_or_none(scope, tile)? else {
        return bool_val(scope, false);
    };
    bool_val(scope, with_view(|view| view.walkable(tile)))
}

fn v1_can_step<'js>(
    scope: &Scope<'js>,
    from: &Val<'js>,
    to: &Val<'js>,
) -> EnvelopeResult<'js, Val<'js>> {
    let Some(from) = tile_or_none(scope, from)? else {
        return bool_val(scope, false);
    };
    let Some(to) = tile_or_none(scope, to)? else {
        return bool_val(scope, false);
    };
    bool_val(scope, with_view(|view| view.can_step(from, to)))
}

fn v1_can_reach<'js>(
    scope: &Scope<'js>,
    tile: &Val<'js>,
    opts: &Val<'js>,
) -> EnvelopeResult<'js, Val<'js>> {
    let Some(tile) = tile_or_none(scope, tile)? else {
        return bool_val(scope, false);
    };
    let Some(options) = v1_reach_options(scope, opts)? else {
        return bool_val(scope, false);
    };
    bool_val(scope, with_view(|view| view.can_reach(tile, &options)))
}

/// `__rs2b0t_reach('arrived', dest, radius)`: [`arrived_at`] over JS
/// `ToNumber` of `dest.x`, `dest.z` and `radius`, and a numeric
/// `dest.level` (absent: 0; any other type is never equal).
/// A missing dest is not arrived.
fn v1_arrived<'js>(
    scope: &Scope<'js>,
    dest: &Val<'js>,
    radius: &Val<'js>,
) -> EnvelopeResult<'js, Val<'js>> {
    if !dest.is_object() {
        return bool_val(scope, false);
    }
    let x = field(scope, dest, "x")?;
    let z = field(scope, dest, "z")?;
    let level = field(scope, dest, "level")?;
    let x = to_number(scope, &x)?;
    let z = to_number(scope, &z)?;
    let level = if level.is_null_or_undefined() {
        0.0
    } else if level.is_number() {
        to_number(scope, &level)?
    } else {
        f64::NAN
    };
    let radius = to_number(scope, radius)?;
    bool_val(scope, arrived_at(x, z, level, radius))
}

/// JS `ToNumber` (`undefined` → NaN, `null` → 0).
fn to_number<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, f64> {
    cb::number(scope, value)
}

/// The `{ ok, value }` envelope of a view query, or `missing-observation`
/// while no observation is posted.
fn observed_bool<'js>(
    scope: &Scope<'js>,
    query: impl FnOnce(&ReachQueryView) -> bool,
) -> EnvelopeResult<'js, Val<'js>> {
    match with_view(|view| view.available.then(|| query(view))) {
        None => helper_err(scope, "missing-observation"),
        Some(hit) => helper_ok_bool(scope, hit),
    }
}

fn v2_walkable<'js>(scope: &Scope<'js>, input: &Val<'js>) -> EnvelopeResult<'js, Val<'js>> {
    let tile = v2_tile_arg(scope, input, "tile")?;
    observed_bool(scope, |view| {
        ReachQueryView::bit_at(&view.walkable, view.window(), tile)
    })
}

fn v2_can_step<'js>(scope: &Scope<'js>, input: &Val<'js>) -> EnvelopeResult<'js, Val<'js>> {
    if !input.is_object() {
        return helper_err(scope, "invalid-args");
    }
    let from_v = field(scope, input, "from")?;
    let from = required_tile(scope, &from_v)?;
    let to_v = field(scope, input, "to")?;
    let to = required_tile(scope, &to_v)?;
    observed_bool(scope, |view| view.can_step(from, to))
}

fn v2_can_reach<'js>(scope: &Scope<'js>, input: &Val<'js>) -> EnvelopeResult<'js, Val<'js>> {
    let tile = v2_tile_arg(scope, input, "tile")?;
    let options = v2_reach_options(scope, input)?;
    observed_bool(scope, |view| view.can_reach(tile, &options))
}

fn v2_tile_arg<'js>(
    scope: &Scope<'js>,
    input: &Val<'js>,
    name: &str,
) -> EnvelopeResult<'js, WorldTile> {
    if !input.is_object() {
        return Err(EnvelopeError::invalid_args());
    }
    let tile = field(scope, input, name)?;
    if tile.is_undefined() {
        required_tile(scope, input)
    } else {
        required_tile(scope, &tile)
    }
}

fn v1_reach_options<'js>(
    scope: &Scope<'js>,
    opts: &Val<'js>,
) -> JsResult<'js, Option<SceneReachOptions>> {
    if opts.is_null_or_undefined() {
        return Ok(Some(SceneReachOptions {
            max_steps: Some(400),
            adjacent_ok: false,
        }));
    }
    if !opts.is_object() {
        return Ok(None);
    }
    let adjacent_ok = cb::truthy(&field_or_throw(scope, opts, "adjacentOk")?);
    let max_steps = field_or_throw(scope, opts, "maxSteps")?;
    let max_steps = if max_steps.is_undefined() {
        Some(400)
    } else {
        match optional_u32(scope, &max_steps)? {
            Some(n) => Some(n),
            None => return Ok(None),
        }
    };
    Ok(Some(SceneReachOptions {
        max_steps,
        adjacent_ok,
    }))
}

fn v2_reach_options<'js>(
    scope: &Scope<'js>,
    input: &Val<'js>,
) -> EnvelopeResult<'js, SceneReachOptions> {
    let adjacent_ok = cb::truthy(&field_or_throw(scope, input, "adjacentOk")?);
    let max_steps = field_or_throw(scope, input, "maxSteps")?;
    let max_steps = if max_steps.is_undefined() {
        Some(400)
    } else {
        Some(required_u32(scope, &max_steps)?)
    };
    Ok(SceneReachOptions {
        max_steps,
        adjacent_ok,
    })
}

fn required_tile<'js>(scope: &Scope<'js>, value: &Val<'js>) -> EnvelopeResult<'js, WorldTile> {
    tile_or_none(scope, value)?.ok_or_else(EnvelopeError::invalid_args)
}

/// A field read where only a JS throw (never `invalid-args`) can fail: `value`
/// is already known to be an object.
fn field_or_throw<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    name: &str,
) -> JsResult<'js, Val<'js>> {
    scope.to_object(value)?.get(scope, name)
}

/// A reader result as `None` when the value is unusable; a JS throw still fails.
fn usable<'js, T>(read: EnvelopeResult<'js, T>) -> JsResult<'js, Option<T>> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(EnvelopeError::Message(_)) => Ok(None),
        Err(EnvelopeError::Throw(throw)) => Err(throw),
    }
}

fn tile_or_none<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, Option<WorldTile>> {
    if !value.is_object() {
        return Ok(None);
    }
    let Some(x) = usable(required_i32_field(scope, value, "x"))? else {
        return Ok(None);
    };
    let Some(z) = usable(required_i32_field(scope, value, "z"))? else {
        return Ok(None);
    };
    let level = field_or_throw(scope, value, "level")?;
    let level = if level.is_null_or_undefined() {
        0
    } else {
        let Some(level) = usable(required_i32(scope, &level))? else {
            return Ok(None);
        };
        level
    };
    Ok(Some(WorldTile { x, z, level }))
}

fn optional_u32<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, Option<u32>> {
    if !value.is_number() {
        return Ok(None);
    }
    let n = to_number(scope, value)?;
    if !n.is_finite() || n.fract() != 0.0 || n < 0.0 || n > (u32::MAX as f64) {
        return Ok(None);
    }
    Ok(Some(n as u32))
}

fn required_u32<'js>(scope: &Scope<'js>, value: &Val<'js>) -> EnvelopeResult<'js, u32> {
    optional_u32(scope, value)?.ok_or_else(EnvelopeError::invalid_args)
}
