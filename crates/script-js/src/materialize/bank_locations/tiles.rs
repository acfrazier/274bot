//! Tile construction for bank rows, and the tile-valued bank callbacks.
use crate::materialize::callback::{self, CallArgs, JsResult, Scope, Val};
use crate::materialize::value;
use crate::scene::bank_select::FromTile;
use api::snapshot::WorldTile;

pub(super) fn origin<'js>(scope: &Scope<'js>, value: Val<'js>) -> JsResult<'js, WorldTile> {
    let from = value::from_v8::<FromTile>(scope, value)
        .map_err(|e| callback::type_error(scope, &format!("bank origin: {e}")))?;
    Ok(WorldTile {
        x: from.x,
        z: from.z,
        level: from.level,
    })
}

pub(super) fn bank_materialize<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    materialize_bank(scope, &args.get(scope, 1), &args.get(scope, 0))
}

pub(super) fn bank_approach<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let bank = args.get(scope, 0);
    let approach = callback::get(scope, &bank, "approach")?;
    if approach.is_null_or_undefined() {
        callback::get(scope, &bank, "tile")
    } else {
        Ok(approach)
    }
}

fn materialize_bank<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    bank: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !callback::truthy(bank) {
        return Ok(scope.null());
    }
    let row = bank
        .as_obj()
        .ok_or_else(|| callback::type_error(scope, "bank result is not an object"))?;
    let tile = callback::get(scope, bank, "tile")?;
    let tile = tile_instance(scope, tile_constructor, &tile)?;
    row.set(scope, "tile", tile)?;
    let approach = callback::get(scope, bank, "approach")?;
    if callback::truthy(&approach) {
        let approach = tile_instance(scope, tile_constructor, &approach)?;
        row.set(scope, "approach", approach)?;
    }
    Ok(bank.clone())
}

fn tile_instance<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    tile: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let x = callback::get(scope, tile, "x")?;
    let z = callback::get(scope, tile, "z")?;
    let level = callback::get(scope, tile, "level")?;
    let level = if level.is_null_or_undefined() {
        scope.int(0)
    } else {
        level
    };
    callback::construct(scope, tile_constructor, &[x, z, level], "Tile")
}
