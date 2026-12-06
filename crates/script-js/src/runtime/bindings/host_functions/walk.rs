//! The walking API: destination resolution, the wilderness level of a tile,
//! repath requests, and the last walk's outcome.

use super::super::json_tile;
use super::{int32, payload, reply, string, text, throw_error, Args, HostFacts};

pub(super) fn walk_api<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let op = text(scope, &args, 0);
    match op.as_str() {
        "resolve-destination" => {
            let index = string(scope, args.get(1))
                .as_deref()
                .and_then(destination_index);
            reply(scope, rv, &index);
        }
        "wilderness-level-at" => wilderness_level_at(scope, &args, rv),
        "in-ess-mine" => rv.set_bool(
            int32(args.get(1))
                .zip(int32(args.get(2)))
                .is_some_and(|(x, z)| script::native::walk::in_ess_mine(x, z)),
        ),
        "remaining" => reply(scope, rv, &crate::scene::walk_wait::remaining()),
        "request-repath" => {
            crate::scene::walk_wait::request_repath();
            rv.set_null();
        }
        "last-outcome" => reply(scope, rv, &script::travel::walk::last_outcome()),
        _ => throw_error(scope, &format!("unsupported walking API operation: {op}")),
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
fn wilderness_level_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(tile) = payload(scope, args.get(1)) else {
        return;
    };
    let level = json_tile(Some(&tile))
        .zip(scope.get_slot::<HostFacts>())
        .map_or(0, |(tile, facts)| facts.wilderness.level(tile));
    rv.set_int32(level);
}
