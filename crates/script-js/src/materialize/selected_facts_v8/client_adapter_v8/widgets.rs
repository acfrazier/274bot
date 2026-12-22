//! Widget readers: widget lookup by id, the rows under a widget, shop and puzzle
//! inventories, side tabs, buttons by text, quest statuses and the make buttons.

use super::*;

pub(super) fn item_rows<'js>(scope: &Scope<'js>, source: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let Some(source) = array(source) else {
        return Ok(empty_array(scope)?.into_val());
    };
    let output = scope.new_array()?;
    let mut out_index = 0;
    for index in 0..source.len() {
        let row = source.get(scope, index)?;
        let Some(item) = item_row(scope, &row)? else {
            continue;
        };
        output.set(scope, out_index, item.into_val())?;
        out_index += 1;
    }
    Ok(output.into_val())
}

/// One inventory row's `{ slot, id, name, count, ops, comId }` object, or `None` when the row is not an
/// item: a non-object or an array, or a negative slot or id.
fn item_row<'js>(scope: &Scope<'js>, row: &Val<'js>) -> JsResult<'js, Option<Obj<'js>>> {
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
    let name = if name.is_string() { name } else { scope.null() };
    let ops_value = property(scope, row, "ops")?;
    let ops = copy_any_array(scope, &ops_value)?;
    let item = new_object(scope, ClientAdapterObjectShape::ItemRow)?;
    set_i32(scope, &item, "slot", slot)?;
    set_i32(scope, &item, "id", id)?;
    set_key(scope, &item, "name", name)?;
    set_i32(scope, &item, "count", count)?;
    set_key(scope, &item, "ops", ops)?;
    set_i32(scope, &item, "comId", component)?;
    Ok(Some(item))
}

pub(super) fn widgets<'js>(scope: &Scope<'js>, facts: &Val<'js>) -> JsResult<'js, Arr<'js>> {
    let rows = property(scope, facts, "widgets")?;
    match array(&rows) {
        Some(rows) => Ok(rows),
        None => empty_array(scope),
    }
}

pub(super) fn widget_by_id<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    component_id: i32,
) -> JsResult<'js, Option<Val<'js>>> {
    if component_id < 0 {
        return Ok(None);
    }
    let rows = widgets(scope, facts)?;
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        if object_i32(scope, &row, "component_id")? == Some(component_id) {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

pub(super) fn widget_rows_under<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    root_id: i32,
) -> JsResult<'js, Vec<Val<'js>>> {
    let rows = widgets(scope, facts)?;
    let mut result = Vec::new();
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        if root_id < 0 || object_i32(scope, &row, "root_component_id")? == Some(root_id) {
            result.push(row);
        }
    }
    Ok(result)
}

pub(super) fn component_items<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    component_id: i32,
) -> JsResult<'js, Val<'js>> {
    let Some(row) = widget_by_id(scope, facts, component_id)? else {
        return Ok(empty_array(scope)?.into_val());
    };
    item_rows_property(scope, &row, "items")
}

pub(super) fn shop_inventory<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    component_id: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let component_id = js_i32(component_id).unwrap_or(-1);
    component_items(scope, facts, component_id)
}

pub(super) fn puzzle_board_field<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    field: &str,
    fallback: i32,
) -> JsResult<'js, Val<'js>> {
    let board = property(scope, snapshot, "puzzle_board")?;
    number_property(scope, &board, field, fallback)
}

pub(super) fn puzzle_board_items<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let board = property(scope, snapshot, "puzzle_board")?;
    item_rows_property(scope, &board, "items")
}

pub(super) fn side_tab_interface<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    tab: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(tab) = js_i32(tab) else {
        return Ok(scope.int(-1));
    };
    Ok(scope.int(side_tab_interface_value(scope, snapshot, tab)?))
}

pub(super) fn if_text<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    component_id: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(component_id) = js_i32(component_id) else {
        return Ok(scope.null());
    };
    let Some(row) = widget_by_id(scope, snapshot, component_id)? else {
        return Ok(scope.null());
    };
    let text = property(scope, &row, "text")?;
    if text.is_string() {
        Ok(text)
    } else {
        Ok(scope.null())
    }
}

pub(super) fn close_button<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    root: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let root = js_i32(root).unwrap_or(-1);
    for row in widget_rows_under(scope, facts, root)? {
        if object_i32(scope, &row, "button_type")? == Some(3) {
            let component_id = object_i32(scope, &row, "component_id")?.unwrap_or(-1);
            return Ok(scope.int(component_id));
        }
    }
    Ok(scope.int(-1))
}

pub(super) fn if_model_obj_id<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    component: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let component = js_i32(component).unwrap_or(-1);
    let Some(row) = widget_by_id(scope, facts, component)? else {
        return Ok(scope.null());
    };
    if object_i32(scope, &row, "model_type")? == Some(4) {
        let id = object_i32(scope, &row, "model_id")?.unwrap_or(0);
        Ok(scope.int(id))
    } else {
        Ok(scope.null())
    }
}

pub(super) fn button_by_text<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    root: &Val<'js>,
    label: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let root = js_i32(root).unwrap_or(-1);
    let wanted = js_to_string(scope, label)?.to_lowercase();
    for row in widget_rows_under(scope, facts, root)? {
        let text = property(scope, &row, "button_text")?;
        if text
            .as_rust_string()
            .is_some_and(|text| text.to_lowercase() == wanted)
        {
            let component_id = object_i32(scope, &row, "component_id")?.unwrap_or(-1);
            return Ok(scope.int(component_id));
        }
    }
    Ok(scope.int(-1))
}

pub(super) fn target_button_by_base<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    root: &Val<'js>,
    base: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let root = js_i32(root).unwrap_or(-1);
    let wanted = js_to_string(scope, base)?.to_lowercase();
    for row in widget_rows_under(scope, facts, root)? {
        if object_i32(scope, &row, "button_type")? != Some(2) {
            continue;
        }
        let target = property(scope, &row, "target_base")?;
        if target
            .as_rust_string()
            .is_some_and(|target| target.to_lowercase() == wanted)
        {
            let component_id = object_i32(scope, &row, "component_id")?.unwrap_or(-1);
            return Ok(scope.int(component_id));
        }
    }
    Ok(scope.int(-1))
}

pub(super) fn main_skill_multi_items<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    item_rows_property(scope, snapshot, "main_make_items")
}

pub(super) fn quest_statuses<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let root = side_tab_interface_value(scope, snapshot, 2)?;
    if root < 0 {
        return Ok(empty_array(scope)?.into_val());
    }
    let output = scope.new_array()?;
    for (index, (component_id, name, colour)) in
        quest_name_rows(scope, facts, root)?.into_iter().enumerate()
    {
        let row = new_object(scope, ClientAdapterObjectShape::QuestStatus)?;
        set_i32(scope, &row, "comId", component_id)?;
        set_key(scope, &row, "name", name)?;
        set_i32(scope, &row, "colour", colour)?;
        output.set(scope, index, row.into_val())?;
    }
    Ok(output.into_val())
}

/// The named text rows under the quest tab, as `(component_id, name, colour)` in row order.
fn quest_name_rows<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    root: i32,
) -> JsResult<'js, Vec<(i32, Val<'js>, i32)>> {
    let rows = widget_rows_under(scope, facts, root)?;
    let mut result_rows = Vec::new();
    for row in &rows {
        if object_i32(scope, row, "type_")? != Some(4) {
            continue;
        }
        let name = property(scope, row, "text")?;
        if !name.as_rust_string().is_some_and(|name| !name.is_empty()) {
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
pub(crate) fn posted_quest_rows<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let snapshot = snapshot(scope)?;
    let rows = property(scope, &snapshot, "quest_statuses")?;
    if array(&rows).is_some() {
        Ok(rows)
    } else {
        Ok(empty_array(scope)?.into_val())
    }
}

pub(super) fn side_tab_interface_value<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    tab: i32,
) -> JsResult<'js, i32> {
    let rows = property(scope, snapshot, "side_tab_ifaces")?;
    let Some(rows) = array(&rows) else {
        return Ok(-1);
    };
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        if object_i32(scope, &row, "index")? == Some(tab) {
            return Ok(object_i32(scope, &row, "id")?.unwrap_or(-1));
        }
    }
    Ok(-1)
}

pub(super) fn make_products<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let source = property(scope, snapshot, "make_products")?;
    let Some(source) = array(&source) else {
        return Ok(empty_array(scope)?.into_val());
    };
    let output = scope.new_array()?;
    for index in 0..source.len() {
        let product = source.get(scope, index)?;
        let result = new_object(scope, ClientAdapterObjectShape::MakeProduct)?;
        let obj = property(scope, &product, "object_id")?;
        let name = property(scope, &product, "name")?;
        let buttons = property(scope, &product, "buttons")?;
        let buttons = copy_make_buttons(scope, &buttons)?;
        set_key(scope, &result, "obj", obj)?;
        set_key(scope, &result, "name", name)?;
        set_key(scope, &result, "buttons", buttons)?;
        output.set(scope, index, result.into_val())?;
    }
    Ok(output.into_val())
}

pub(super) fn copy_make_buttons<'js>(
    scope: &Scope<'js>,
    source: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(source) = array(source) else {
        return Ok(empty_array(scope)?.into_val());
    };
    let output = scope.new_array()?;
    for index in 0..source.len() {
        let button = source.get(scope, index)?;
        let result = new_object(scope, ClientAdapterObjectShape::MakeButton)?;
        let qty = property(scope, &button, "qty")?;
        let com_id = property(scope, &button, "comId")?;
        set_key(scope, &result, "qty", qty)?;
        set_key(scope, &result, "comId", com_id)?;
        output.set(scope, index, result.into_val())?;
    }
    Ok(output.into_val())
}
