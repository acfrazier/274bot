//! V8 half of `api/acquisition/flaxPocket.ts`: the constants, `flaxAt`
//! through the served Locs query, `findFlaxBoundary` with the caller's tile
//! lookup, and `flaxBlocksExit` over the posted scene
//! ([`crate::compat::flax_pocket`]).

use super::callback_v8 as cb;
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

fn flax_pocket_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, &args);
    cb::finish(scope, rv, result);
}

fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0);
    if !op.is_int32() {
        return Err(cb::not_impl(scope, "flaxPocket"));
    }
    match op.int32_value(scope).unwrap_or(-1) {
        CONSTANTS => {
            let cap = cb::num(scope, POCKET_CAP as f64);
            let drop = cb::num(scope, f64::from(CARVE_DROP));
            cb::object(scope, &[("POCKET_CAP", cap), ("CARVE_DROP", drop)])
        }
        FLAX_AT => flax_at(scope, args),
        FIND_BOUNDARY => find_boundary(scope, args.get(1)),
        BLOCKS_EXIT => {
            let name = cb::to_string(scope, args.get(1))?;
            let op = cb::to_string(scope, args.get(2))?;
            Ok(v8::Boolean::new(scope, flax_pocket::blocks_exit(&name, &op)).into())
        }
        _ => Err(cb::not_impl(scope, "flaxPocket")),
    }
}

/// `Locs.query().name(name).action(op).where(on the tile).nearest()`
/// (`flaxPocket.ts:14-19`), run on the served Locs query.
fn flax_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let (name, op, locs) = (args.get(1), args.get(2), args.get(6));
    let tile = cb::object(
        scope,
        &[
            ("x", args.get(3)),
            ("z", args.get(4)),
            ("level", args.get(5)),
        ],
    )?;
    let query = cb::call_method(scope, locs, "query", &[], "Locs.query")?;
    let query = cb::call_method(scope, query, "name", &[name], "query.name")?;
    let query = cb::call_method(scope, query, "action", &[op], "query.action")?;
    let Some(on_tile) = v8::Function::builder(loc_on_tile)
        .data(tile)
        .length(1)
        .build(scope)
    else {
        return Err(cb::type_error(scope, "could not create flaxAt predicate"));
    };
    let query = cb::call_method(scope, query, "where", &[on_tile.into()], "query.where")?;
    cb::call_method(scope, query, "nearest", &[], "query.nearest")
}

/// `loc => { const tile = loc.tile(); return tile.x === x && tile.z === z && tile.level === level; }`
fn loc_on_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
        let tile = cb::call_method(scope, args.get(0), "tile", &[], "loc.tile")?;
        let want = args.data();
        for key in ["x", "z", "level"] {
            let have = cb::get(scope, tile, key)?;
            let wanted = cb::get(scope, want, key)?;
            if !have.strict_equals(wanted) {
                return Ok(v8::Boolean::new(scope, false).into());
            }
        }
        Ok(v8::Boolean::new(scope, true).into())
    })();
    cb::finish(scope, rv, result);
}

/// `findFlaxBoundary(flaxAtTile)` (`flaxPocket.ts:20-50`): `null` for open
/// ground, else the truthy lookups on the pocket's edge.
fn find_boundary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    lookup: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(start) = reach_query::posted_here() else {
        return Ok(v8::Array::new(scope, 0).into());
    };
    let undefined: v8::Local<v8::Value> = v8::undefined(scope).into();
    let walls = flax_pocket::pocket_walls(start, &flax_pocket::can_step, |tile| {
        flax_wall_at(scope, lookup, undefined, tile)
    })?;
    let Some(walls) = walls else {
        return Ok(v8::null(scope).into());
    };
    let array = v8::Array::new(scope, i32::try_from(walls.len()).unwrap_or(i32::MAX));
    for (index, wall) in walls.into_iter().enumerate() {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        cb::catching(scope, |s| array.set_index(s, index, wall))?;
    }
    Ok(array.into())
}

/// The caller's `flaxAtTile(x, z, level)` for one candidate tile: its truthy
/// result, or `None` when the lookup is falsy.
fn flax_wall_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    lookup: v8::Local<'s, v8::Value>,
    undefined: v8::Local<'s, v8::Value>,
    tile: WorldTile,
) -> cb::JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let x = cb::num(scope, f64::from(tile.x));
    let z = cb::num(scope, f64::from(tile.z));
    let level = cb::num(scope, f64::from(tile.level));
    let wall = cb::call(scope, lookup, undefined, &[x, z, level], "flaxAtTile")?;
    Ok(cb::truthy(scope, wall).then_some(wall))
}
