//! JS value readers and writers for the client adapter: property and array reads,
//! typed setters, string and item-row copies, and tile and point objects.

use super::*;

/// A fresh object with every key of the shape defined, as `undefined`, in
/// the shape's order.
pub(crate) fn new_object<'js>(
    scope: &Scope<'js>,
    shape: ClientAdapterObjectShape,
) -> JsResult<'js, Obj<'js>> {
    let fields = OBJECT_SHAPE_FIELDS
        .get(shape as usize)
        .ok_or_else(|| fail(scope, "ClientAdapter object shape index is invalid"))?;
    let object = scope.new_object()?;
    for field in *fields {
        object.create_data_property(scope, field, scope.undefined())?;
    }
    Ok(object)
}

/// JavaScript `String.prototype.trim` whitespace: WhiteSpace and LineTerminator.
pub(super) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

pub(super) fn world_tile<'js>(scope: &Scope<'js>, snapshot: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let host = property(scope, &scope.global().into_val(), "__rs2b0t_host")?;
    let tile = property(scope, &host, "tile")?;
    if !tile.is_null_or_undefined() {
        return Ok(tile);
    }
    let tile = property(scope, snapshot, "here")?;
    if tile.is_null_or_undefined() {
        Ok(scope.null())
    } else {
        Ok(tile)
    }
}

pub(super) fn property<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    if value.is_null_or_undefined() {
        return Ok(scope.undefined());
    }
    scope.to_object(value)?.get(scope, key)
}

pub(super) fn array<'js>(value: &Val<'js>) -> Option<Arr<'js>> {
    value.as_arr()
}

pub(super) fn array_value<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    index: usize,
) -> JsResult<'js, Val<'js>> {
    match array(value) {
        Some(array) => array.get(scope, index),
        None => Ok(scope.undefined()),
    }
}

pub(super) fn empty_array<'js>(scope: &Scope<'js>) -> JsResult<'js, Arr<'js>> {
    scope.new_array()
}

pub(super) fn set_i32<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    key: &str,
    value: i32,
) -> JsResult<'js, ()> {
    set_key(scope, object, key, scope.int(value))
}

pub(super) fn set_bool<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    key: &str,
    value: bool,
) -> JsResult<'js, ()> {
    set_key(scope, object, key, scope.bool(value))
}

pub(super) fn set_number<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    key: &str,
    value: f64,
) -> JsResult<'js, ()> {
    set_key(scope, object, key, scope.num(value))
}

pub(super) fn number_property<'js>(
    scope: &Scope<'js>,
    object: &Val<'js>,
    key: &str,
    fallback: i32,
) -> JsResult<'js, Val<'js>> {
    let value = property(scope, object, key)?;
    Ok(scope.int(js_i32(&value).unwrap_or(fallback)))
}

pub(super) fn bool_property<'js>(
    scope: &Scope<'js>,
    object: &Val<'js>,
    key: &str,
) -> JsResult<'js, bool> {
    Ok(property(scope, object, key)?.is_true())
}

pub(super) fn bool_property_value<'js>(
    scope: &Scope<'js>,
    object: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    Ok(scope.bool(bool_property(scope, object, key)?))
}

pub(super) fn string_property<'js>(
    scope: &Scope<'js>,
    object: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    let value = property(scope, object, key)?;
    if value.is_string() {
        Ok(value)
    } else {
        scope.string("")
    }
}

pub(super) fn nullable_string_property<'js>(
    scope: &Scope<'js>,
    object: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    let value = property(scope, object, key)?;
    if value.is_string() {
        Ok(value)
    } else {
        Ok(scope.null())
    }
}

pub(super) fn copy_string_array<'js>(
    scope: &Scope<'js>,
    source: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(source) = array(source) else {
        return Ok(empty_array(scope)?.into_val());
    };
    let output = scope.new_array()?;
    for index in 0..source.len() {
        let item = source.get(scope, index)?;
        let copied = if item.is_string() {
            item
        } else {
            scope.string("")?
        };
        output.set(scope, index, copied)?;
    }
    Ok(output.into_val())
}

pub(super) fn copy_any_array<'js>(
    scope: &Scope<'js>,
    source: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(source) = array(source) else {
        return Ok(empty_array(scope)?.into_val());
    };
    let output = scope.new_array()?;
    for index in 0..source.len() {
        output.set(scope, index, source.get(scope, index)?)?;
    }
    Ok(output.into_val())
}

pub(super) fn item_rows_property<'js>(
    scope: &Scope<'js>,
    object: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    let source = property(scope, object, key)?;
    item_rows(scope, &source)
}

pub(super) fn string_array_property<'js>(
    scope: &Scope<'js>,
    object: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    let source = property(scope, object, key)?;
    copy_string_array(scope, &source)
}

pub(super) fn tile_object<'js>(
    scope: &Scope<'js>,
    x: i32,
    z: i32,
    level: i32,
) -> JsResult<'js, Val<'js>> {
    let object = new_object(scope, ClientAdapterObjectShape::Tile)?;
    set_i32(scope, &object, "x", x)?;
    set_i32(scope, &object, "z", z)?;
    set_i32(scope, &object, "level", level)?;
    Ok(object.into_val())
}

pub(super) fn concat_arrays<'js>(
    scope: &Scope<'js>,
    left: &Val<'js>,
    right: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let output = scope.new_array()?;
    let mut at = 0;
    for source in [left, right] {
        let Some(source) = array(source) else {
            continue;
        };
        for index in 0..source.len() {
            output.set(scope, at, source.get(scope, index)?)?;
            at += 1;
        }
    }
    Ok(output.into_val())
}

pub(super) fn trim_string(value: &Val<'_>) -> String {
    value
        .as_rust_string()
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

pub(super) fn js_number<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, f64> {
    cb::number(scope, value)
}

pub(super) fn integer_at<'js>(
    scope: &Scope<'js>,
    source: &Val<'js>,
    index: u32,
) -> JsResult<'js, Option<i32>> {
    let value = indexed_value(scope, source, index)?;
    Ok(js_i32(&value))
}

/// `source[index]` of an array or a typed array (the posted grids); anything
/// else reads `undefined`.
pub(super) fn indexed_value<'js>(
    scope: &Scope<'js>,
    source: &Val<'js>,
    index: u32,
) -> JsResult<'js, Val<'js>> {
    if source.is_object() {
        return scope.to_object(source)?.get_index(scope, index);
    }
    Ok(scope.undefined())
}

pub(super) fn point_object<'js>(scope: &Scope<'js>, x: i32, y: i32) -> JsResult<'js, Val<'js>> {
    let object = new_object(scope, ClientAdapterObjectShape::Point)?;
    set_i32(scope, &object, "x", x)?;
    set_i32(scope, &object, "y", y)?;
    Ok(object.into_val())
}
