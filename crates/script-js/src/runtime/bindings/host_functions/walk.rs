//! The walking API: destination resolution, the wilderness level of a tile,
//! repath requests, and the last walk's outcome.

use super::super::json_tile;
use super::{facts, int32, payload, reply, string, text, throw_error, Args};
use crate::js_engine::{JsResult, Scope, Val};

pub(super) fn walk_api<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    let op = text(scope, &args, 0);
    match op.as_str() {
        "resolve-destination" => {
            let index = string(scope, args.get(scope, 1))
                .as_deref()
                .and_then(destination_index);
            reply(scope, &index)
        }
        "wilderness-level-at" => wilderness_level_at(scope, &args),
        "in-ess-mine" => Ok(scope.bool(
            int32(&args.get(scope, 1))
                .zip(int32(&args.get(scope, 2)))
                .is_some_and(|(x, z)| script::native::walk::in_ess_mine(x, z)),
        )),
        "remaining" => reply(scope, &crate::scene::walk_wait::remaining()),
        "request-repath" => {
            crate::scene::walk_wait::request_repath();
            Ok(scope.null())
        }
        "last-outcome" => reply(scope, &crate::travel::walk::last_outcome()),
        _ => Err(throw_error(
            scope,
            &format!("unsupported walking API operation: {op}"),
        )),
    }
}

/// The index of the walk destination `name` resolves to.
fn destination_index(name: &str) -> Option<usize> {
    let resolved = script::native::walk::resolve_destination(name)?;
    script::native::walk::walk_destinations()
        .iter()
        .position(|destination| std::ptr::eq(destination, resolved))
}

/// The wilderness level of the tile in argument 1, `0` when it is not a tile.
fn wilderness_level_at<'js>(scope: &Scope<'js>, args: &Args<'js>) -> JsResult<'js, Val<'js>> {
    let tile = payload(scope, args.get(scope, 1))?;
    let level = json_tile(Some(&tile))
        .zip(facts(scope))
        .map_or(0, |(tile, facts)| facts.wilderness.level(tile));
    Ok(scope.int(level))
}
