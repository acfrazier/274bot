//! Widget readers: widget lookup by id, the rows under a widget, shop and puzzle
//! inventories, side tabs, buttons by text, quest statuses and the make buttons.

use super::*;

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

/// One inventory row's `{ slot, id, name, count, ops, comId }` object, or `None` when the row is not an
/// item: a non-object or an array, or a negative slot or id.
fn item_row<'s>(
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

pub(super) fn widgets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let rows = property(scope, facts, "widgets")?;
    Ok(array(rows).unwrap_or_else(|| empty_array(scope)))
}

pub(super) fn widget_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    component_id: i32,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    if component_id < 0 {
        return Ok(None);
    }
    let rows = widgets(scope, facts)?;
    for index in 0..rows.length() {
        let row = rows
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        if object_i32(scope, row, "component_id")? == Some(component_id) {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

pub(super) fn widget_rows_under<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    root_id: i32,
) -> Result<Vec<v8::Local<'s, v8::Value>>, String> {
    let rows = widgets(scope, facts)?;
    let mut result = Vec::new();
    for index in 0..rows.length() {
        let row = rows
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        if root_id < 0 || object_i32(scope, row, "root_component_id")? == Some(root_id) {
            result.push(row);
        }
    }
    Ok(result)
}

pub(super) fn component_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    component_id: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(row) = widget_by_id(scope, facts, component_id)? else {
        return Ok(empty_array(scope).into());
    };
    item_rows_property(scope, row, "items")
}

pub(super) fn shop_inventory<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    component_id: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let component_id = js_i32(scope, component_id)?.unwrap_or(-1);
    component_items(scope, facts, component_id)
}

pub(super) fn puzzle_board_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    field: &str,
    fallback: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let board = property(scope, snapshot, "puzzle_board")?;
    number_property(scope, board, field, fallback)
}

pub(super) fn puzzle_board_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let board = property(scope, snapshot, "puzzle_board")?;
    item_rows_property(scope, board, "items")
}

pub(super) fn side_tab_interface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    tab: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(tab) = js_i32(scope, tab)? else {
        return Ok(v8::Integer::new(scope, -1).into());
    };
    let rows = property(scope, snapshot, "side_tab_ifaces")?;
    let Some(rows) = array(rows) else {
        return Ok(v8::Integer::new(scope, -1).into());
    };
    for index in 0..rows.length() {
        let row = rows
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        if object_i32(scope, row, "index")? == Some(tab) {
            let id = object_i32(scope, row, "id")?.unwrap_or(-1);
            return Ok(v8::Integer::new(scope, id).into());
        }
    }
    Ok(v8::Integer::new(scope, -1).into())
}

pub(super) fn if_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    component_id: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(component_id) = js_i32(scope, component_id)? else {
        return Ok(v8::null(scope).into());
    };
    let Some(row) = widget_by_id(scope, snapshot, component_id)? else {
        return Ok(v8::null(scope).into());
    };
    let text = property(scope, row, "text")?;
    if text.is_string() {
        Ok(text)
    } else {
        Ok(v8::null(scope).into())
    }
}

pub(super) fn close_button<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    root: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = js_i32(scope, root)?.unwrap_or(-1);
    for row in widget_rows_under(scope, facts, root)? {
        if object_i32(scope, row, "button_type")? == Some(3) {
            let component_id = object_i32(scope, row, "component_id")?.unwrap_or(-1);
            return Ok(v8::Integer::new(scope, component_id).into());
        }
    }
    Ok(v8::Integer::new(scope, -1).into())
}

pub(super) fn if_model_obj_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    component: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let component = js_i32(scope, component)?.unwrap_or(-1);
    let Some(row) = widget_by_id(scope, facts, component)? else {
        return Ok(v8::null(scope).into());
    };
    if object_i32(scope, row, "model_type")? == Some(4) {
        let id = object_i32(scope, row, "model_id")?.unwrap_or(0);
        Ok(v8::Integer::new(scope, id).into())
    } else {
        Ok(v8::null(scope).into())
    }
}

pub(super) fn button_by_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    root: v8::Local<'s, v8::Value>,
    label: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = js_i32(scope, root)?.unwrap_or(-1);
    let wanted = js_to_string(scope, label)?.to_lowercase();
    for row in widget_rows_under(scope, facts, root)? {
        let text = property(scope, row, "button_text")?;
        if text.is_string() && text.to_rust_string_lossy(scope).to_lowercase() == wanted {
            let component_id = object_i32(scope, row, "component_id")?.unwrap_or(-1);
            return Ok(v8::Integer::new(scope, component_id).into());
        }
    }
    Ok(v8::Integer::new(scope, -1).into())
}

pub(super) fn target_button_by_base<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    root: v8::Local<'s, v8::Value>,
    base: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = js_i32(scope, root)?.unwrap_or(-1);
    let wanted = js_to_string(scope, base)?.to_lowercase();
    for row in widget_rows_under(scope, facts, root)? {
        if object_i32(scope, row, "button_type")? != Some(2) {
            continue;
        }
        let target = property(scope, row, "target_base")?;
        if target.is_string() && target.to_rust_string_lossy(scope).to_lowercase() == wanted {
            let component_id = object_i32(scope, row, "component_id")?.unwrap_or(-1);
            return Ok(v8::Integer::new(scope, component_id).into());
        }
    }
    Ok(v8::Integer::new(scope, -1).into())
}

pub(super) fn main_skill_multi_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    item_rows_property(scope, snapshot, "main_make_items")
}

pub(super) fn quest_statuses<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = side_tab_interface_value(scope, snapshot, 2)?;
    if root < 0 {
        return Ok(empty_array(scope).into());
    }
    let result_rows = quest_name_rows(scope, facts, root)?;
    let output = v8::Array::new(scope, result_rows.len() as i32);
    for (index, (component_id, name, colour)) in result_rows.into_iter().enumerate() {
        let row = new_object(scope, ClientAdapterObjectShape::QuestStatus)?;
        set_i32(scope, row, "comId", component_id);
        set_key(scope, row, "name", name);
        set_i32(scope, row, "colour", colour);
        output
            .set_index(scope, index as u32, row.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

/// The named text rows under the quest tab, as `(component_id, name, colour)` in row order.
fn quest_name_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    root: i32,
) -> Result<Vec<(i32, v8::Local<'s, v8::Value>, i32)>, String> {
    let rows = widget_rows_under(scope, facts, root)?;
    let mut result_rows = Vec::new();
    for row in rows {
        if object_i32(scope, row, "type_")? != Some(4) {
            continue;
        }
        let name = property(scope, row, "text")?;
        if !name.is_string() || name.to_rust_string_lossy(scope).is_empty() {
            continue;
        }
        result_rows.push((
            object_i32(scope, row, "component_id")?.unwrap_or(-1),
            name,
            object_i32(scope, row, "colour")?.unwrap_or(0),
        ));
    }
    Ok(result_rows)
}

/// The quest-tab rows the host posted, for the v1 `Quests` shim. rs2b0t's `reader.questStatuses()`
/// is `[]` while the quest tab is not loaded (`ClientAdapter.ts:1615-1620`), so a snapshot that
/// posted no rows reads as an empty list here. The v2 page keeps its `null` for that state.
pub(crate) fn posted_quest_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let snapshot = snapshot(scope)?;
    let rows = property(scope, snapshot, "quest_statuses")?;
    Ok(if array(rows).is_some() {
        rows
    } else {
        empty_array(scope).into()
    })
}

pub(super) fn side_tab_interface_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    tab: i32,
) -> Result<i32, String> {
    let rows = property(scope, snapshot, "side_tab_ifaces")?;
    let Some(rows) = array(rows) else {
        return Ok(-1);
    };
    for index in 0..rows.length() {
        let row = rows
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        if object_i32(scope, row, "index")? == Some(tab) {
            return Ok(object_i32(scope, row, "id")?.unwrap_or(-1));
        }
    }
    Ok(-1)
}

pub(super) fn make_products<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let source = property(scope, snapshot, "make_products")?;
    let Some(source) = array(source) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, source.length() as i32);
    for index in 0..source.length() {
        let product = source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let result = new_object(scope, ClientAdapterObjectShape::MakeProduct)?;
        let obj = property(scope, product, "object_id")?;
        let name = property(scope, product, "name")?;
        let buttons = property(scope, product, "buttons")?;
        let buttons = copy_make_buttons(scope, buttons)?;
        set_key(scope, result, "obj", obj);
        set_key(scope, result, "name", name);
        set_key(scope, result, "buttons", buttons);
        output
            .set_index(scope, index, result.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn copy_make_buttons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(source) = array(source) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, source.length() as i32);
    for index in 0..source.length() {
        let button = source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let result = new_object(scope, ClientAdapterObjectShape::MakeButton)?;
        let qty = property(scope, button, "qty")?;
        let com_id = property(scope, button, "comId")?;
        set_key(scope, result, "qty", qty);
        set_key(scope, result, "comId", com_id);
        output
            .set_index(scope, index, result.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}
