//! JS value helpers for the paint chrome: property reads and writes, string and
//! number conversion, record arrays, and the one-shot paint click marker.

use super::state::PanelRect;
use super::{DEFAULT_CHAR_W, TOPLEFT_H};
pub(super) use crate::materialize::js_values::{js_string, js_string_arg, js_string_array};

pub(super) fn js_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    name: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if value.is_null_or_undefined() {
        return Ok(v8::undefined(scope).into());
    }
    let object = value
        .to_object(scope)
        .ok_or_else(|| format!("paint property receiver `{name}`"))?;
    let key = v8::String::new(scope, name)
        .ok_or_else(|| "paint property key allocation failed".to_string())?;
    object
        .get(scope, key.into())
        .ok_or_else(|| format!("paint property read failed for `{name}`"))
}

pub(super) fn set_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    value: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    let key = v8::String::new(scope, name)
        .ok_or_else(|| "paint property key allocation failed".to_string())?;
    object
        .set(scope, key.into(), value)
        .ok_or_else(|| format!("paint property write failed for `{name}`"))?;
    Ok(())
}

fn paint_click_matches(
    scope: &mut v8::PinScope,
    click: v8::Local<v8::Value>,
    expected: &str,
) -> bool {
    click.is_string() && js_string_arg(scope, click) == expected
}

pub(super) fn clear_paint_click<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: v8::Local<'s, v8::Object>,
) -> Result<(), String> {
    let null = v8::null(scope).into();
    set_property(scope, host, "paintClick", null)
}

/// Consumes a pending paint click addressed to `expected`, returning whether
/// one was pending.
pub(super) fn consume_paint_click<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: v8::Local<'s, v8::Value>,
    expected: &str,
) -> Result<bool, String> {
    let host = v8::Local::<v8::Object>::try_from(host)
        .map_err(|_| "paint click host is not an object".to_string())?;
    let click = js_property(scope, host.into(), "paintClick")?;
    if !paint_click_matches(scope, click, expected) {
        return Ok(false);
    }
    clear_paint_click(scope, host)?;
    Ok(true)
}

pub(super) fn panel_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dock: v8::Local<'s, v8::Value>,
) -> Result<PanelRect, String> {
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
        y: js_number(scope, y),
        w: js_number(scope, w),
        h: js_number(scope, h),
    })
}

pub(super) fn measure_char_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Value>,
) -> f64 {
    let width = measured_zero_width(scope, ctx).unwrap_or(f64::NAN);
    if width == 0.0 || width.is_nan() {
        DEFAULT_CHAR_W
    } else {
        width
    }
}

fn measured_zero_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx: v8::Local<'s, v8::Value>,
) -> Option<f64> {
    if ctx.is_null_or_undefined() {
        return None;
    }
    let measure = js_property(scope, ctx, "measureText").ok()?;
    let measure = v8::Local::<v8::Function>::try_from(measure).ok()?;
    let zero = v8::String::new(scope, "0")?;
    let result = measure.call(scope, ctx, &[zero.into()])?;
    let width = js_property(scope, result, "width").ok()?;
    Some(js_number(scope, width))
}

pub(super) fn js_number(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> f64 {
    value.number_value(scope).unwrap_or(f64::NAN)
}

pub(super) fn js_string_units(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<u16>, String> {
    let string = value
        .to_string(scope)
        .ok_or_else(|| "paint text conversion failed".to_string())?;
    let mut units = vec![0; string.length()];
    string.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
    Ok(units)
}

pub(super) fn string_from_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    units: &[u16],
) -> Result<v8::Local<'s, v8::Value>, String> {
    v8::String::new_from_two_byte(scope, units, v8::NewStringType::Normal)
        .map(Into::into)
        .ok_or_else(|| "paint text allocation failed".to_string())
}

pub(super) fn as_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    name: &str,
) -> Result<v8::Local<'s, v8::Array>, String> {
    value
        .to_object(scope)
        .and_then(|object| v8::Local::<v8::Array>::try_from(object).ok())
        .ok_or_else(|| format!("expected paint {name} array"))
}

pub(super) fn record_lines<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    record: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let value = js_property(scope, record, "lines")?;
    as_array(scope, value, "record lines")
}

pub(super) fn record_buttons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    record: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let value = js_property(scope, record, "buttons")?;
    as_array(scope, value, "record buttons")
}

pub(super) fn push_units(
    scope: &mut v8::PinScope,
    lines: v8::Local<v8::Array>,
    units: &[u16],
) -> Result<(), String> {
    let value = string_from_units(scope, units)?;
    lines
        .set_index(scope, lines.length(), value)
        .ok_or_else(|| "paint line append failed".to_string())?;
    Ok(())
}

pub(super) fn push_line(
    scope: &mut v8::PinScope,
    lines: v8::Local<v8::Array>,
    text: &str,
) -> Result<(), String> {
    let value = js_string(scope, text)?;
    lines
        .set_index(scope, lines.length(), value)
        .ok_or_else(|| "paint line append failed".to_string())?;
    Ok(())
}

pub(super) fn js_truthy(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> bool {
    value.boolean_value(scope)
}

pub(crate) fn js_opt_i32(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    default: i32,
) -> i32 {
    if value.is_null_or_undefined() {
        return default;
    }
    value
        .number_value(scope)
        .filter(|n| n.is_finite())
        .map(|n| n.trunc() as i32)
        .unwrap_or(default)
}

pub(super) fn js_string_array_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    lines: &[String],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, lines.len() as i32);
    for (i, line) in lines.iter().enumerate() {
        let value = js_string(scope, line)?;
        arr.set_index(scope, i as u32, value)
            .ok_or_else(|| "v8 array set failed".to_string())?;
    }
    Ok(arr.into())
}

pub(super) fn js_cell_rows(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<Vec<String>>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .to_object(scope)
        .and_then(|o| v8::Local::<v8::Array>::try_from(o).ok())
        .ok_or_else(|| "expected statGrid rows".to_string())?;
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let item = arr
            .get_index(scope, i)
            .ok_or_else(|| "statGrid row get failed".to_string())?;
        out.push(js_cell_row(scope, item)?);
    }
    Ok(out)
}

fn js_cell_row(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<String>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .to_object(scope)
        .and_then(|o| v8::Local::<v8::Array>::try_from(o).ok())
        .ok_or_else(|| "expected statGrid row".to_string())?;
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let item = arr
            .get_index(scope, i)
            .ok_or_else(|| "statGrid cell get failed".to_string())?;
        out.push(js_cell_text(scope, item));
    }
    Ok(out)
}

fn js_cell_text(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> String {
    if value.is_null_or_undefined() {
        return String::new();
    }
    if value.is_string() {
        return js_string_arg(scope, value);
    }
    if let Some(obj) = value.to_object(scope) {
        if let Some(key) = v8::String::new(scope, "text") {
            if let Some(text) = obj.get(scope, key.into()) {
                if !text.is_null_or_undefined() {
                    return js_string_arg(scope, text);
                }
            }
        }
    }
    js_string_arg(scope, value)
}
