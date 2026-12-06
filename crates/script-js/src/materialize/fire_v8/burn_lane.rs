//! Burn-lane search and lane walks for `findBurnLane` and `runInDir`: the
//! candidate lanes around a plot, the lane walk over the posted scene, and the
//! `NoLightTiles`-free tile keys they report.

use crate::compat::economy_host::scene_lens;
use crate::materialize::callback_v8::{
    self as cb, get, not_impl, number, Callback, Flow, ForOf, JsResult, Poll,
};
use script::economy::fire::lanes::{self, LaneQuery};
use std::collections::HashSet;

pub(super) struct RunArgs<'s> {
    pub(super) from: v8::Local<'s, v8::Value>,
    pub(super) plot: v8::Local<'s, v8::Value>,
    pub(super) dir: v8::Local<'s, v8::Value>,
    pub(super) occupied: v8::Local<'s, v8::Value>,
    pub(super) walkable: Callback<'s>,
    pub(super) can_step: Callback<'s>,
    pub(super) cap: v8::Local<'s, v8::Value>,
}
pub(super) struct FindBurnLaneArgs<'s> {
    pub(super) tile_ctor: v8::Local<'s, v8::Value>,
    pub(super) plot: v8::Local<'s, v8::Value>,
    pub(super) here: v8::Local<'s, v8::Value>,
    pub(super) occupied: v8::Local<'s, v8::Value>,
    pub(super) want: v8::Local<'s, v8::Value>,
    pub(super) walkable: v8::Local<'s, v8::Value>,
    pub(super) can_step: v8::Local<'s, v8::Value>,
    pub(super) directions: v8::Local<'s, v8::Value>,
}

struct BurnLaneContext<'s> {
    tile_ctor: v8::Local<'s, v8::Value>,
    plot: v8::Local<'s, v8::Value>,
    here: v8::Local<'s, v8::Value>,
    occupied: v8::Local<'s, v8::Value>,
    need: f64,
    walkable: Callback<'s>,
    can_step: Callback<'s>,
}

/// Frozen `runInDir`:
///
/// ```text
/// let n = 0; let cur = from;
/// while (n < cap) {
///     if (!inFirePlot(cur, plot) || occupied.has(tileKey(cur)) || !walkable(cur)) break;
///     n++;
///     const next = { x: cur.x + dir.dx, z: cur.z + dir.dz, level: cur.level };
///     if (!canStep(cur, next)) break;
///     cur = next;
/// }
/// return n;
/// ```
pub(super) fn run_in_dir<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    a: RunArgs<'s>,
) -> JsResult<'s, f64> {
    let mut n = 0.0;
    let mut cur = a.from;
    let poll = Poll::default();
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = lane_iteration(scope, &a, &poll, cur, &mut n);
        match cb::iteration(scope, flow)? {
            Flow::Continue(Some(next)) => cur = next,
            _ => break,
        }
    }
    Ok(n)
}
pub(super) fn find_burn_lane<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: FindBurnLaneArgs<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let need = burn_lane_need(scope, args.want)?;
    if args.walkable.is_null_or_undefined() && args.can_step.is_null_or_undefined() {
        return find_burn_lane_from_snapshot(scope, args, need);
    }
    let context = BurnLaneContext {
        tile_ctor: args.tile_ctor,
        plot: args.plot,
        here: args.here,
        occupied: args.occupied,
        need,
        walkable: Callback::plain(scope, args.walkable, "walkable"),
        can_step: Callback::plain(scope, args.can_step, "canStep"),
    };
    let directions = ForOf::open(scope, args.directions, "dirs")?;
    let mut best = None;

    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = find_burn_lane_iteration(scope, &directions, &context, best);
        match cb::iteration(scope, flow)? {
            Flow::Continue(next) => best = next,
            Flow::Break(next) => {
                best = next;
                break;
            }
        }
    }

    let Some(best) = best else {
        return Ok(v8::null(scope).into());
    };
    let start = get(scope, best, "start")?;
    let run = get(scope, best, "run")?;
    let dir = get(scope, best, "dir")?;
    cb::object(scope, &[("start", start), ("run", run), ("dir", dir)])
}
fn find_burn_lane_from_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: FindBurnLaneArgs<'s>,
    need: f64,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if args.plot.is_null_or_undefined() {
        return Err(not_impl(scope, "Firemaking.findBurnLane"));
    }
    let plot = snapshot_plot(scope, args.plot)?;
    let here = snapshot_tile(scope, args.here)?;
    let refused = snapshot_occupied(scope, args.occupied)?;
    let directions = snapshot_directions(scope, args.directions)?;
    let query = LaneQuery {
        plot,
        here,
        refused: &refused,
        want: need as i32,
        directions: &directions,
    };
    let selected = scene_lens(|scene| lanes::find_burn_lane(scene.since_login(), &query));
    let Some(selected) = selected.map_err(|reason| not_impl(scope, reason))? else {
        return Ok(v8::null(scope).into());
    };

    let x = cb::num(scope, f64::from(selected.start.x));
    let z = cb::num(scope, f64::from(selected.start.z));
    let level = cb::num(scope, f64::from(selected.start.level));
    let start = cb::construct(scope, args.tile_ctor, &[x, z, level], "Tile")?;
    let run = cb::num(scope, f64::from(selected.run));
    let dx = cb::num(scope, f64::from(selected.direction.0));
    let dz = cb::num(scope, f64::from(selected.direction.1));
    let dir = cb::object(scope, &[("dx", dx), ("dz", dz)])?;
    cb::object(scope, &[("start", start), ("run", run), ("dir", dir)])
}

fn snapshot_plot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plot: v8::Local<'s, v8::Value>,
) -> JsResult<'s, lanes::Plot> {
    let x0 = get(scope, plot, "x0")?;
    let x0 = integer_coordinate(scope, x0)?;
    let x1 = get(scope, plot, "x1")?;
    let x1 = integer_coordinate(scope, x1)?;
    let z0 = get(scope, plot, "z0")?;
    let z0 = integer_coordinate(scope, z0)?;
    let z1 = get(scope, plot, "z1")?;
    let z1 = integer_coordinate(scope, z1)?;
    let bank = get(scope, plot, "bank")?;
    let level = get(scope, bank, "level")?;
    let level = if level.is_null_or_undefined() {
        0
    } else {
        integer_coordinate(scope, level)?
    };
    Ok(lanes::Plot {
        x0,
        x1,
        z0,
        z1,
        level,
    })
}

fn snapshot_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<api::snapshot::WorldTile>> {
    if tile.is_null_or_undefined() {
        return Ok(None);
    }
    let x = get(scope, tile, "x")?;
    let x = integer_coordinate(scope, x)?;
    let z = get(scope, tile, "z")?;
    let z = integer_coordinate(scope, z)?;
    let level = get(scope, tile, "level")?;
    let level = if level.is_null_or_undefined() {
        0
    } else {
        integer_coordinate(scope, level)?
    };
    Ok(Some(api::snapshot::WorldTile { x, z, level }))
}

fn snapshot_occupied<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    occupied: v8::Local<'s, v8::Value>,
) -> JsResult<'s, HashSet<(i32, i32)>> {
    let keys = ForOf::open(scope, occupied, "occupied")?;
    let mut refused = HashSet::new();
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = snapshot_occupied_iteration(scope, &keys, &mut refused);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(refused)
}

fn snapshot_occupied_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    keys: &ForOf<'s>,
    refused: &mut HashSet<(i32, i32)>,
) -> JsResult<'s, Flow<'s>> {
    let Some(key) = keys.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let key = cb::to_string(scope, key);
    let key = keys.body(scope, key)?;
    if let Some((x, z)) = key.split_once(',') {
        if let (Ok(x), Ok(z)) = (x.parse::<i32>(), z.parse::<i32>()) {
            refused.insert((x, z));
        }
    }
    Ok(Flow::Continue(None))
}

fn snapshot_directions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    directions: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Vec<(i32, i32)>> {
    let directions = v8::Local::<v8::Array>::try_from(directions)
        .map_err(|_| cb::type_error(scope, "dirs is not an array"))?;
    let directions_value: v8::Local<v8::Value> = directions.into();
    let length = cb::array_length(scope, directions_value)?;
    let mut result = Vec::with_capacity(length as usize);
    for index in 0..length {
        let direction = cb::get_index(scope, directions_value, index)?;
        let dx = get(scope, direction, "dx")?;
        let dx = integer_coordinate(scope, dx)?;
        let dz = get(scope, direction, "dz")?;
        let dz = integer_coordinate(scope, dz)?;
        result.push((dx, dz));
    }
    Ok(result)
}

fn integer_coordinate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, i32> {
    let value = number(scope, value)?;
    if value.is_finite()
        && value.fract() == 0.0
        && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value)
    {
        Ok(value as i32)
    } else {
        Err(cb::type_error(scope, "Firemaking coordinate"))
    }
}

fn find_burn_lane_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    directions: &ForOf<'s>,
    context: &BurnLaneContext<'s>,
    best: Option<v8::Local<'s, v8::Value>>,
) -> JsResult<'s, Flow<'s>> {
    let Some(dir) = directions.step(scope)? else {
        return Ok(Flow::Break(best));
    };
    let outcome = find_burn_lane_direction(scope, context, dir, best);
    directions.body(scope, outcome)
}

fn burn_lane_need<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    want: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    let floor = number(scope, want)?.floor();
    let want = if floor.is_nan() || floor == 0.0 {
        1.0
    } else {
        floor
    };
    Ok(want.clamp(1.0, 27.0))
}

fn find_burn_lane_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: &BurnLaneContext<'s>,
    dir: v8::Local<'s, v8::Value>,
    mut best: Option<v8::Local<'s, v8::Value>>,
) -> JsResult<'s, Flow<'s>> {
    let z0 = get(scope, context.plot, "z0")?;
    let mut z = number(scope, z0)?;
    let poll = Poll::default();
    loop {
        poll.check(scope)?;
        let z1_value = get(scope, context.plot, "z1")?;
        let z1 = number(scope, z1_value)?;
        if z.is_nan() || z1.is_nan() || z > z1 {
            break;
        }
        let x0 = get(scope, context.plot, "x0")?;
        let mut x = number(scope, x0)?;
        loop {
            poll.check(scope)?;
            let x1_value = get(scope, context.plot, "x1")?;
            let x1 = number(scope, x1_value)?;
            if x.is_nan() || x1.is_nan() || x > x1 {
                break;
            }

            v8::escapable_handle_scope!(let scope, scope);
            let outcome = burn_lane_candidate(scope, context, dir, x, z, best);
            match cb::iteration(scope, outcome)? {
                Flow::Continue(next) => best = next,
                Flow::Break(next) => return Ok(Flow::Break(next)),
            }
            x += 1.0;
        }
        z += 1.0;
    }
    Ok(Flow::Continue(best))
}

fn burn_lane_candidate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: &BurnLaneContext<'s>,
    dir: v8::Local<'s, v8::Value>,
    x: f64,
    z: f64,
    best: Option<v8::Local<'s, v8::Value>>,
) -> JsResult<'s, Flow<'s>> {
    let (start, run) = walk_burn_lane(scope, context, dir, x, z)?;
    if run == 0.0 {
        return Ok(Flow::Continue(best));
    }

    let distance = lane_distance(scope, context.here, x, z)?;
    let replace = match best {
        None => true,
        Some(current) => better_burn_lane(scope, run, distance, dir, current, context.need)?,
    };
    if !replace {
        return Ok(Flow::Continue(best));
    }

    let run = cb::num(scope, run);
    let distance = cb::num(scope, distance);
    let best = cb::object(
        scope,
        &[
            ("start", start),
            ("run", run),
            ("d", distance),
            ("dir", dir),
        ],
    )?;
    Ok(Flow::Continue(Some(best)))
}

/// Walk the lane from the candidate tile `(x, z)` on the plot's level in `dir`:
/// the start tile and the number of tiles the walk covered.
fn walk_burn_lane<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: &BurnLaneContext<'s>,
    dir: v8::Local<'s, v8::Value>,
    x: f64,
    z: f64,
) -> JsResult<'s, (v8::Local<'s, v8::Value>, f64)> {
    let cap_count = if is_burn_west(scope, dir)? {
        context.need
    } else {
        1.0
    };
    let cap = cb::num(scope, cap_count);
    let bank = get(scope, context.plot, "bank")?;
    let level = get(scope, bank, "level")?;
    let x_value = cb::num(scope, x);
    let z_value = cb::num(scope, z);
    let start = cb::construct(scope, context.tile_ctor, &[x_value, z_value, level], "Tile")?;
    let run = run_in_dir(
        scope,
        RunArgs {
            from: start,
            plot: context.plot,
            dir,
            occupied: context.occupied,
            walkable: context.walkable,
            can_step: context.can_step,
            cap,
        },
    )?;
    Ok((start, run))
}

/// Chebyshev distance from the posted `here` tile to `(x, z)`; NaN propagates.
fn lane_distance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    here: v8::Local<'s, v8::Value>,
    x: f64,
    z: f64,
) -> JsResult<'s, f64> {
    let here_x_value = get(scope, here, "x")?;
    let here_x = number(scope, here_x_value)?;
    let here_z_value = get(scope, here, "z")?;
    let here_z = number(scope, here_z_value)?;
    let dx = (x - here_x).abs();
    let dz = (z - here_z).abs();
    Ok(if dx.is_nan() || dz.is_nan() {
        f64::NAN
    } else {
        dx.max(dz)
    })
}

fn better_burn_lane<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    run: f64,
    distance: f64,
    dir: v8::Local<'s, v8::Value>,
    current: v8::Local<'s, v8::Value>,
    need: f64,
) -> JsResult<'s, bool> {
    let current_run_value = get(scope, current, "run")?;
    let current_run = number(scope, current_run_value)?;
    let current_distance_value = get(scope, current, "d")?;
    let current_distance = number(scope, current_distance_value)?;
    let current_dir = get(scope, current, "dir")?;
    let full = run >= need;
    let current_full = current_run >= need;
    let west = is_burn_west(scope, dir)?;
    let current_west = is_burn_west(scope, current_dir)?;

    if full && west && !(current_full && current_west) {
        return Ok(true);
    }
    if current_full && current_west && !(full && west) {
        return Ok(false);
    }
    if full != current_full {
        return Ok(full);
    }
    if west != current_west {
        return Ok(west);
    }
    if run != current_run {
        return Ok(run > current_run);
    }
    Ok(distance < current_distance)
}

fn is_burn_west<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dir: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let dx = get(scope, dir, "dx")?;
    if !dx.strict_equals(cb::num(scope, -1.0)) {
        return Ok(false);
    }
    let dz = get(scope, dir, "dz")?;
    Ok(dz.strict_equals(cb::num(scope, 0.0)))
}

/// One lane tile: `Continue(next)` to step on, `Break` to stop. `walkable` /
/// `canStep` may be builtins, so the loop polls for termination.
fn lane_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    a: &RunArgs<'s>,
    poll: &Poll,
    cur: v8::Local<'s, v8::Value>,
    n: &mut f64,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let count = cb::num(scope, *n);
    if !cb::lt(scope, count, a.cap)? || !in_fire_plot(scope, cur, a.plot)? {
        return Ok(Flow::Break(None));
    }
    let has = get(scope, a.occupied, "has")?;
    let key = tile_key(scope, cur)?;
    let occupied = Callback::method(has, a.occupied, "occupied.has").call(scope, &[key])?;
    if cb::truthy(scope, occupied) || !a.walkable.truthy(scope, &[cur])? {
        return Ok(Flow::Break(None));
    }
    *n += 1.0;
    let x = get(scope, cur, "x")?;
    let dx = get(scope, a.dir, "dx")?;
    let x = cb::add(scope, x, dx)?;
    let z = get(scope, cur, "z")?;
    let dz = get(scope, a.dir, "dz")?;
    let z = cb::add(scope, z, dz)?;
    let level = get(scope, cur, "level")?;
    let next = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    if !a.can_step.truthy(scope, &[cur, next])? {
        return Ok(Flow::Break(None));
    }
    Ok(Flow::Continue(Some(next)))
}

/// Frozen `inFirePlot(t, plot)`:
/// `t.x >= plot.x0 && t.x <= plot.x1 && t.z >= plot.z0 && t.z <= plot.z1 && t.level === plot.bank.level`.
fn in_fire_plot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    t: v8::Local<'s, v8::Value>,
    plot: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    for (axis, bound, inclusive_low) in [
        ("x", "x0", true),
        ("x", "x1", false),
        ("z", "z0", true),
        ("z", "z1", false),
    ] {
        let value = get(scope, t, axis)?;
        let edge = get(scope, plot, bound)?;
        let inside = if inclusive_low {
            cb::ge(scope, value, edge)?
        } else {
            cb::le(scope, value, edge)?
        };
        if !inside {
            return Ok(false);
        }
    }
    let level = get(scope, t, "level")?;
    let bank = get(scope, plot, "bank")?;
    let bank_level = get(scope, bank, "level")?;
    Ok(level.strict_equals(bank_level))
}

/// Frozen `tileKey(t)`: `` `${t.x},${t.z}` `` (V8 strings, no UTF-8 round trip).
pub(super) fn tile_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    t: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let x = get(scope, t, "x")?;
    let x = cb::catching(scope, |s| x.to_string(s))?.into();
    let z = get(scope, t, "z")?;
    let z = cb::catching(scope, |s| z.to_string(s))?.into();
    let comma = cb::string(scope, ",");
    let head = cb::add(scope, x, comma)?;
    cb::add(scope, head, z)
}
