//! The route and arrival probe functions: each returns a JS function that
//! answers reach questions about the posted view for a fixed probe.

use super::{tile_or_none, to_number, with_view};
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use api::query::SceneReachOptions;
use api::snapshot::WorldTile;

/// The posted route probe: its bit column and the
/// `[baseX, baseZ, width, height, level]` frame the bits cover.
struct RouteProbe {
    bits: Vec<u8>,
    frame: [i32; 5],
}

pub(super) fn v1_route_probe<'js>(
    scope: &Scope<'js>,
    start: &Val<'js>,
    max_steps: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let mut probe = None;
    if let Some(start) = tile_or_none(scope, start)? {
        let max_steps = to_number(scope, max_steps)? as usize;
        probe = with_view(|view| {
            let bits = view.route_probe(start, max_steps);
            (!bits.is_empty()).then_some(RouteProbe {
                bits,
                frame: [
                    view.base_x,
                    view.base_z,
                    view.width,
                    view.height,
                    view.level,
                ],
            })
        });
    }
    let predicate =
        scope.new_fn(move |scope, args| route_predicate(scope, args, probe.as_ref()))?;
    Ok(predicate.into_val())
}

fn route_predicate<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    probe: Option<&RouteProbe>,
) -> JsResult<'js, Val<'js>> {
    let tile = tile_or_none(scope, &args.get(scope, 0))?;
    let matched = tile
        .zip(probe)
        .and_then(|(tile, probe)| route_probe_hit(tile, probe));
    Ok(scope.bool(matched.unwrap_or(false)))
}

/// The bit of the posted route probe at `tile`, when the probe covers that tile.
fn route_probe_hit(tile: WorldTile, probe: &RouteProbe) -> Option<bool> {
    let [base_x, base_z, width, height, level] = probe.frame;
    let (lx, lz) = (tile.x.checked_sub(base_x)?, tile.z.checked_sub(base_z)?);
    if tile.level != level || lx < 0 || lz < 0 || lx >= width || lz >= height {
        return None;
    }
    let i = lx as usize * height as usize + lz as usize;
    probe.bits.get(i / 8).map(|word| word & (1 << (i % 8)) != 0)
}

const ARRIVAL_MAX_STEPS: u32 = 512;

pub(super) fn v1_arrival_probe<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let result = scope.new_object()?;
    for (operation, name) in ["canReach", "walkable", "canReachAdjacent", "probeable"]
        .into_iter()
        .enumerate()
    {
        let operation = operation as u32;
        let check = scope.new_fn(move |scope, args| arrival_predicate(scope, args, operation))?;
        result.create_data_property(scope, name, check.into_val())?;
    }
    Ok(result.into_val())
}

fn arrival_predicate<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    operation: u32,
) -> JsResult<'js, Val<'js>> {
    let tile = tile_or_none(scope, &args.get(scope, 0))?;
    let matched = tile.is_some_and(|tile| arrival_hit(tile, operation));
    Ok(scope.bool(matched))
}

/// Whether the arrival probe `operation` (0 canReach, 1 walkable, 2
/// canReachAdjacent, 3 probeable) holds for `tile` over the cached view.
fn arrival_hit(tile: WorldTile, operation: u32) -> bool {
    with_view(|view| match operation {
        0 | 2 => view.can_reach(
            tile,
            &SceneReachOptions {
                max_steps: Some(ARRIVAL_MAX_STEPS),
                adjacent_ok: operation == 2,
            },
        ),
        1 => view.walkable(tile),
        3 => view.probeable(tile),
        _ => false,
    })
}
