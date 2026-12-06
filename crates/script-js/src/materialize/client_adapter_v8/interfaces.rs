use super::super::{js_i32, js_to_string, object_i32, set_key, v8_str, PENDING};
use super::modals::{main_modal_button_near_text, modal_buttons, modal_close_observation};
use super::objects::{new_object, ClientAdapterObjectShape};
use super::rows::{item_rows_property, modal_texts, string_array_property};
use super::trade::{duel_offers, trade_confirm_offers, trade_confirm_ready};
use super::values::{
    array, bool_property_value, empty_array, json_null, nullable_string_property, number_property,
    property, set_i32, string_property,
};
use super::world::{collision_flags, last_walk_path_world, map_build_base, to_local, to_world};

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

/// The combat tab's posted style rows (`mode`, `label`, `component_id`) when
/// `root` is the combat tab, `varp` is its mode varp and its component tree is
/// not in the posted widget facts. The widget facts walk only the shown side
/// tab (`api` `widget_roots`), but upstream's reader reads the loaded combat
/// tab whichever tab is shown. Rust posts these rows from the combat tab's own
/// tree (`host-play` `script_snapshot.rs`, `combat_style_labels`).
pub(super) fn combat_tab_style_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    root: i32,
    varp: i32,
    posted_rows: usize,
) -> Result<Option<v8::Local<'s, v8::Array>>, String> {
    if posted_rows > 0
        || varp != COMBAT_MODE_VARP
        || root < 0
        || side_tab_interface_value(scope, snapshot, COMBAT_SIDE_TAB)? != root
    {
        return Ok(None);
    }
    let rows = property(scope, snapshot, "combat_styles")?;
    Ok(array(rows))
}

/// Content `varp` 43 (`com_mode`) selects the combat style, and side tab 0 is
/// the combat tab.
const COMBAT_MODE_VARP: i32 = 43;
const COMBAT_SIDE_TAB: i32 = 0;

/// The combat tab's posted root component, when the tab has loaded.
pub(super) fn combat_root<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let root = side_tab_interface_value(scope, snapshot, COMBAT_SIDE_TAB)?;
    Ok((root >= 0).then(|| v8::Integer::new(scope, root).into()))
}

/// The posted combat-tab style buttons, or `null` until the tab has loaded.
pub(super) fn combat_style_labels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(root) = combat_root(scope, snapshot)? else {
        return Ok(json_null(scope));
    };
    let varp = v8::Integer::new(scope, COMBAT_MODE_VARP).into();
    let labels = select_button_labels_by_varp(scope, snapshot, facts, root, varp)?;
    match array(labels) {
        Some(rows) if rows.length() > 0 => Ok(labels),
        _ => Ok(json_null(scope)),
    }
}

/// The combat-tab button that selects style `mode`, or `null`.
pub(super) fn select_combat_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    mode: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(root) = combat_root(scope, snapshot)? else {
        return Ok(json_null(scope));
    };
    let varp = v8::Integer::new(scope, COMBAT_MODE_VARP).into();
    let button = select_button_by_varp(scope, snapshot, facts, root, varp, mode)?;
    match js_i32(scope, button)? {
        Some(id) if id != -1 => Ok(button),
        _ => Ok(json_null(scope)),
    }
}

pub(super) fn is_combat_style_label(label: &str) -> bool {
    let label = label.trim();
    ["(accurate)", "(aggressive)", "(controlled)", "(defensive)"]
        .iter()
        .any(|style| label.eq_ignore_ascii_case(style))
}

pub(super) fn main_skill_multi_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    item_rows_property(scope, snapshot, "main_make_items")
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

pub(super) fn select_button_by_varp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    root: v8::Local<'s, v8::Value>,
    varp: v8::Local<'s, v8::Value>,
    value: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = js_i32(scope, root)?.unwrap_or(-1);
    let varp = js_i32(scope, varp)?.unwrap_or(i32::MIN);
    let value = js_i32(scope, value)?.unwrap_or(i32::MIN);
    let rows = widget_rows_under(scope, facts, root)?;
    if let Some(id) = varp_script_button_id(scope, &rows, varp, value)? {
        return Ok(v8::Integer::new(scope, id).into());
    }
    if let Some(id) = combat_style_button_id(scope, snapshot, root, varp, value, rows.len())? {
        return Ok(v8::Integer::new(scope, id).into());
    }
    Ok(v8::Integer::new(scope, -1).into())
}

/// The component id of the posted varp-script button (type 5, opcode 5) that
/// sets `varp` to `value`, when there is one.
pub(super) fn varp_script_button_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[v8::Local<'s, v8::Value>],
    varp: i32,
    value: i32,
) -> Result<Option<i32>, String> {
    for row in rows {
        if object_i32(scope, *row, "button_type")? == Some(5)
            && object_i32(scope, *row, "script_opcode")? == Some(5)
            && object_i32(scope, *row, "script_varp")? == Some(varp)
            && object_i32(scope, *row, "script_value")? == Some(value)
        {
            return Ok(Some(object_i32(scope, *row, "component_id")?.unwrap_or(-1)));
        }
    }
    Ok(None)
}

/// The component id of the combat-tab style row whose `mode` is `value`, when
/// the combat tab's own tree posted style rows.
pub(super) fn combat_style_button_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    root: i32,
    varp: i32,
    value: i32,
    posted_rows: usize,
) -> Result<Option<i32>, String> {
    let Some(styles) = combat_tab_style_rows(scope, snapshot, root, varp, posted_rows)? else {
        return Ok(None);
    };
    for index in 0..styles.length() {
        let style = styles
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        if object_i32(scope, style, "mode")? == Some(value) {
            return Ok(Some(
                object_i32(scope, style, "component_id")?.unwrap_or(-1),
            ));
        }
    }
    Ok(None)
}

pub(super) fn select_button_labels_by_varp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    root: v8::Local<'s, v8::Value>,
    varp: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = js_i32(scope, root)?.unwrap_or(-1);
    let varp = js_i32(scope, varp)?.unwrap_or(i32::MIN);
    let rows = widget_rows_under(scope, facts, root)?;
    if let Some(styles) = combat_tab_style_rows(scope, snapshot, root, varp, rows.len())? {
        return style_label_array(scope, styles);
    }
    let mut buttons = varp_script_buttons(scope, &rows, varp)?;
    buttons.sort_by_key(|row| style_button_sort_key(scope, *row));
    varp_label_array(scope, &rows, &buttons)
}

/// The `{mode, label}` rows for the combat tab's posted style rows, keeping
/// only rows whose label is a combat style label.
pub(super) fn style_label_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    styles: v8::Local<'s, v8::Array>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let output = v8::Array::new(scope, 0);
    let mut out_index = 0;
    for index in 0..styles.length() {
        let style = styles
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let mode = object_i32(scope, style, "mode")?.unwrap_or(0);
        let label = property(scope, style, "label")?;
        if !label.is_string() || !is_combat_style_label(&label.to_rust_string_lossy(scope)) {
            continue;
        }
        let item = new_object(scope, ClientAdapterObjectShape::SelectButtonLabel)?;
        set_i32(scope, item, "mode", mode);
        set_key(scope, item, "label", label);
        output
            .set_index(scope, out_index, item.into())
            .ok_or_else(|| PENDING.to_string())?;
        out_index += 1;
    }
    Ok(output.into())
}

/// The posted varp-script buttons (type 5, opcode 5, `script_varp` set to
/// `varp`, with a `script_value`), in row order.
pub(super) fn varp_script_buttons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[v8::Local<'s, v8::Value>],
    varp: i32,
) -> Result<Vec<v8::Local<'s, v8::Value>>, String> {
    let mut buttons = Vec::new();
    for row in rows {
        if object_i32(scope, *row, "button_type")? == Some(5)
            && object_i32(scope, *row, "script_opcode")? == Some(5)
            && object_i32(scope, *row, "script_varp")? == Some(varp)
            && object_i32(scope, *row, "script_value")?.is_some()
        {
            buttons.push(*row);
        }
    }
    Ok(buttons)
}

/// The `{y, x, component_id}` sort key for a candidate style button; read
/// errors fall back to the defaults, as the upstream reader does.
pub(super) fn style_button_sort_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
) -> (i32, i32, i32) {
    (
        object_i32(scope, row, "y").ok().flatten().unwrap_or(0),
        object_i32(scope, row, "x").ok().flatten().unwrap_or(0),
        object_i32(scope, row, "component_id")
            .ok()
            .flatten()
            .unwrap_or(-1),
    )
}

/// The `{mode, label}` rows for the varp-script buttons: each button's label
/// is the closest same-parent text row (type 4) whose centre lies inside the
/// button's vertical span.
pub(super) fn varp_label_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[v8::Local<'s, v8::Value>],
    buttons: &[v8::Local<'s, v8::Value>],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let output = v8::Array::new(scope, 0);
    let mut out_index = 0;
    for button in buttons {
        if let Some(label) = nearest_style_label(scope, rows, *button)? {
            let mode = object_i32(scope, *button, "script_value")?.unwrap_or(0);
            let label = v8_str(scope, &label)?;
            let item = new_object(scope, ClientAdapterObjectShape::SelectButtonLabel)?;
            set_i32(scope, item, "mode", mode);
            set_key(scope, item, "label", label);
            output
                .set_index(scope, out_index, item.into())
                .ok_or_else(|| PENDING.to_string())?;
            out_index += 1;
        }
    }
    Ok(output.into())
}

/// The label of the text row whose vertical centre is closest to the button's
/// centre while lying inside the button's span, when there is one.
pub(super) fn nearest_style_label<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[v8::Local<'s, v8::Value>],
    button: v8::Local<'s, v8::Value>,
) -> Result<Option<String>, String> {
    let parent = object_i32(scope, button, "parent_id")?.unwrap_or(-1);
    let y = object_i32(scope, button, "y")?.unwrap_or(0);
    let height = object_i32(scope, button, "height")?.unwrap_or(0);
    let centre = f64::from(y) + f64::from(height) / 2.0;
    let mut best: Option<(f64, String)> = None;
    for candidate in rows {
        if object_i32(scope, *candidate, "parent_id")? != Some(parent)
            || object_i32(scope, *candidate, "type_")? != Some(4)
        {
            continue;
        }
        let text = property(scope, *candidate, "text")?;
        if !text.is_string() {
            continue;
        }
        let label = text.to_rust_string_lossy(scope);
        if !is_combat_style_label(&label) {
            continue;
        }
        let text_y = f64::from(object_i32(scope, *candidate, "y")?.unwrap_or(0));
        let text_height = f64::from(object_i32(scope, *candidate, "height")?.unwrap_or(0));
        let text_centre = text_y + text_height / 2.0;
        if text_centre < f64::from(y) || text_centre > f64::from(y + height) {
            continue;
        }
        let distance = (text_centre - centre).abs();
        if best
            .as_ref()
            .is_none_or(|(best_distance, _)| distance < *best_distance)
        {
            best = Some((distance, label));
        }
    }
    Ok(best.map(|(_, label)| label))
}

/// The posted quest rows: the quest tab's button rows, as `(comId, name,
/// colour)` objects.
pub(super) fn quest_statuses<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = side_tab_interface_value(scope, snapshot, 2)?;
    if root < 0 {
        return Ok(empty_array(scope).into());
    }
    let rows = widget_rows_under(scope, facts, root)?;
    let rows = quest_status_rows(scope, rows)?;
    let output = quest_status_output(scope, rows)?;
    Ok(output.into())
}

/// The quest-tab rows that carry a button type and a non-empty name.
pub(super) fn quest_status_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: Vec<v8::Local<'s, v8::Value>>,
) -> Result<Vec<(i32, v8::Local<'s, v8::Value>, i32)>, String> {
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

/// One `QuestStatus` object per collected row.
pub(super) fn quest_status_output<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: Vec<(i32, v8::Local<'s, v8::Value>, i32)>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let output = v8::Array::new(scope, rows.len() as i32);
    for (index, (component_id, name, colour)) in rows.into_iter().enumerate() {
        let row = new_object(scope, ClientAdapterObjectShape::QuestStatus)?;
        set_i32(scope, row, "comId", component_id);
        set_key(scope, row, "name", name);
        set_i32(scope, row, "colour", colour);
        output
            .set_index(scope, index as u32, row.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output)
}

/// The posted world coordinates and interface rows: world/local transforms,
/// collision, walk path, login message, menus, shop and puzzle board.
pub(super) fn read_world_coords<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "toWorld" => Some(to_world(scope, snapshot, facts, args[0], args[1])?),
        "toLocal" => Some(to_local(scope, snapshot, facts, args[0], args[1])?),
        "collisionFlags" => Some(collision_flags(scope, snapshot, facts, args[0], args[1])?),
        "lastWalkPathWorld" => Some(last_walk_path_world(scope, facts, snapshot)?),
        "loginMessage" => Some(string_property(scope, facts, "login_message")?),
        "menuEntries" => Some(string_array_property(scope, facts, "menu_entries")?),
        "shopInv" => Some(shop_inventory(scope, facts, args[0])?),
        "puzzleBoardComId" => Some(puzzle_board_field(scope, snapshot, "component_id", -1)?),
        "puzzleBoard" => Some(puzzle_board_items(scope, snapshot)?),
        _ => None,
    };
    Ok(result)
}

/// The posted trade facts: offer state, both sides' offers and confirm state.
pub(super) fn read_trade_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    _args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "puzzleBoardSize" => Some(puzzle_board_field(scope, snapshot, "size", 0)?),
        "duelOffers" => Some(duel_offers(scope, snapshot, facts)?),
        "tradeOfferOpen" => Some(bool_property_value(scope, snapshot, "trade_offer_open")?),
        "tradeConfirmOpen" => Some(bool_property_value(scope, snapshot, "trade_confirm_open")?),
        "tradeMyOffer" => Some(item_rows_property(scope, snapshot, "trade_mine")?),
        "tradeTheirOffer" => Some(item_rows_property(scope, snapshot, "trade_theirs")?),
        "tradeSidePack" => Some(item_rows_property(scope, snapshot, "trade_side")?),
        "tradePartner" => Some(nullable_string_property(scope, snapshot, "trade_partner")?),
        "tradeConfirmOffers" => Some(trade_confirm_offers(scope, facts)?),
        _ => None,
    };
    Ok(result)
}

/// The posted button facts: modal close, modal buttons, button lookups and
/// the varp-select button readers.
pub(super) fn read_button_modal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "tradeConfirmReady" => Some(trade_confirm_ready(scope, facts)?),
        "closeButtonComId" => Some(close_button(scope, facts, args[0])?),
        "mainModalTexts" => Some(modal_texts(
            scope,
            snapshot,
            "main_modal_texts",
            Some((snapshot, "main_modal_id")),
        )?),
        "ifModelObjId" => Some(if_model_obj_id(scope, facts, args[0])?),
        "modalButtons" => Some(modal_buttons(scope, facts, args[0])?),
        "buttonByText" => Some(button_by_text(scope, facts, args[0], args[1])?),
        "targetButtonByBase" => Some(target_button_by_base(scope, facts, args[0], args[1])?),
        "selectButtonByVarp" => Some(select_button_by_varp(
            scope, snapshot, facts, args[0], args[1], args[2],
        )?),
        "selectButtonLabelsByVarp" => Some(select_button_labels_by_varp(
            scope, snapshot, facts, args[0], args[1],
        )?),
        _ => None,
    };
    Ok(result)
}

/// The posted interface facts: main modal, skill items, quest rows, side tab,
/// combat style labels, attachment, map build base and close observation.
pub(super) fn read_if_projection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "mainModalButtonNearText" => Some(main_modal_button_near_text(
            scope, snapshot, facts, args[0],
        )?),
        "mainSkillMultiItems" => Some(main_skill_multi_items(scope, snapshot)?),
        "questStatuses" => Some(quest_statuses(scope, snapshot, facts)?),
        "sideTabInterface" => Some(side_tab_interface(scope, snapshot, args[0])?),
        "combatStyleLabels" => Some(combat_style_labels(scope, snapshot, facts)?),
        "attached" => Some(bool_property_value(scope, facts, "attached")?),
        "mapBuildBase" => Some(map_build_base(scope, facts)?),
        "modalCloseObservation" => Some(modal_close_observation(scope, snapshot, facts)?),
        "ifText" => Some(if_text(scope, snapshot, args[0])?),
        _ => None,
    };
    Ok(result)
}
