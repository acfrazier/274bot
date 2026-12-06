//! The route and arrival probe functions: each returns a JS function that
//! answers reach questions about the posted view for a fixed probe.

use super::{tile_or_none, to_number, with_view};
use api::query::SceneReachOptions;
use api::snapshot::WorldTile;

pub(super) fn v1_route_probe<'s>(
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
    let matched = route_probe_hit(scope, tile, args.data());
    rv.set(v8::Boolean::new(scope, matched.unwrap_or(false)).into());
}

/// The bit of the posted route probe at `tile`, when the probe covers that
/// tile. `data` is the probe's `[bits, baseX, baseZ, width, height, level]`.
fn route_probe_hit(
    scope: &mut v8::PinScope,
    tile: Option<WorldTile>,
    data: v8::Local<v8::Value>,
) -> Option<bool> {
    let tile = tile?;
    let data = v8::Local::<v8::Array>::try_from(data).ok()?;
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
}

const ARRIVAL_MAX_STEPS: u32 = 512;

pub(super) fn v1_arrival_probe<'s>(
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
    let matched = tile.is_some_and(|tile| arrival_hit(tile, operation));
    rv.set(v8::Boolean::new(scope, matched).into());
}

/// Whether the arrival probe `operation` (0 canReach, 1 walkable, 2
/// canReachAdjacent, 3 probeable) holds for `tile` over the cached view.
fn arrival_hit(tile: WorldTile, operation: Option<u32>) -> bool {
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
}
