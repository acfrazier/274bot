//! Tile construction for bank rows, and the tile-valued bank callbacks.
use crate::materialize::callback_v8::{self, JsResult};
use crate::materialize::value_v8;
use crate::scene::bank_select::FromTile;
use api::snapshot::WorldTile;

pub(super) fn origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, WorldTile> {
    let from = value_v8::from_v8::<FromTile>(scope, value)
        .map_err(|e| callback_v8::type_error(scope, &format!("bank origin: {e}")))?;
    Ok(WorldTile {
        x: from.x,
        z: from.z,
        level: from.level,
    })
}

pub(super) fn bank_materialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = materialize_bank(scope, args.get(1), args.get(0));
    callback_v8::finish(scope, rv, result);
}

pub(super) fn bank_approach<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = approach_value(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn approach_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let bank = args.get(0);
    let approach = callback_v8::get(scope, bank, "approach")?;
    if approach.is_null_or_undefined() {
        callback_v8::get(scope, bank, "tile")
    } else {
        Ok(approach)
    }
}

fn materialize_bank<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    bank: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !bank.boolean_value(scope) {
        return Ok(v8::null(scope).into());
    }
    let row = v8::Local::<v8::Object>::try_from(bank)
        .map_err(|_| callback_v8::type_error(scope, "bank result is not an object"))?;
    let tile = callback_v8::get(scope, bank, "tile")?;
    let tile = tile_instance(scope, tile_constructor, tile)?;
    set_bank_field(scope, row, "tile", tile)?;
    let approach = callback_v8::get(scope, bank, "approach")?;
    if approach.boolean_value(scope) {
        let approach = tile_instance(scope, tile_constructor, approach)?;
        set_bank_field(scope, row, "approach", approach)?;
    }
    Ok(bank)
}

fn tile_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    tile: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let x = callback_v8::get(scope, tile, "x")?;
    let z = callback_v8::get(scope, tile, "z")?;
    let level = callback_v8::get(scope, tile, "level")?;
    let level = if level.is_null_or_undefined() {
        v8::Integer::new(scope, 0).into()
    } else {
        level
    };
    callback_v8::construct(scope, tile_constructor, &[x, z, level], "Tile")
}

fn set_bank_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Object>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let name = callback_v8::string(scope, key);
    let set = callback_v8::catching(scope, |s| row.set(s, name, value))?;
    if !set {
        return Err(callback_v8::type_error(
            scope,
            "could not materialize bank tile",
        ));
    }
    Ok(())
}
