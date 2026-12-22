//! Combat and skill readers: the combat style labels and their selection by
//! varp, the stats, skills and chat.

use super::*;

pub(super) fn combat_level<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !bool_property(scope, snapshot, "ingame")? {
        return Ok(scope.int(0));
    }
    number_property(scope, snapshot, "combat_level", 0)
}

pub(super) fn varp<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    index: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(index) = js_i32(index) else {
        return Ok(scope.int(0));
    };
    let rows = property(scope, snapshot, "varps")?;
    let Some(rows) = array(&rows) else {
        return Ok(scope.int(0));
    };
    for at in 0..rows.len() {
        let row = rows.get(scope, at)?;
        if object_i32(scope, &row, "index")? == Some(index) {
            let value = object_i32(scope, &row, "value")?.unwrap_or(0);
            return Ok(scope.int(value));
        }
    }
    Ok(scope.int(0))
}

pub(super) fn stat<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    index: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let index_text = js_to_string(scope, index)?;
    let index = js_i32(index);
    let rows = property(scope, snapshot, "stats")?;
    let row = match index {
        Some(index) if index >= 0 => array_value(scope, &rows, index as usize)?,
        _ => scope.undefined(),
    };
    let stat_name = index
        .and_then(|index| usize::try_from(index).ok())
        .map(api::snapshot::stat_name)
        .filter(|name| !name.is_empty());
    let name = match stat_name {
        Some(name) => scope.string(name)?,
        None => scope.string(&format!("#{index_text}"))?,
    };
    let (effective, base, xp) = if row.is_object() {
        (
            object_i32(scope, &row, "effective")?.unwrap_or(0),
            object_i32(scope, &row, "base")?.unwrap_or(0),
            object_i32(scope, &row, "xp")?.unwrap_or(0),
        )
    } else {
        (0, 0, 0)
    };
    let result = new_object(scope, ClientAdapterObjectShape::Stat)?;
    set_key(scope, &result, "name", name)?;
    set_i32(scope, &result, "effective", effective)?;
    set_i32(scope, &result, "base", base)?;
    set_i32(scope, &result, "xp", xp)?;
    Ok(result.into_val())
}

pub(super) fn skill_used<'js>(scope: &Scope<'js>, index: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let used = js_i32(index)
        .and_then(|index| usize::try_from(index).ok())
        .is_some_and(api::snapshot::stat_used);
    Ok(scope.bool(used))
}

pub(super) fn skill_names<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let output = scope.new_array()?;
    for index in 0..api::snapshot::stat_count() {
        output.set(scope, index, scope.string(api::snapshot::stat_name(index))?)?;
    }
    Ok(output.into_val())
}

pub(super) fn skill_used_mask<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let output = scope.new_array()?;
    for index in 0..api::snapshot::stat_count() {
        output.set(scope, index, scope.bool(api::snapshot::stat_used(index)))?;
    }
    Ok(output.into_val())
}

pub(super) fn chat<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    count: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let count = cb::number(scope, count)?;
    let limit = chat_limit(count);
    let lines = property(scope, snapshot, "chat_lines")?;
    let Some(lines) = array(&lines) else {
        return Ok(empty_array(scope)?.into_val());
    };
    let output = scope.new_array()?;
    for (out_index, index) in (0..limit.min(lines.len())).enumerate() {
        let line = lines.get(scope, index)?;
        let text = property(scope, &line, "text")?;
        if text.is_null() {
            break;
        }
        let result = chat_line(scope, &line, text)?;
        output.set(scope, out_index, result.into_val())?;
    }
    Ok(output.into_val())
}

/// The number of chat lines a count asks for, clamped to `0..=100`.
fn chat_limit(count: f64) -> usize {
    if count.is_nan() || count <= 0.0 {
        0
    } else if count.is_infinite() || count >= 100.0 {
        100
    } else {
        count.ceil() as usize
    }
}

fn chat_line<'js>(scope: &Scope<'js>, line: &Val<'js>, text: Val<'js>) -> JsResult<'js, Obj<'js>> {
    let type_ = property(scope, line, "type")?;
    let username = property(scope, line, "username")?;
    let username = if username.is_null_or_undefined() {
        scope.null()
    } else {
        username
    };
    let result = new_object(scope, ClientAdapterObjectShape::ChatLine)?;
    set_key(scope, &result, "type", type_)?;
    set_key(scope, &result, "username", username)?;
    set_key(scope, &result, "text", text)?;
    Ok(result)
}

/// The combat tab's posted style rows (`mode`, `label`, `component_id`) when
/// `root` is the combat tab, `varp` is its mode varp and its component tree is
/// not in the posted widget facts. The widget facts walk only the shown side
/// tab (`api` `widget_roots`), but upstream's reader reads the loaded combat
/// tab whichever tab is shown. Rust posts these rows from the combat tab's own
/// tree (`host-play` `script_snapshot.rs`, `combat_style_labels`).
pub(super) fn combat_tab_style_rows<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    root: i32,
    varp: i32,
    posted_rows: usize,
) -> JsResult<'js, Option<Arr<'js>>> {
    if posted_rows > 0
        || varp != COMBAT_MODE_VARP
        || root < 0
        || side_tab_interface_value(scope, snapshot, COMBAT_SIDE_TAB)? != root
    {
        return Ok(None);
    }
    let rows = property(scope, snapshot, "combat_styles")?;
    Ok(array(&rows))
}

/// Content `varp` 43 (`com_mode`) selects the combat style, and side tab 0 is
/// the combat tab.
pub(super) const COMBAT_MODE_VARP: i32 = 43;

pub(super) const COMBAT_SIDE_TAB: i32 = 0;

/// The combat tab's posted root component, when the tab has loaded.
pub(super) fn combat_root<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    let root = side_tab_interface_value(scope, snapshot, COMBAT_SIDE_TAB)?;
    Ok((root >= 0).then(|| scope.int(root)))
}

/// The posted combat-tab style buttons, or `null` until the tab has loaded.
pub(super) fn combat_style_labels<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(root) = combat_root(scope, snapshot)? else {
        return Ok(scope.null());
    };
    let varp = scope.int(COMBAT_MODE_VARP);
    let labels = select_button_labels_by_varp(scope, snapshot, facts, &root, &varp)?;
    match array(&labels) {
        Some(rows) if rows.len() > 0 => Ok(labels),
        _ => Ok(scope.null()),
    }
}

/// The combat-tab button that selects style `mode`, or `null`.
pub(super) fn select_combat_mode<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
    mode: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(root) = combat_root(scope, snapshot)? else {
        return Ok(scope.null());
    };
    let varp = scope.int(COMBAT_MODE_VARP);
    let button = select_button_by_varp(scope, snapshot, facts, &root, &varp, mode)?;
    match js_i32(&button) {
        Some(id) if id != -1 => Ok(button),
        _ => Ok(scope.null()),
    }
}

pub(super) fn select_button_by_varp<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
    root: &Val<'js>,
    varp: &Val<'js>,
    value: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let root = js_i32(root).unwrap_or(-1);
    let varp = js_i32(varp).unwrap_or(i32::MIN);
    let value = js_i32(value).unwrap_or(i32::MIN);
    let rows = widget_rows_under(scope, facts, root)?;
    let component_id = match varp_button(scope, &rows, varp, value)? {
        Some(component_id) => component_id,
        None => style_button(scope, snapshot, root, varp, value, rows.len())?.unwrap_or(-1),
    };
    Ok(scope.int(component_id))
}

/// The component of the widget row whose script sets `varp` to `value`, if any.
fn varp_button<'js>(
    scope: &Scope<'js>,
    rows: &[Val<'js>],
    varp: i32,
    value: i32,
) -> JsResult<'js, Option<i32>> {
    for row in rows {
        if object_i32(scope, row, "button_type")? == Some(5)
            && object_i32(scope, row, "script_opcode")? == Some(5)
            && object_i32(scope, row, "script_varp")? == Some(varp)
            && object_i32(scope, row, "script_value")? == Some(value)
        {
            return Ok(Some(object_i32(scope, row, "component_id")?.unwrap_or(-1)));
        }
    }
    Ok(None)
}

/// The component of the posted combat style row whose mode is `value`, if any.
fn style_button<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    root: i32,
    varp: i32,
    value: i32,
    posted_rows: usize,
) -> JsResult<'js, Option<i32>> {
    let Some(styles) = combat_tab_style_rows(scope, snapshot, root, varp, posted_rows)? else {
        return Ok(None);
    };
    for index in 0..styles.len() {
        let style = styles.get(scope, index)?;
        if object_i32(scope, &style, "mode")? == Some(value) {
            return Ok(Some(
                object_i32(scope, &style, "component_id")?.unwrap_or(-1),
            ));
        }
    }
    Ok(None)
}

pub(super) fn select_button_labels_by_varp<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
    root: &Val<'js>,
    varp: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let root = js_i32(root).unwrap_or(-1);
    let varp = js_i32(varp).unwrap_or(i32::MIN);
    let rows = widget_rows_under(scope, facts, root)?;
    if let Some(styles) = combat_tab_style_rows(scope, snapshot, root, varp, rows.len())? {
        return Ok(style_labels(scope, &styles)?.into_val());
    }
    Ok(button_labels(scope, &rows, varp)?.into_val())
}

/// The labels of the posted combat style rows, in row order.
fn style_labels<'js>(scope: &Scope<'js>, styles: &Arr<'js>) -> JsResult<'js, Arr<'js>> {
    let output = scope.new_array()?;
    let mut out_index = 0;
    for index in 0..styles.len() {
        let style = styles.get(scope, index)?;
        let mode = object_i32(scope, &style, "mode")?.unwrap_or(0);
        let label = property(scope, &style, "label")?;
        let Some(text) = label.as_rust_string() else {
            continue;
        };
        if !is_combat_style_label(&text) {
            continue;
        }
        let item = new_object(scope, ClientAdapterObjectShape::SelectButtonLabel)?;
        set_i32(scope, &item, "mode", mode)?;
        set_key(scope, &item, "label", label)?;
        output.set(scope, out_index, item.into_val())?;
        out_index += 1;
    }
    Ok(output)
}

/// The labels of the varp's buttons, each named by the nearest style text in its band.
fn button_labels<'js>(scope: &Scope<'js>, rows: &[Val<'js>], varp: i32) -> JsResult<'js, Arr<'js>> {
    let buttons = varp_buttons(scope, rows, varp)?;
    let output = scope.new_array()?;
    let mut out_index = 0;
    for button in &buttons {
        let Some(label) = nearest_button_label(scope, rows, button)? else {
            continue;
        };
        let mode = object_i32(scope, button, "script_value")?.unwrap_or(0);
        let item = new_object(scope, ClientAdapterObjectShape::SelectButtonLabel)?;
        set_i32(scope, &item, "mode", mode)?;
        set_key(scope, &item, "label", scope.string(&label)?)?;
        output.set(scope, out_index, item.into_val())?;
        out_index += 1;
    }
    Ok(output)
}

/// The rows that script the varp to a value, sorted by band and column.
fn varp_buttons<'js>(
    scope: &Scope<'js>,
    rows: &[Val<'js>],
    varp: i32,
) -> JsResult<'js, Vec<Val<'js>>> {
    let mut buttons = Vec::new();
    for row in rows {
        if object_i32(scope, row, "button_type")? == Some(5)
            && object_i32(scope, row, "script_opcode")? == Some(5)
            && object_i32(scope, row, "script_varp")? == Some(varp)
            && object_i32(scope, row, "script_value")?.is_some()
        {
            buttons.push(row.clone());
        }
    }
    buttons.sort_by_key(|row| {
        (
            object_i32(scope, row, "y").ok().flatten().unwrap_or(0),
            object_i32(scope, row, "x").ok().flatten().unwrap_or(0),
            object_i32(scope, row, "component_id")
                .ok()
                .flatten()
                .unwrap_or(-1),
        )
    });
    Ok(buttons)
}

/// The text of the style row nearest a button's centre, within the button's band.
fn nearest_button_label<'js>(
    scope: &Scope<'js>,
    rows: &[Val<'js>],
    button: &Val<'js>,
) -> JsResult<'js, Option<String>> {
    let parent = object_i32(scope, button, "parent_id")?.unwrap_or(-1);
    let y = object_i32(scope, button, "y")?.unwrap_or(0);
    let height = object_i32(scope, button, "height")?.unwrap_or(0);
    let centre = f64::from(y) + f64::from(height) / 2.0;
    let mut best: Option<(f64, String)> = None;
    for candidate in rows {
        if object_i32(scope, candidate, "parent_id")? != Some(parent)
            || object_i32(scope, candidate, "type_")? != Some(4)
        {
            continue;
        }
        let text = property(scope, candidate, "text")?;
        let Some(label) = text.as_rust_string() else {
            continue;
        };
        if !is_combat_style_label(&label) {
            continue;
        }
        let text_y = f64::from(object_i32(scope, candidate, "y")?.unwrap_or(0));
        let text_height = f64::from(object_i32(scope, candidate, "height")?.unwrap_or(0));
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
