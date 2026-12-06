use super::*;
pub(super) fn setting_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    definition: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Array>>> {
    let options = cb::get(scope, definition, "options")?;
    if !cb::truthy(scope, options) {
        return Ok(None);
    }
    let options = v8::Local::<v8::Array>::try_from(options)
        .map_err(|_| cb::type_error(scope, "SettingsStore options must be an array"))?;
    Ok((options.length() > 0).then_some(options))
}

pub(super) fn trimmed_setting_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let raw = v8::String::new(scope, raw)
        .ok_or_else(|| cb::type_error(scope, "SettingsStore raw value"))?;
    cb::call_method(scope, raw.into(), "trim", &[], "SettingsStore value trim")
}

pub(super) fn find_setting_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Array>,
    wanted: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    for index in 0..options.length() {
        let option = cb::get_index(scope, options.into(), index)?;
        let lowered = cb::call_method(
            scope,
            option,
            "toLowerCase",
            &[],
            "SettingsStore option lowercase",
        )?;
        if lowered.strict_equals(wanted) {
            return Ok(Some(option));
        }
    }
    Ok(None)
}

pub(super) fn parse_setting_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    definition: v8::Local<'s, v8::Value>,
    raw: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let kind = cb::get(scope, definition, "type")?;
    if !kind.is_string() {
        return cb::get(scope, definition, "default");
    }
    let kind = kind.to_rust_string_lossy(scope);
    match kind.as_str() {
        "boolean" => parse_boolean(scope, raw),
        "number" => parse_number(scope, definition, raw),
        "string" => parse_option(scope, definition, raw),
        "string[]" => parse_string_list(scope, definition, raw),
        "tile" => parse_tile_setting(scope, definition, raw),
        _ => cb::get(scope, definition, "default"),
    }
}

/// A `boolean` setting: `true`, `1` or `yes` after trimming and lowercasing; anything else is
/// false.
fn parse_boolean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let trimmed = trimmed_setting_value(scope, raw)?;
    let lowered = cb::call_method(
        scope,
        trimmed,
        "toLowerCase",
        &[],
        "SettingsStore boolean lowercase",
    )?;
    let normalized = lowered.to_rust_string_lossy(scope);
    let value = matches!(normalized.as_str(), "true" | "1" | "yes");
    Ok(v8::Boolean::new(scope, value).into())
}

/// A `number` setting: the raw text as a number, clamped by the definition's `min` and `max`;
/// the default when it is not finite.
fn parse_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    definition: v8::Local<'s, v8::Value>,
    raw: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let raw = v8::String::new(scope, raw)
        .ok_or_else(|| cb::type_error(scope, "SettingsStore raw value"))?;
    let number = cb::number(scope, raw.into())?;
    if !number.is_finite() {
        return cb::get(scope, definition, "default");
    }
    let min = cb::get(scope, definition, "min")?;
    let mut value = if min.is_undefined() {
        number
    } else {
        setting_math_max(cb::number(scope, min)?, number)
    };
    let max = cb::get(scope, definition, "max")?;
    if !max.is_undefined() {
        value = setting_math_min(cb::number(scope, max)?, value);
    }
    Ok(v8::Number::new(scope, value).into())
}

/// A `string` setting: the trimmed text, or the matching option when the definition lists
/// options.
fn parse_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    definition: v8::Local<'s, v8::Value>,
    raw: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let trimmed = trimmed_setting_value(scope, raw)?;
    let Some(options) = setting_options(scope, definition)? else {
        return Ok(trimmed);
    };
    let wanted = cb::call_method(
        scope,
        trimmed,
        "toLowerCase",
        &[],
        "SettingsStore string lowercase",
    )?;
    match find_setting_option(scope, options, wanted)? {
        Some(option) => Ok(option),
        None => cb::get(scope, definition, "default"),
    }
}

pub(super) fn parse_string_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    definition: v8::Local<'s, v8::Value>,
    raw: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let options = setting_options(scope, definition)?;
    let output = v8::Array::new(scope, 0);
    let mut written = 0_u32;
    for part in raw.split(',') {
        let value = trimmed_setting_value(scope, part)?;
        let value = v8::Local::<v8::String>::try_from(value)
            .map_err(|_| cb::type_error(scope, "SettingsStore list value is not a string"))?;
        if value.length() == 0 {
            continue;
        }
        let value: v8::Local<v8::Value> = if let Some(options) = options {
            let wanted = cb::call_method(
                scope,
                value.into(),
                "toLowerCase",
                &[],
                "SettingsStore list lowercase",
            )?;
            let Some(option) = find_setting_option(scope, options, wanted)? else {
                continue;
            };
            option
        } else {
            value.into()
        };
        if written == u32::MAX {
            return Err(cb::type_error(
                scope,
                "SettingsStore list exceeds the V8 array limit",
            ));
        }
        if !cb::catching(scope, |scope| output.set_index(scope, written, value))? {
            return Err(cb::type_error(
                scope,
                "could not materialize SettingsStore list",
            ));
        }
        written += 1;
    }
    Ok(output.into())
}

pub(super) fn parse_tile_setting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    definition: v8::Local<'s, v8::Value>,
    raw: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if raw.split(',').count() < 2 {
        return cb::get(scope, definition, "default");
    }
    let mut coordinates = [0.0; 3];
    for (index, part) in raw.split(',').enumerate() {
        let trimmed = trimmed_setting_value(scope, part)?;
        let number = cb::number(scope, trimmed)?;
        if !number.is_finite() {
            return cb::get(scope, definition, "default");
        }
        if let Some(coordinate) = coordinates.get_mut(index) {
            *coordinate = number;
        }
    }
    let tile = v8::Object::new(scope);
    let x_key = cb::string(scope, "x");
    let x = v8::Number::new(scope, coordinates[0]);
    cb::assign(scope, tile.into(), x_key, x.into())?;
    let z_key = cb::string(scope, "z");
    let z = v8::Number::new(scope, coordinates[1]);
    cb::assign(scope, tile.into(), z_key, z.into())?;
    let level_key = cb::string(scope, "level");
    let level = v8::Number::new(scope, coordinates[2]);
    cb::assign(scope, tile.into(), level_key, level.into())?;
    Ok(tile.into())
}

pub(super) fn setting_math_max(left: f64, right: f64) -> f64 {
    if left.is_nan() || right.is_nan() {
        f64::NAN
    } else if left == 0.0 && right == 0.0 {
        if left.is_sign_negative() && right.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else {
        left.max(right)
    }
}

pub(super) fn setting_math_min(left: f64, right: f64) -> f64 {
    if left.is_nan() || right.is_nan() {
        f64::NAN
    } else if left == 0.0 && right == 0.0 {
        if left.is_sign_negative() || right.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else {
        left.min(right)
    }
}
