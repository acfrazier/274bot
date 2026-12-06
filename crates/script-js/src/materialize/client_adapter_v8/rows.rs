use super::super::{js_i32, object_i32, set_key, PENDING};
use super::objects::{new_object, ClientAdapterObjectShape};
use super::values::{
    array, bool_property, copy_any_array, copy_string_array, empty_array, property, set_i32,
};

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

pub(super) fn modals<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::Modals)?;
    for (key, source) in [
        ("main", "main_modal_id"),
        ("chat", "chat_modal_id"),
        ("side", "side_modal_id"),
    ] {
        let value = property(scope, snapshot, source)?;
        let value = js_i32(scope, value)?.unwrap_or(-1);
        set_i32(scope, object, key, value);
    }
    Ok(object.into())
}

pub(super) fn chat_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let source = property(scope, snapshot, "chat_options")?;
    let Some(source) = array(source) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, source.length() as i32);
    for index in 0..source.length() {
        let row = source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let text = property(scope, row, "text")?;
        let id = property(scope, row, "comId")?;
        let id = js_i32(scope, id)?.unwrap_or(-1);
        let result = new_object(scope, ClientAdapterObjectShape::ChatOption)?;
        set_key(scope, result, "text", text);
        set_i32(scope, result, "comId", id);
        output
            .set_index(scope, index, result.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn modal_texts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Value>,
    key: &str,
    root_owner: Option<(v8::Local<'s, v8::Value>, &str)>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let pair = property(scope, owner, key)?;
    if pair.is_null() || pair.is_undefined() {
        return Ok(empty_array(scope).into());
    }
    if let Some((root_owner, root_key)) = root_owner {
        let expected = object_i32(scope, root_owner, root_key)?.unwrap_or(-1);
        let root = object_i32(scope, pair, "root")?.unwrap_or(-1);
        if root != expected || expected < 0 {
            return Ok(empty_array(scope).into());
        }
    }
    let texts = property(scope, pair, "texts")?;
    copy_string_array(scope, texts)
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

pub(super) fn item_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(source) = array(source) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, 0);
    let mut out_index = 0;
    for index in 0..source.length() {
        let row = source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let Some(item) = item_row(scope, row)? else {
            continue;
        };
        output
            .set_index(scope, out_index, item.into())
            .ok_or_else(|| PENDING.to_string())?;
        out_index += 1;
    }
    Ok(output.into())
}

/// One posted inventory row as the adapter object, or `None` when the row is
/// not an object or carries no usable slot/id.
pub(super) fn item_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
) -> Result<Option<v8::Local<'s, v8::Object>>, String> {
    if !row.is_object() || row.is_array() {
        return Ok(None);
    }
    let slot = object_i32(scope, row, "slot")?.unwrap_or(-1);
    let id = object_i32(scope, row, "id")?.unwrap_or(-1);
    if slot < 0 || id < 0 {
        return Ok(None);
    }
    let count = object_i32(scope, row, "count")?.unwrap_or(0);
    let component = object_i32(scope, row, "component_id")?.unwrap_or(-1);
    let name = property(scope, row, "name")?;
    let name = if name.is_string() {
        name
    } else {
        v8::null(scope).into()
    };
    let ops_value = property(scope, row, "ops")?;
    let ops = copy_any_array(scope, ops_value)?;
    let item = new_object(scope, ClientAdapterObjectShape::ItemRow)?;
    set_i32(scope, item, "slot", slot);
    set_i32(scope, item, "id", id);
    set_key(scope, item, "name", name);
    set_i32(scope, item, "count", count);
    set_key(scope, item, "ops", ops);
    set_i32(scope, item, "comId", component);
    Ok(Some(item))
}

pub(super) fn item_icon_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    id: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(v8::null(scope).into());
    }
    let Some(id) = js_i32(scope, id)? else {
        return Ok(v8::null(scope).into());
    };
    let Some(pixels) =
        api::snapshot::client_adapter_cache().and_then(|cache| cache.item_icon_pixels(id))
    else {
        return Ok(v8::null(scope).into());
    };
    let width = pixels.width();
    let height = pixels.height();
    let values = pixels.data();
    let data = icon_pixels_data(scope, values)?;
    let result = new_object(scope, ClientAdapterObjectShape::ItemIconPixels)?;
    set_i32(scope, result, "width", width);
    set_i32(scope, result, "height", height);
    set_key(scope, result, "data", data.into());
    Ok(result.into())
}

/// The icon pixels as a V8 `Int32Array` over a fresh `ArrayBuffer`.
pub(super) fn icon_pixels_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[i32],
) -> Result<v8::Local<'s, v8::Int32Array>, String> {
    let byte_len = values
        .len()
        .checked_mul(std::mem::size_of::<i32>())
        .ok_or_else(|| "item icon byte length".to_string())?;
    let buffer = v8::ArrayBuffer::new(scope, byte_len);
    if !values.is_empty() {
        let backing = buffer.get_backing_store();
        let Some(ptr) = backing.data() else {
            return Err("item icon backing store".to_string());
        };
        let dest = ptr.as_ptr() as *mut i32;
        for (index, value) in values.iter().enumerate() {
            // SAFETY: V8 allocated `byte_len` bytes and `values` supplies
            // exactly the corresponding number of native-endian i32 pixels.
            unsafe { dest.add(index).write_unaligned(*value) };
        }
    }
    v8::Int32Array::new(scope, buffer, 0, values.len())
        .ok_or_else(|| "item icon Int32Array".to_string())
}
