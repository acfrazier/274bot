use super::*;
pub(super) fn setting_options<'js>(
    scope: &mut Scope<'js>,
    definition: &Val<'js>,
) -> JsResult<'js, Option<Arr<'js>>> {
    let options = cb::get(scope, definition, "options")?;
    if !cb::truthy(&options) {
        return Ok(None);
    }
    let options = options
        .as_arr()
        .ok_or_else(|| cb::type_error(scope, "SettingsStore options must be an array"))?;
    Ok((options.len() > 0).then_some(options))
}

pub(super) fn trimmed_setting_value<'js>(
    scope: &mut Scope<'js>,
    raw: &str,
) -> JsResult<'js, Val<'js>> {
    let raw = scope
        .string(raw)
        .map_err(|error| allocation_error(scope, error, "SettingsStore raw value"))?;
    cb::call_method(scope, &raw, "trim", &[], "SettingsStore value trim")
}

pub(super) fn find_setting_option<'js>(
    scope: &mut Scope<'js>,
    options: &Arr<'js>,
    wanted: Val<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    for index in 0..options.len() {
        let option = options.get(scope, index)?;
        let lowered = cb::call_method(
            scope,
            &option,
            "toLowerCase",
            &[],
            "SettingsStore option lowercase",
        )?;
        if lowered.strict_equals(&wanted) {
            return Ok(Some(option));
        }
    }
    Ok(None)
}

pub(super) fn parse_setting_value<'js>(
    scope: &mut Scope<'js>,
    definition: Val<'js>,
    raw: &str,
) -> JsResult<'js, Val<'js>> {
    let kind = cb::get(scope, &definition, "type")?;
    let Some(kind) = kind.as_rust_string() else {
        return cb::get(scope, &definition, "default");
    };
    match kind.as_str() {
        "boolean" => parse_boolean(scope, raw),
        "number" => parse_number(scope, definition, raw),
        "string" => parse_option(scope, definition, raw),
        "string[]" => parse_string_list(scope, definition, raw),
        "tile" => parse_tile_setting(scope, definition, raw),
        _ => cb::get(scope, &definition, "default"),
    }
}

/// A `boolean` setting: `true`, `1` or `yes` after trimming and lowercasing; anything else is
/// false.
fn parse_boolean<'js>(scope: &mut Scope<'js>, raw: &str) -> JsResult<'js, Val<'js>> {
    let trimmed = trimmed_setting_value(scope, raw)?;
    let lowered = cb::call_method(
        scope,
        &trimmed,
        "toLowerCase",
        &[],
        "SettingsStore boolean lowercase",
    )?;
    let normalized = cb::to_string(scope, &lowered)?;
    let value = matches!(normalized.as_str(), "true" | "1" | "yes");
    Ok(scope.bool(value))
}

/// A `number` setting: the raw text as a number, clamped by the definition's `min` and `max`;
/// the default when it is not finite.
fn parse_number<'js>(
    scope: &mut Scope<'js>,
    definition: Val<'js>,
    raw: &str,
) -> JsResult<'js, Val<'js>> {
    let raw = scope
        .string(raw)
        .map_err(|error| allocation_error(scope, error, "SettingsStore raw value"))?;
    let number = cb::number(scope, &raw)?;
    if !number.is_finite() {
        return cb::get(scope, &definition, "default");
    }
    let min = cb::get(scope, &definition, "min")?;
    let mut value = if min.is_undefined() {
        number
    } else {
        setting_math_max(cb::number(scope, &min)?, number)
    };
    let max = cb::get(scope, &definition, "max")?;
    if !max.is_undefined() {
        value = setting_math_min(cb::number(scope, &max)?, value);
    }
    Ok(scope.num(value))
}

/// A `string` setting: the trimmed text, or the matching option when the definition lists
/// options.
fn parse_option<'js>(
    scope: &mut Scope<'js>,
    definition: Val<'js>,
    raw: &str,
) -> JsResult<'js, Val<'js>> {
    let trimmed = trimmed_setting_value(scope, raw)?;
    let Some(options) = setting_options(scope, &definition)? else {
        return Ok(trimmed);
    };
    let wanted = cb::call_method(
        scope,
        &trimmed,
        "toLowerCase",
        &[],
        "SettingsStore string lowercase",
    )?;
    match find_setting_option(scope, &options, wanted)? {
        Some(option) => Ok(option),
        None => cb::get(scope, &definition, "default"),
    }
}

pub(super) fn parse_string_list<'js>(
    scope: &mut Scope<'js>,
    definition: Val<'js>,
    raw: &str,
) -> JsResult<'js, Val<'js>> {
    let options = setting_options(scope, &definition)?;
    let output = scope.new_array()?.into_val();
    let mut written = 0_u32;
    for part in raw.split(',') {
        let value = trimmed_setting_value(scope, part)?;
        if !value.is_string() {
            return Err(cb::type_error(
                scope,
                "SettingsStore list value is not a string",
            ));
        }
        if !value.is_truthy() {
            continue;
        }
        let value = if let Some(options) = &options {
            let wanted = cb::call_method(
                scope,
                &value,
                "toLowerCase",
                &[],
                "SettingsStore list lowercase",
            )?;
            let Some(option) = find_setting_option(scope, options, wanted)? else {
                continue;
            };
            option
        } else {
            value
        };
        if written == u32::MAX {
            return Err(cb::type_error(
                scope,
                "SettingsStore list exceeds the V8 array limit",
            ));
        }
        set_property(
            scope,
            &output,
            scope.num(f64::from(written)),
            value,
            "could not materialize SettingsStore list",
        )?;
        written += 1;
    }
    Ok(output)
}

pub(super) fn parse_tile_setting<'js>(
    scope: &mut Scope<'js>,
    definition: Val<'js>,
    raw: &str,
) -> JsResult<'js, Val<'js>> {
    if raw.split(',').count() < 2 {
        return cb::get(scope, &definition, "default");
    }
    let mut coordinates = [0.0; 3];
    for (index, part) in raw.split(',').enumerate() {
        let trimmed = trimmed_setting_value(scope, part)?;
        let number = cb::number(scope, &trimmed)?;
        if !number.is_finite() {
            return cb::get(scope, &definition, "default");
        }
        if let Some(coordinate) = coordinates.get_mut(index) {
            *coordinate = number;
        }
    }
    let tile = scope.new_object()?;
    for (key, value) in ["x", "z", "level"].into_iter().zip(coordinates) {
        cb::assign(
            scope,
            tile.as_val(),
            cb::string(scope, key),
            scope.num(value),
        )?;
    }
    Ok(tile.into_val())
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
