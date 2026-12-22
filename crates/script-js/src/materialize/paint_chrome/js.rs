//! JS value helpers for the paint chrome: property reads and writes, string and
//! number conversion, record arrays, and the one-shot paint click marker.

use super::state::PanelRect;
use super::{DEFAULT_CHAR_W, TOPLEFT_H};
use crate::js_engine::{Arr, Obj, Scope, Val};
pub(super) use crate::materialize::js_values::{js_string, js_string_arg, js_string_array};

pub(super) fn js_property<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    name: &str,
) -> Result<Val<'js>, String> {
    if value.is_null_or_undefined() {
        return Ok(scope.undefined());
    }
    let object = scope
        .to_object(value)
        .map_err(|_| format!("paint property receiver `{name}`"))?;
    object
        .get(scope, name)
        .map_err(|_| format!("paint property read failed for `{name}`"))
}

pub(super) fn set_property<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    name: &str,
    value: Val<'js>,
) -> Result<(), String> {
    object
        .set(scope, name, value)
        .map_err(|_| format!("paint property write failed for `{name}`"))
}

fn paint_click_matches<'js>(scope: &Scope<'js>, click: &Val<'js>, expected: &str) -> bool {
    click.is_string() && js_string_arg(scope, click) == expected
}

pub(super) fn clear_paint_click<'js>(scope: &Scope<'js>, host: &Obj<'js>) -> Result<(), String> {
    set_property(scope, host, "paintClick", scope.null())
}

/// Consumes a pending paint click addressed to `expected`, returning whether
/// one was pending.
pub(super) fn consume_paint_click<'js>(
    scope: &Scope<'js>,
    host: &Val<'js>,
    expected: &str,
) -> Result<bool, String> {
    let host = host
        .as_obj()
        .ok_or_else(|| "paint click host is not an object".to_string())?;
    let click = js_property(scope, &host.as_val(), "paintClick")?;
    if !paint_click_matches(scope, &click, expected) {
        return Ok(false);
    }
    clear_paint_click(scope, &host)?;
    Ok(true)
}

pub(super) fn panel_rect<'js>(scope: &Scope<'js>, dock: &Val<'js>) -> Result<PanelRect, String> {
    if dock.is_null_or_undefined() || dock.is_string() {
        if dock.is_string() && js_string_arg(scope, dock) == "topleft" {
            return Ok(PanelRect {
                y: 6.0,
                w: 320.0,
                h: TOPLEFT_H as f64,
            });
        }
        return Ok(PanelRect::default());
    }
    let y = js_property(scope, dock, "y")?;
    let w = js_property(scope, dock, "w")?;
    let h = js_property(scope, dock, "h")?;
    Ok(PanelRect {
        y: js_number(scope, &y),
        w: js_number(scope, &w),
        h: js_number(scope, &h),
    })
}

pub(super) fn measure_char_width<'js>(scope: &Scope<'js>, ctx: &Val<'js>) -> f64 {
    let width = measured_zero_width(scope, ctx).unwrap_or(f64::NAN);
    if width == 0.0 || width.is_nan() {
        DEFAULT_CHAR_W
    } else {
        width
    }
}

fn measured_zero_width<'js>(scope: &Scope<'js>, ctx: &Val<'js>) -> Option<f64> {
    if ctx.is_null_or_undefined() {
        return None;
    }
    let measure = js_property(scope, ctx, "measureText").ok()?.as_fn()?;
    let zero = scope.string("0").ok()?;
    let result = measure.call(scope, ctx.clone(), &[zero]).ok()?;
    let width = js_property(scope, &result, "width").ok()?;
    Some(js_number(scope, &width))
}

pub(super) fn js_number<'js>(scope: &Scope<'js>, value: &Val<'js>) -> f64 {
    scope.to_js_number(value).unwrap_or(f64::NAN)
}

pub(super) fn js_string_units<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> Result<Vec<u16>, String> {
    scope
        .to_js_string(value)
        .map(|text| text.encode_utf16().collect())
        .map_err(|_| "paint text conversion failed".to_string())
}

pub(super) fn string_from_units<'js>(
    scope: &Scope<'js>,
    units: &[u16],
) -> Result<Val<'js>, String> {
    js_string(scope, &String::from_utf16_lossy(units))
}

pub(super) fn as_array<'js>(value: &Val<'js>, name: &str) -> Result<Arr<'js>, String> {
    value
        .as_arr()
        .ok_or_else(|| format!("expected paint {name} array"))
}

pub(super) fn record_lines<'js>(scope: &Scope<'js>, record: &Val<'js>) -> Result<Arr<'js>, String> {
    let value = js_property(scope, record, "lines")?;
    as_array(&value, "record lines")
}

pub(super) fn record_buttons<'js>(
    scope: &Scope<'js>,
    record: &Val<'js>,
) -> Result<Arr<'js>, String> {
    let value = js_property(scope, record, "buttons")?;
    as_array(&value, "record buttons")
}

pub(super) fn push_value<'js>(
    scope: &Scope<'js>,
    array: &Arr<'js>,
    value: Val<'js>,
) -> Result<(), String> {
    array
        .set(scope, array.len(), value)
        .map_err(|_| "paint line append failed".to_string())
}

pub(super) fn push_units<'js>(
    scope: &Scope<'js>,
    lines: &Arr<'js>,
    units: &[u16],
) -> Result<(), String> {
    let value = string_from_units(scope, units)?;
    push_value(scope, lines, value)
}

pub(super) fn push_line<'js>(
    scope: &Scope<'js>,
    lines: &Arr<'js>,
    text: &str,
) -> Result<(), String> {
    let value = js_string(scope, text)?;
    push_value(scope, lines, value)
}

pub(crate) fn js_opt_i32<'js>(scope: &Scope<'js>, value: &Val<'js>, default: i32) -> i32 {
    if value.is_null_or_undefined() {
        return default;
    }
    scope
        .to_js_number(value)
        .ok()
        .filter(|n| n.is_finite())
        .map(|n| n.trunc() as i32)
        .unwrap_or(default)
}

pub(super) fn js_string_array_value<'js>(
    scope: &Scope<'js>,
    lines: &[String],
) -> Result<Val<'js>, String> {
    let items = lines
        .iter()
        .map(|line| js_string(scope, line))
        .collect::<Result<Vec<_>, _>>()?;
    scope
        .new_array_from(&items)
        .map(Arr::into_val)
        .map_err(|_| "paint array allocation failed".to_string())
}

pub(super) fn js_cell_rows<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> Result<Vec<Vec<String>>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .as_arr()
        .ok_or_else(|| "expected statGrid rows".to_string())?;
    let len = arr.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let item = arr
            .get(scope, i)
            .map_err(|_| "statGrid row get failed".to_string())?;
        out.push(js_cell_row(scope, &item)?);
    }
    Ok(out)
}

fn js_cell_row<'js>(scope: &Scope<'js>, value: &Val<'js>) -> Result<Vec<String>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .as_arr()
        .ok_or_else(|| "expected statGrid row".to_string())?;
    let len = arr.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let item = arr
            .get(scope, i)
            .map_err(|_| "statGrid cell get failed".to_string())?;
        out.push(js_cell_text(scope, &item));
    }
    Ok(out)
}

fn js_cell_text<'js>(scope: &Scope<'js>, value: &Val<'js>) -> String {
    if value.is_null_or_undefined() {
        return String::new();
    }
    if value.is_string() {
        return js_string_arg(scope, value);
    }
    if let Ok(obj) = scope.to_object(value) {
        if let Ok(text) = obj.get(scope, "text") {
            if !text.is_null_or_undefined() {
                return js_string_arg(scope, &text);
            }
        }
    }
    js_string_arg(scope, value)
}
