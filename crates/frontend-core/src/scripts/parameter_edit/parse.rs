use crate::scripts::{ParamType, SettingView};
use serde_json::Value;

/// Parse and validate a field as its editor is changed. Option values are the
/// same resolved keys used by each front end's discrete controls.
pub fn parse_parameter_text(
    def: SettingView<'_>,
    text: &str,
    options: &[String],
) -> Result<Value, String> {
    let value = match def.ty() {
        ParamType::Number => parse_number_field(text, def.def())?,
        ParamType::String => Value::String(text.to_owned()),
        ParamType::Tile => parse_tile(text)?,
        ParamType::List | ParamType::StringArray => {
            script::coerce_setting_value("list", &Value::String(text.into()))
        }
        ParamType::Boolean | ParamType::Invalid(_) => {
            return Err(format!("unsupported type {}", def.def().ty));
        }
    };
    validate_against_options(&value, options, &def.def().ty)?;
    Ok(value)
}

fn parse_tile(text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    if trimmed.starts_with('{') {
        let value =
            serde_json::from_str::<Value>(trimmed).map_err(|_| "invalid tile".to_string())?;
        let coerced = script::coerce_setting_value("tile", &value);
        return tile_matches(&coerced)
            .then_some(coerced)
            .ok_or_else(|| "invalid tile".into());
    }
    let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
    if !(2..=3).contains(&parts.len()) {
        return Err("invalid tile".into());
    }
    let coords = parse_tile_coords(&parts)?;
    Ok(serde_json::json!({
        "x": coords[0],
        "z": coords[1],
        "level": coords.get(2).copied().unwrap_or(0),
    }))
}

fn tile_matches(value: &Value) -> bool {
    value.as_object().is_some_and(|obj| {
        obj.get("x").and_then(Value::as_i64).is_some()
            && obj.get("z").and_then(Value::as_i64).is_some()
    })
}

fn parse_number_field(text: &str, def: &script::SettingDef) -> Result<Value, String> {
    let number = text
        .trim()
        .parse::<f64>()
        .map_err(|_| "invalid number".to_string())?;
    if !number.is_finite() {
        return Err("invalid number".into());
    }
    if below_min(number, def) || above_max(number, def) {
        return Err(format!(
            "value must be between {} and {}",
            def.min.as_deref().unwrap_or("-∞"),
            def.max.as_deref().unwrap_or("∞")
        ));
    }
    let number =
        serde_json::Number::from_f64(number).ok_or_else(|| "invalid number".to_string())?;
    Ok(script::coerce_setting_value(
        "number",
        &Value::Number(number),
    ))
}

fn below_min(number: f64, def: &script::SettingDef) -> bool {
    def.min
        .as_deref()
        .and_then(|min| min.parse::<f64>().ok())
        .is_some_and(|min| number < min)
}

fn above_max(number: f64, def: &script::SettingDef) -> bool {
    def.max
        .as_deref()
        .and_then(|max| max.parse::<f64>().ok())
        .is_some_and(|max| number > max)
}

fn validate_against_options(value: &Value, options: &[String], ty: &str) -> Result<(), String> {
    if options.is_empty() {
        return Ok(());
    }
    match value {
        Value::String(value) if !options.iter().any(|option| option == value) => {
            Err(format!("unknown option: {value}"))
        }
        Value::Array(values) => {
            for value in values {
                let Some(value) = value.as_str() else {
                    return Err(format!("invalid {ty}"));
                };
                if !options.iter().any(|option| option == value) {
                    return Err(format!("unknown option: {value}"));
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn parse_tile_coords(parts: &[&str]) -> Result<Vec<i64>, String> {
    let mut coords = Vec::with_capacity(parts.len());
    for part in parts {
        match part.parse::<i64>() {
            Ok(value) => coords.push(value),
            Err(_) => return Err("invalid tile".to_string()),
        }
    }
    Ok(coords)
}
