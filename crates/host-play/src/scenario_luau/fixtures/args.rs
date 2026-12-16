use super::*;

pub(in crate::scenario_luau) fn validate_reason(why: &str) -> Result<(), String> {
    if why.is_empty() || why.len() > MAX_REASON_BYTES {
        return Err("why must contain 1 through 160 bytes".into());
    }
    Ok(())
}

pub(in crate::scenario_luau) fn require_keys(
    args: &Map<String, Value>,
    required: &[&str],
    optional: &[&str],
) -> Result<(), String> {
    for key in required {
        if !args.contains_key(*key) {
            return Err(format!("missing required argument {key}"));
        }
    }
    for key in args.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return Err(format!("unexpected fixture argument {key}"));
        }
    }
    Ok(())
}

pub(in crate::scenario_luau) fn string_arg<'a>(
    args: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("fixture argument {key} must be a string"))
}

pub(in crate::scenario_luau) fn integer_arg(
    args: &Map<String, Value>,
    key: &str,
    minimum: i64,
    maximum: i64,
) -> Result<i32, String> {
    let value = args
        .get(key)
        .ok_or_else(|| format!("missing required argument {key}"))?;
    let number = value
        .as_number()
        .ok_or_else(|| format!("fixture argument {key} must be an integer"))?;
    let parsed = if let Some(value) = number.as_i64() {
        value
    } else if let Some(value) = number.as_u64() {
        i64::try_from(value).map_err(|_| format!("fixture argument {key} is out of range"))?
    } else if let Some(value) = number.as_f64() {
        if !value.is_finite() || value.fract() != 0.0 {
            return Err(format!(
                "fixture argument {key} must be finite and integral"
            ));
        }
        if value < minimum as f64 || value > maximum as f64 {
            return Err(format!("fixture argument {key} is out of range"));
        }
        value as i64
    } else {
        return Err(format!("fixture argument {key} must be an integer"));
    };
    if parsed < minimum || parsed > maximum {
        return Err(format!("fixture argument {key} is out of range"));
    }
    i32::try_from(parsed).map_err(|_| format!("fixture argument {key} is out of range"))
}

pub(in crate::scenario_luau) fn validate_name(name: &str, field: &str) -> Result<(), String> {
    if name.is_empty()
        || name
            .bytes()
            .any(|byte| !(0x21..=0x7e).contains(&byte) || byte.is_ascii_uppercase())
    {
        return Err(format!(
            "{field} must be printable lower-case ASCII without whitespace"
        ));
    }
    Ok(())
}

pub(in crate::scenario_luau) fn checked_command(command: String) -> Result<String, String> {
    if command.len() > MAX_COMMAND_BYTES {
        return Err("fixture command exceeds the engine's 80-byte line limit".into());
    }
    Ok(command)
}

pub(in crate::scenario_luau) fn send_cheat_once(
    client: &mut Client,
    command: &str,
) -> Result<(), String> {
    match api::interact::cheat(client, command) {
        client_adapter::CheatSend::Sent => Ok(()),
        client_adapter::CheatSend::Refused(reason) => {
            Err(format!("fixture command send was refused: {reason:?}"))
        }
    }
}
