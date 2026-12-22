//! JS half of `api/acquisition/flaxPocket.ts`: the constants, `flaxAt`
//! through the served Locs query, `findFlaxBoundary` with the caller's tile
//! lookup, and `flaxBlocksExit` over the posted scene
//! ([`crate::compat::flax_pocket`]).

use super::callback_v8::{self as cb, CallArgs, JsResult, RootVal, Scope, Val};
use crate::compat::flax_pocket::{self, CARVE_DROP, POCKET_CAP};
use crate::materialize::reach_query;
use crate::runtime::v8_runtime::Runtime;
use api::WorldTile;

const CONSTANTS: i32 = 0;
const FLAX_AT: i32 = 1;
const FIND_BOUNDARY: i32 = 2;
const BLOCKS_EXIT: i32 = 3;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_flax_pocket", flax_pocket_callback)
}

fn flax_pocket_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(op) = args.get(scope, 0).as_small_integer() else {
        return Err(cb::not_impl(scope, "flaxPocket"));
    };
    match i32::try_from(op).unwrap_or(-1) {
        CONSTANTS => {
            let cap = cb::num(scope, POCKET_CAP as f64);
            let drop = cb::num(scope, f64::from(CARVE_DROP));
            cb::object(scope, &[("POCKET_CAP", cap), ("CARVE_DROP", drop)])
        }
        FLAX_AT => flax_at(scope, &args),
        FIND_BOUNDARY => find_boundary(scope, &args.get(scope, 1)),
        BLOCKS_EXIT => {
            let name = cb::to_string(scope, &args.get(scope, 1))?;
            let op = cb::to_string(scope, &args.get(scope, 2))?;
            Ok(scope.bool(flax_pocket::blocks_exit(&name, &op)))
        }
        _ => Err(cb::not_impl(scope, "flaxPocket")),
    }
}

/// `Locs.query().name(name).action(op).where(on the tile).nearest()`
/// (`flaxPocket.ts:14-19`), run on the served Locs query.
fn flax_at<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let (name, op, locs) = (args.get(scope, 1), args.get(scope, 2), args.get(scope, 6));
    let tile = cb::object(
        scope,
        &[
            ("x", args.get(scope, 3)),
            ("z", args.get(scope, 4)),
            ("level", args.get(scope, 5)),
        ],
    )?;
    let query = cb::call_method(scope, &locs, "query", &[], "Locs.query")?;
    let query = cb::call_method(scope, &query, "name", &[name], "query.name")?;
    let query = cb::call_method(scope, &query, "action", &[op], "query.action")?;
    let want = RootVal::new(scope, tile);
    let on_tile = scope
        .new_fn(move |scope, args| loc_on_tile(scope, &args, &want))?
        .into_val();
    let query = cb::call_method(scope, &query, "where", &[on_tile], "query.where")?;
    cb::call_method(scope, &query, "nearest", &[], "query.nearest")
}

/// `loc => { const tile = loc.tile(); return tile.x === x && tile.z === z && tile.level === level; }`
fn loc_on_tile<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    want: &RootVal,
) -> JsResult<'js, Val<'js>> {
    let tile = cb::call_method(scope, &args.get(scope, 0), "tile", &[], "loc.tile")?;
    let want = want.open(scope);
    for key in ["x", "z", "level"] {
        let have = cb::get(scope, &tile, key)?;
        let wanted = cb::get(scope, &want, key)?;
        if !have.strict_equals(&wanted) {
            return Ok(scope.bool(false));
        }
    }
    Ok(scope.bool(true))
}

/// `findFlaxBoundary(flaxAtTile)` (`flaxPocket.ts:20-50`): `null` for open
/// ground, else the truthy lookups on the pocket's edge.
fn find_boundary<'js>(scope: &Scope<'js>, lookup: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let Some(start) = reach_query::posted_here() else {
        return Ok(scope.new_array()?.into_val());
    };
    let walls = flax_pocket::pocket_walls(start, &flax_pocket::can_step, |tile| {
        flax_wall_at(scope, lookup, tile)
    })?;
    let Some(walls) = walls else {
        return Ok(scope.null());
    };
    let array = scope.new_array()?;
    for (index, wall) in walls.into_iter().enumerate() {
        array.set(scope, index, wall)?;
    }
    Ok(array.into_val())
}

/// The caller's `flaxAtTile(x, z, level)` for one candidate tile: its truthy
/// result, or `None` when the lookup is falsy.
fn flax_wall_at<'js>(
    scope: &Scope<'js>,
    lookup: &Val<'js>,
    tile: WorldTile,
) -> JsResult<'js, Option<Val<'js>>> {
    let x = cb::num(scope, f64::from(tile.x));
    let z = cb::num(scope, f64::from(tile.z));
    let level = cb::num(scope, f64::from(tile.level));
    let wall = cb::call(
        scope,
        lookup,
        scope.undefined(),
        &[x, z, level],
        "flaxAtTile",
    )?;
    Ok(cb::truthy(&wall).then_some(wall))
}
