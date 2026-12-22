//! Burn-lane search and lane walks for `findBurnLane` and `runInDir`: the
//! candidate lanes around a plot, the lane walk over the posted scene, and the
//! `NoLightTiles`-free tile keys they report.

use crate::compat::economy_host::scene_lens;
use crate::economy::fire::lanes::{self, LaneQuery};
use crate::materialize::callback_v8::{
    self as cb, get, not_impl, number, Callback, ForOf, JsResult, Poll, Scope, Val,
};
use std::collections::HashSet;

pub(super) struct RunArgs<'js> {
    pub(super) from: Val<'js>,
    pub(super) plot: Val<'js>,
    pub(super) dir: Val<'js>,
    pub(super) occupied: Val<'js>,
    pub(super) walkable: Callback<'js>,
    pub(super) can_step: Callback<'js>,
    pub(super) cap: Val<'js>,
}
pub(super) struct FindBurnLaneArgs<'js> {
    pub(super) tile_ctor: Val<'js>,
    pub(super) plot: Val<'js>,
    pub(super) here: Val<'js>,
    pub(super) occupied: Val<'js>,
    pub(super) want: Val<'js>,
    pub(super) walkable: Val<'js>,
    pub(super) can_step: Val<'js>,
    pub(super) directions: Val<'js>,
}

struct BurnLaneContext<'js> {
    tile_ctor: Val<'js>,
    plot: Val<'js>,
    here: Val<'js>,
    occupied: Val<'js>,
    need: f64,
    walkable: Callback<'js>,
    can_step: Callback<'js>,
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
pub(super) fn run_in_dir<'js>(scope: &Scope<'js>, a: RunArgs<'js>) -> JsResult<'js, f64> {
    let mut n = 0.0;
    let mut cur = a.from.clone();
    let poll = Poll::default();
    while let Some(next) = lane_step(scope, &a, &poll, &cur, &mut n)? {
        cur = next;
    }
    Ok(n)
}

pub(super) fn find_burn_lane<'js>(
    scope: &Scope<'js>,
    args: FindBurnLaneArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let need = burn_lane_need(scope, &args.want)?;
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
    while let Some(dir) = directions.step(scope)? {
        let outcome = find_burn_lane_direction(scope, &context, &dir, best.clone());
        best = directions.body(scope, outcome)?;
    }

    let Some(best) = best else {
        return Ok(scope.null());
    };
    let start = get(scope, &best, "start")?;
    let run = get(scope, &best, "run")?;
    let dir = get(scope, &best, "dir")?;
    cb::object(scope, &[("start", start), ("run", run), ("dir", dir)])
}

fn find_burn_lane_from_snapshot<'js>(
    scope: &Scope<'js>,
    args: FindBurnLaneArgs<'js>,
    need: f64,
) -> JsResult<'js, Val<'js>> {
    if args.plot.is_null_or_undefined() {
        return Err(not_impl(scope, "Firemaking.findBurnLane"));
    }
    let plot = snapshot_plot(scope, &args.plot)?;
    let here = snapshot_tile(scope, &args.here)?;
    let refused = snapshot_occupied(scope, args.occupied)?;
    let directions = snapshot_directions(scope, &args.directions)?;
    let query = LaneQuery {
        plot,
        here,
        refused: &refused,
        want: need as i32,
        directions: &directions,
    };
    let selected = scene_lens(|scene| lanes::find_burn_lane(scene.since_login(), &query));
    let Some(selected) = selected.map_err(|reason| not_impl(scope, reason))? else {
        return Ok(scope.null());
    };

    let x = cb::num(scope, f64::from(selected.start.x));
    let z = cb::num(scope, f64::from(selected.start.z));
    let level = cb::num(scope, f64::from(selected.start.level));
    let start = cb::construct(scope, &args.tile_ctor, &[x, z, level], "Tile")?;
    let run = cb::num(scope, f64::from(selected.run));
    let dx = cb::num(scope, f64::from(selected.direction.0));
    let dz = cb::num(scope, f64::from(selected.direction.1));
    let dir = cb::object(scope, &[("dx", dx), ("dz", dz)])?;
    cb::object(scope, &[("start", start), ("run", run), ("dir", dir)])
}

fn snapshot_plot<'js>(scope: &Scope<'js>, plot: &Val<'js>) -> JsResult<'js, lanes::Plot> {
    let x0 = get(scope, plot, "x0")?;
    let x0 = integer_coordinate(scope, &x0)?;
    let x1 = get(scope, plot, "x1")?;
    let x1 = integer_coordinate(scope, &x1)?;
    let z0 = get(scope, plot, "z0")?;
    let z0 = integer_coordinate(scope, &z0)?;
    let z1 = get(scope, plot, "z1")?;
    let z1 = integer_coordinate(scope, &z1)?;
    let bank = get(scope, plot, "bank")?;
    let level = get(scope, &bank, "level")?;
    let level = if level.is_null_or_undefined() {
        0
    } else {
        integer_coordinate(scope, &level)?
    };
    Ok(lanes::Plot {
        x0,
        x1,
        z0,
        z1,
        level,
    })
}

fn snapshot_tile<'js>(
    scope: &Scope<'js>,
    tile: &Val<'js>,
) -> JsResult<'js, Option<api::snapshot::WorldTile>> {
    if tile.is_null_or_undefined() {
        return Ok(None);
    }
    let x = get(scope, tile, "x")?;
    let x = integer_coordinate(scope, &x)?;
    let z = get(scope, tile, "z")?;
    let z = integer_coordinate(scope, &z)?;
    let level = get(scope, tile, "level")?;
    let level = if level.is_null_or_undefined() {
        0
    } else {
        integer_coordinate(scope, &level)?
    };
    Ok(Some(api::snapshot::WorldTile { x, z, level }))
}

fn snapshot_occupied<'js>(
    scope: &Scope<'js>,
    occupied: Val<'js>,
) -> JsResult<'js, HashSet<(i32, i32)>> {
    let keys = ForOf::open(scope, occupied, "occupied")?;
    let mut refused = HashSet::new();
    while let Some(key) = keys.step(scope)? {
        let key = cb::to_string(scope, &key);
        let key = keys.body(scope, key)?;
        if let Some((x, z)) = key.split_once(',') {
            if let (Ok(x), Ok(z)) = (x.parse::<i32>(), z.parse::<i32>()) {
                refused.insert((x, z));
            }
        }
    }
    Ok(refused)
}

fn snapshot_directions<'js>(
    scope: &Scope<'js>,
    directions: &Val<'js>,
) -> JsResult<'js, Vec<(i32, i32)>> {
    if !directions.is_array() {
        return Err(cb::type_error(scope, "dirs is not an array"));
    }
    let length = cb::array_length(scope, directions)?;
    let mut result = Vec::with_capacity(length as usize);
    for index in 0..length {
        let direction = cb::get_index(scope, directions, index)?;
        let dx = get(scope, &direction, "dx")?;
        let dx = integer_coordinate(scope, &dx)?;
        let dz = get(scope, &direction, "dz")?;
        let dz = integer_coordinate(scope, &dz)?;
        result.push((dx, dz));
    }
    Ok(result)
}

fn integer_coordinate<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, i32> {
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

fn burn_lane_need<'js>(scope: &Scope<'js>, want: &Val<'js>) -> JsResult<'js, f64> {
    let floor = number(scope, want)?.floor();
    let want = if floor.is_nan() || floor == 0.0 {
        1.0
    } else {
        floor
    };
    Ok(want.clamp(1.0, 27.0))
}

/// The best lane after trying every candidate start tile for one direction.
fn find_burn_lane_direction<'js>(
    scope: &Scope<'js>,
    context: &BurnLaneContext<'js>,
    dir: &Val<'js>,
    mut best: Option<Val<'js>>,
) -> JsResult<'js, Option<Val<'js>>> {
    let z0 = get(scope, &context.plot, "z0")?;
    let mut z = number(scope, &z0)?;
    let poll = Poll::default();
    loop {
        poll.check(scope)?;
        let z1_value = get(scope, &context.plot, "z1")?;
        let z1 = number(scope, &z1_value)?;
        if z.is_nan() || z1.is_nan() || z > z1 {
            break;
        }
        let x0 = get(scope, &context.plot, "x0")?;
        let mut x = number(scope, &x0)?;
        loop {
            poll.check(scope)?;
            let x1_value = get(scope, &context.plot, "x1")?;
            let x1 = number(scope, &x1_value)?;
            if x.is_nan() || x1.is_nan() || x > x1 {
                break;
            }
            best = burn_lane_candidate(scope, context, dir, x, z, best)?;
            x += 1.0;
        }
        z += 1.0;
    }
    Ok(best)
}

fn burn_lane_candidate<'js>(
    scope: &Scope<'js>,
    context: &BurnLaneContext<'js>,
    dir: &Val<'js>,
    x: f64,
    z: f64,
    best: Option<Val<'js>>,
) -> JsResult<'js, Option<Val<'js>>> {
    let (start, run) = walk_burn_lane(scope, context, dir, x, z)?;
    if run == 0.0 {
        return Ok(best);
    }

    let distance = lane_distance(scope, &context.here, x, z)?;
    let replace = match &best {
        None => true,
        Some(current) => better_burn_lane(scope, run, distance, dir, current, context.need)?,
    };
    if !replace {
        return Ok(best);
    }

    let run = cb::num(scope, run);
    let distance = cb::num(scope, distance);
    let best = cb::object(
        scope,
        &[
            ("start", start),
            ("run", run),
            ("d", distance),
            ("dir", dir.clone()),
        ],
    )?;
    Ok(Some(best))
}

/// Walk the lane from the candidate tile `(x, z)` on the plot's level in `dir`:
/// the start tile and the number of tiles the walk covered.
fn walk_burn_lane<'js>(
    scope: &Scope<'js>,
    context: &BurnLaneContext<'js>,
    dir: &Val<'js>,
    x: f64,
    z: f64,
) -> JsResult<'js, (Val<'js>, f64)> {
    let cap_count = if is_burn_west(scope, dir)? {
        context.need
    } else {
        1.0
    };
    let cap = cb::num(scope, cap_count);
    let bank = get(scope, &context.plot, "bank")?;
    let level = get(scope, &bank, "level")?;
    let x_value = cb::num(scope, x);
    let z_value = cb::num(scope, z);
    let start = cb::construct(
        scope,
        &context.tile_ctor,
        &[x_value, z_value, level],
        "Tile",
    )?;
    let run = run_in_dir(
        scope,
        RunArgs {
            from: start.clone(),
            plot: context.plot.clone(),
            dir: dir.clone(),
            occupied: context.occupied.clone(),
            walkable: context.walkable.clone(),
            can_step: context.can_step.clone(),
            cap,
        },
    )?;
    Ok((start, run))
}

/// Chebyshev distance from the posted `here` tile to `(x, z)`; NaN propagates.
fn lane_distance<'js>(scope: &Scope<'js>, here: &Val<'js>, x: f64, z: f64) -> JsResult<'js, f64> {
    let here_x_value = get(scope, here, "x")?;
    let here_x = number(scope, &here_x_value)?;
    let here_z_value = get(scope, here, "z")?;
    let here_z = number(scope, &here_z_value)?;
    let dx = (x - here_x).abs();
    let dz = (z - here_z).abs();
    Ok(if dx.is_nan() || dz.is_nan() {
        f64::NAN
    } else {
        dx.max(dz)
    })
}

fn better_burn_lane<'js>(
    scope: &Scope<'js>,
    run: f64,
    distance: f64,
    dir: &Val<'js>,
    current: &Val<'js>,
    need: f64,
) -> JsResult<'js, bool> {
    let current_run_value = get(scope, current, "run")?;
    let current_run = number(scope, &current_run_value)?;
    let current_distance_value = get(scope, current, "d")?;
    let current_distance = number(scope, &current_distance_value)?;
    let current_dir = get(scope, current, "dir")?;
    let full = run >= need;
    let current_full = current_run >= need;
    let west = is_burn_west(scope, dir)?;
    let current_west = is_burn_west(scope, &current_dir)?;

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

fn is_burn_west<'js>(scope: &Scope<'js>, dir: &Val<'js>) -> JsResult<'js, bool> {
    let dx = get(scope, dir, "dx")?;
    if !dx.strict_equals(&cb::num(scope, -1.0)) {
        return Ok(false);
    }
    let dz = get(scope, dir, "dz")?;
    Ok(dz.strict_equals(&cb::num(scope, 0.0)))
}

/// One lane tile: `Some(next)` to step on, `None` to stop. `walkable` /
/// `canStep` may be builtins, so the loop polls for termination.
fn lane_step<'js>(
    scope: &Scope<'js>,
    a: &RunArgs<'js>,
    poll: &Poll,
    cur: &Val<'js>,
    n: &mut f64,
) -> JsResult<'js, Option<Val<'js>>> {
    poll.check(scope)?;
    let count = cb::num(scope, *n);
    if !cb::lt(scope, count, a.cap.clone())? || !in_fire_plot(scope, cur, &a.plot)? {
        return Ok(None);
    }
    let has = get(scope, &a.occupied, "has")?;
    let key = tile_key(scope, cur)?;
    let occupied = Callback::method(has, a.occupied.clone(), "occupied.has").call(scope, &[key])?;
    if cb::truthy(&occupied) || !a.walkable.truthy(scope, std::slice::from_ref(cur))? {
        return Ok(None);
    }
    *n += 1.0;
    let x = get(scope, cur, "x")?;
    let dx = get(scope, &a.dir, "dx")?;
    let x = cb::add(scope, x, dx)?;
    let z = get(scope, cur, "z")?;
    let dz = get(scope, &a.dir, "dz")?;
    let z = cb::add(scope, z, dz)?;
    let level = get(scope, cur, "level")?;
    let next = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    if !a.can_step.truthy(scope, &[cur.clone(), next.clone()])? {
        return Ok(None);
    }
    Ok(Some(next))
}

/// Frozen `inFirePlot(t, plot)`:
/// `t.x >= plot.x0 && t.x <= plot.x1 && t.z >= plot.z0 && t.z <= plot.z1 && t.level === plot.bank.level`.
fn in_fire_plot<'js>(scope: &Scope<'js>, t: &Val<'js>, plot: &Val<'js>) -> JsResult<'js, bool> {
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
    let bank_level = get(scope, &bank, "level")?;
    Ok(level.strict_equals(&bank_level))
}

/// Frozen `tileKey(t)`: `` `${t.x},${t.z}` ``.
pub(super) fn tile_key<'js>(scope: &Scope<'js>, t: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let x = get(scope, t, "x")?;
    let x = cb::string(scope, &cb::to_string(scope, &x)?);
    let z = get(scope, t, "z")?;
    let z = cb::string(scope, &cb::to_string(scope, &z)?);
    let comma = cb::string(scope, ",");
    let head = cb::add(scope, x, comma)?;
    cb::add(scope, head, z)
}
