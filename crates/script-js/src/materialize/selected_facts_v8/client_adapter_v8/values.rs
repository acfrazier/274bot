//! JS value readers and writers for the client adapter: property and array reads,
//! typed setters, string and item-row copies, and tile and point objects.

use super::*;

pub(crate) fn new_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shape: ClientAdapterObjectShape,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let cache = scope
        .get_slot::<Rc<RefCell<ClientAdapterObjectShapes>>>()
        .cloned()
        .ok_or_else(|| "ClientAdapter object shape cache is not installed".to_string())?;
    let template = {
        let cache = cache.borrow();
        let template = cache
            .templates
            .get(shape as usize)
            .ok_or_else(|| "ClientAdapter object shape index is invalid".to_string())?;
        v8::Local::new(scope, template)
    };
    template
        .new_instance(scope)
        .ok_or_else(|| "ClientAdapter object allocation failed".to_string())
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

pub(super) fn json_null<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    v8::null(scope).into()
}

pub(super) fn world_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let context = scope.get_current_context();
    let global: v8::Local<v8::Value> = context.global(scope).into();
    let host = property(scope, global, "__rs2b0t_host")?;
    let tile = property(scope, host, "tile")?;
    if !tile.is_null() && !tile.is_undefined() {
        return Ok(tile);
    }
    let tile = property(scope, snapshot, "here")?;
    if tile.is_null() || tile.is_undefined() {
        Ok(v8::null(scope).into())
    } else {
        Ok(tile)
    }
}

pub(super) fn property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if value.is_null() || value.is_undefined() {
        return Ok(v8::undefined(scope).into());
    }
    let object = value.to_object(scope).ok_or_else(|| PENDING.to_string())?;
    let key = v8_str(scope, key)?;
    object.get(scope, key).ok_or_else(|| PENDING.to_string())
}

pub(super) fn array(value: v8::Local<v8::Value>) -> Option<v8::Local<v8::Array>> {
    v8::Local::<v8::Array>::try_from(value).ok()
}

pub(super) fn array_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    index: u32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(array) = array(value) else {
        return Ok(v8::undefined(scope).into());
    };
    array
        .get_index(scope, index)
        .ok_or_else(|| PENDING.to_string())
}

pub(super) fn empty_array<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Array> {
    v8::Array::new(scope, 0)
}

pub(super) fn set_i32(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<v8::Object>,
    key: &str,
    value: i32,
) {
    let value = v8::Integer::new(scope, value);
    set_key(scope, object, key, value.into());
}

pub(super) fn set_bool(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<v8::Object>,
    key: &str,
    value: bool,
) {
    let value = v8::Boolean::new(scope, value);
    set_key(scope, object, key, value.into());
}

pub(super) fn set_number(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<v8::Object>,
    key: &str,
    value: f64,
) {
    let value = v8::Number::new(scope, value);
    set_key(scope, object, key, value.into());
}

pub(super) fn number_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Value>,
    key: &str,
    fallback: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let value = property(scope, object, key)?;
    let value = js_i32(scope, value)?.unwrap_or(fallback);
    Ok(v8::Integer::new(scope, value).into())
}

pub(super) fn bool_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<bool, String> {
    Ok(property(scope, object, key)?.is_true())
}

pub(super) fn bool_property_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let value = bool_property(scope, object, key)?;
    Ok(v8::Boolean::new(scope, value).into())
}

pub(super) fn string_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let value = property(scope, object, key)?;
    if value.is_string() {
        Ok(value)
    } else {
        Ok(v8::String::empty(scope).into())
    }
}

pub(super) fn nullable_string_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let value = property(scope, object, key)?;
    if value.is_string() {
        Ok(value)
    } else {
        Ok(v8::null(scope).into())
    }
}

pub(super) fn copy_string_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(source) = array(source) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, source.length() as i32);
    for index in 0..source.length() {
        let item = source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let copied = if item.is_string() {
            item
        } else {
            v8::String::empty(scope).into()
        };
        output
            .set_index(scope, index, copied)
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn copy_any_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(source) = array(source) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, source.length() as i32);
    for index in 0..source.length() {
        let value = source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        output
            .set_index(scope, index, value)
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn item_rows_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let source = property(scope, object, key)?;
    item_rows(scope, source)
}

pub(super) fn string_array_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let source = property(scope, object, key)?;
    copy_string_array(scope, source)
}

pub(super) fn tile_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: i32,
    z: i32,
    level: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::Tile)?;
    set_i32(scope, object, "x", x);
    set_i32(scope, object, "z", z);
    set_i32(scope, object, "level", level);
    Ok(object.into())
}

pub(super) fn concat_arrays<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let left = array(left).unwrap_or_else(|| empty_array(scope));
    let right = array(right).unwrap_or_else(|| empty_array(scope));
    let output = v8::Array::new(scope, (left.length() + right.length()) as i32);
    for index in 0..left.length() {
        let value = left
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        output
            .set_index(scope, index, value)
            .ok_or_else(|| PENDING.to_string())?;
    }
    for index in 0..right.length() {
        let value = right
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        output
            .set_index(scope, left.length() + index, value)
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn trim_string(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<v8::Value>) -> String {
    if value.is_string() {
        value.to_rust_string_lossy(scope).trim().to_string()
    } else {
        String::new()
    }
}

pub(super) fn js_number(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<f64, String> {
    value.number_value(scope).ok_or_else(|| PENDING.to_string())
}

pub(super) fn integer_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
    index: u32,
) -> Result<Option<i32>, String> {
    let value = indexed_value(scope, source, index)?;
    js_i32(scope, value)
}

pub(super) fn indexed_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
    index: u32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if let Some(source) = array(source) {
        return source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string());
    }
    if source.is_array_buffer_view() {
        let source = source.to_object(scope).ok_or_else(|| PENDING.to_string())?;
        return source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string());
    }
    Ok(v8::undefined(scope).into())
}

pub(super) fn point_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: i32,
    y: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::Point)?;
    set_i32(scope, object, "x", x);
    set_i32(scope, object, "y", y);
    Ok(object.into())
}
