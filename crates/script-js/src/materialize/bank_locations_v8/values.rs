//! Bank JSON to JS row values.
use crate::materialize::callback_v8::{self, JsResult, Scope, Val};
use crate::materialize::js_values::materialize;

pub(super) fn bank_array<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    banks: Vec<api::named_banks::NamedBank>,
) -> JsResult<'js, Val<'js>> {
    let values = scope.new_array()?;
    for (index, bank) in banks.into_iter().enumerate() {
        let value = bank_value_v8(
            scope,
            tile_constructor,
            script::native_bank::bank_value(&bank),
        )?;
        values.set(scope, index, value)?;
    }
    Ok(values.into_val())
}

/// One bank row: the JSON fields in their own order, with `tile` and
/// `approach` built through the caller's `Tile` constructor.
pub(super) fn bank_value_v8<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    value: serde_json::Value,
) -> JsResult<'js, Val<'js>> {
    if value.is_null() {
        return Ok(scope.null());
    }
    let Some(fields) = value.as_object() else {
        return Err(callback_v8::type_error(
            scope,
            "bank result: bank result is not an object",
        ));
    };
    if !fields.contains_key("tile") {
        return Err(callback_v8::type_error(
            scope,
            "bank result: tile is missing",
        ));
    }
    let row = scope.new_object()?;
    for (key, field) in fields {
        let field = match key.as_str() {
            "tile" | "approach" => bank_tile_instance(scope, tile_constructor, field)?,
            _ => materialize(scope, field)?,
        };
        row.set(scope, key, field)?;
    }
    Ok(row.into_val())
}

fn json_field<'js>(
    scope: &Scope<'js>,
    value: &serde_json::Value,
    field: &str,
) -> JsResult<'js, Val<'js>> {
    match value.get(field) {
        None => Ok(scope.undefined()),
        Some(field) => materialize(scope, field),
    }
}

fn bank_tile_instance<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    tile: &serde_json::Value,
) -> JsResult<'js, Val<'js>> {
    if !tile.is_object() {
        return Err(callback_v8::type_error(
            scope,
            "bank result: tile is not an object",
        ));
    }
    let x = json_field(scope, tile, "x")?;
    let z = json_field(scope, tile, "z")?;
    let level = match tile.get("level") {
        None | Some(serde_json::Value::Null) => scope.int(0),
        Some(_) => json_field(scope, tile, "level")?,
    };
    callback_v8::construct(scope, tile_constructor, &[x, z, level], "Tile")
}
