//! Combat and skill readers: the combat style labels and their selection by
//! varp, the stats, skills and chat.

use super::*;

pub(super) fn combat_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !bool_property(scope, snapshot, "ingame")? {
        return Ok(v8::Integer::new(scope, 0).into());
    }
    number_property(scope, snapshot, "combat_level", 0)
}

pub(super) fn varp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    index: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(index) = js_i32(scope, index)? else {
        return Ok(v8::Integer::new(scope, 0).into());
    };
    let rows = property(scope, snapshot, "varps")?;
    let Some(rows) = array(rows) else {
        return Ok(v8::Integer::new(scope, 0).into());
    };
    for at in 0..rows.length() {
        let row = rows
            .get_index(scope, at)
            .ok_or_else(|| PENDING.to_string())?;
        if object_i32(scope, row, "index")? == Some(index) {
            let value = object_i32(scope, row, "value")?.unwrap_or(0);
            return Ok(v8::Integer::new(scope, value).into());
        }
    }
    Ok(v8::Integer::new(scope, 0).into())
}

pub(super) fn stat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    index: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let index_text = js_to_string(scope, index)?;
    let index = js_i32(scope, index)?;
    let rows = property(scope, snapshot, "stats")?;
    let row = match index {
        Some(index) if index >= 0 => array_value(scope, rows, index as u32)?,
        _ => v8::undefined(scope).into(),
    };
    let stat_name = index
        .and_then(|index| usize::try_from(index).ok())
        .map(api::snapshot::stat_name)
        .filter(|name| !name.is_empty());
    let name = match stat_name {
        Some(name) => v8_str(scope, name)?,
        None => v8_str(scope, &format!("#{index_text}"))?,
    };
    let (effective, base, xp) = if !row.is_null() && !row.is_undefined() && row.is_object() {
        (
            object_i32(scope, row, "effective")?.unwrap_or(0),
            object_i32(scope, row, "base")?.unwrap_or(0),
            object_i32(scope, row, "xp")?.unwrap_or(0),
        )
    } else {
        (0, 0, 0)
    };
    let result = new_object(scope, ClientAdapterObjectShape::Stat)?;
    set_key(scope, result, "name", name);
    set_i32(scope, result, "effective", effective);
    set_i32(scope, result, "base", base);
    set_i32(scope, result, "xp", xp);
    Ok(result.into())
}

pub(super) fn skill_used<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let used = js_i32(scope, index)?
        .and_then(|index| usize::try_from(index).ok())
        .is_some_and(api::snapshot::stat_used);
    Ok(v8::Boolean::new(scope, used).into())
}

pub(super) fn skill_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let count = api::snapshot::stat_count();
    let length =
        i32::try_from(count).map_err(|_| "skill count exceeds V8 array limit".to_string())?;
    let output = v8::Array::new(scope, length);
    for index in 0..count {
        let name = v8_str(scope, api::snapshot::stat_name(index))?;
        let index =
            u32::try_from(index).map_err(|_| "skill index exceeds V8 array limit".to_string())?;
        output
            .set_index(scope, index, name)
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn skill_used_mask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let count = api::snapshot::stat_count();
    let length =
        i32::try_from(count).map_err(|_| "skill count exceeds V8 array limit".to_string())?;
    let output = v8::Array::new(scope, length);
    for index in 0..count {
        let used = v8::Boolean::new(scope, api::snapshot::stat_used(index));
        let index =
            u32::try_from(index).map_err(|_| "skill index exceeds V8 array limit".to_string())?;
        output
            .set_index(scope, index, used.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn chat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let count = count.number_value(scope).unwrap_or(f64::NAN);
    let limit = chat_limit(count);
    let lines = property(scope, snapshot, "chat_lines")?;
    let Some(lines) = array(lines) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, 0);
    for (out_index, index) in (0..limit.min(lines.length())).enumerate() {
        let line = lines
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let text = property(scope, line, "text")?;
        if text.is_null() {
            break;
        }
        let result = chat_line(scope, line, text)?;
        output
            .set_index(scope, out_index as u32, result.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

/// The number of chat lines a count asks for, clamped to `0..=100`.
fn chat_limit(count: f64) -> u32 {
    if count.is_nan() || count <= 0.0 {
        0
    } else if count.is_infinite() || count >= 100.0 {
        100
    } else {
        count.ceil() as u32
    }
}

fn chat_line<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    line: v8::Local<'s, v8::Value>,
    text: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let type_ = property(scope, line, "type")?;
    let username = property(scope, line, "username")?;
    let username = if username.is_null() || username.is_undefined() {
        v8::null(scope).into()
    } else {
        username
    };
    let result = new_object(scope, ClientAdapterObjectShape::ChatLine)?;
    set_key(scope, result, "type", type_);
    set_key(scope, result, "username", username);
    set_key(scope, result, "text", text);
    Ok(result)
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
pub(super) const COMBAT_MODE_VARP: i32 = 43;

pub(super) const COMBAT_SIDE_TAB: i32 = 0;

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
    let component_id = match varp_button(scope, &rows, varp, value)? {
        Some(component_id) => component_id,
        None => style_button(scope, snapshot, root, varp, value, rows.len())?.unwrap_or(-1),
    };
    Ok(v8::Integer::new(scope, component_id).into())
}

/// The component of the widget row whose script sets `varp` to `value`, if any.
fn varp_button<'s>(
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

/// The component of the posted combat style row whose mode is `value`, if any.
fn style_button<'s>(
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
        return Ok(style_labels(scope, styles)?.into());
    }
    Ok(button_labels(scope, &rows, varp)?.into())
}

/// The labels of the posted combat style rows, in row order.
fn style_labels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    styles: v8::Local<'s, v8::Array>,
) -> Result<v8::Local<'s, v8::Array>, String> {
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
    Ok(output)
}

/// The labels of the varp's buttons, each named by the nearest style text in its band.
fn button_labels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[v8::Local<'s, v8::Value>],
    varp: i32,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let buttons = varp_buttons(scope, rows, varp)?;
    let output = v8::Array::new(scope, 0);
    let mut out_index = 0;
    for button in buttons {
        let Some(label) = nearest_button_label(scope, rows, button)? else {
            continue;
        };
        let mode = object_i32(scope, button, "script_value")?.unwrap_or(0);
        let label = v8_str(scope, &label)?;
        let item = new_object(scope, ClientAdapterObjectShape::SelectButtonLabel)?;
        set_i32(scope, item, "mode", mode);
        set_key(scope, item, "label", label);
        output
            .set_index(scope, out_index, item.into())
            .ok_or_else(|| PENDING.to_string())?;
        out_index += 1;
    }
    Ok(output)
}

/// The rows that script the varp to a value, sorted by band and column.
fn varp_buttons<'s>(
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
    buttons.sort_by_key(|row| {
        (
            object_i32(scope, *row, "y").ok().flatten().unwrap_or(0),
            object_i32(scope, *row, "x").ok().flatten().unwrap_or(0),
            object_i32(scope, *row, "component_id")
                .ok()
                .flatten()
                .unwrap_or(-1),
        )
    });
    Ok(buttons)
}

/// The text of the style row nearest a button's centre, within the button's band.
fn nearest_button_label<'s>(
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

pub(super) fn is_combat_style_label(label: &str) -> bool {
    let label = label.trim();
    ["(accurate)", "(aggressive)", "(controlled)", "(defensive)"]
        .iter()
        .any(|style| label.eq_ignore_ascii_case(style))
}
