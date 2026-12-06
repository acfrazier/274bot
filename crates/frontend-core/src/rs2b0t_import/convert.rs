//! Converting rs2b0t setting strings to 274bot's stored values, with
//! JavaScript's own number reading.

use serde_json::{Number, Value};

/// An rs2b0t setting string converted to 274bot's stored value.
pub(crate) struct Converted {
    pub(crate) value: Value,
    /// How the value differs from the stored text, when it does.
    pub(crate) note: Option<String>,
    /// List entries rs2b0t itself drops (not one of the options).
    pub(crate) dropped: Vec<String>,
}

/// rs2b0t's `parseValue` (`Settings.ts`) for one stored string: the value
/// the account actually ran with. A string rs2b0t would replace with the
/// default is refused instead, so the skip is reported (and an existing
/// profile keeps its own value).
pub(crate) fn convert_setting(def: &script::SettingDef, raw: &str) -> Result<Converted, String> {
    match def.ty.as_str() {
        "boolean" => convert_boolean(raw),
        "number" => convert_number(def, raw),
        "string" if !def.options.is_empty() => convert_option(def, raw),
        "string" => plain(Value::String(raw.trim().to_owned())),
        "string[]" | "list" => convert_list(def, raw),
        "tile" => convert_tile(raw),
        other => Err(format!("parameter type '{other}' is not supported")),
    }
}

fn plain(value: Value) -> Result<Converted, String> {
    Ok(Converted {
        value,
        note: None,
        dropped: Vec::new(),
    })
}

fn convert_boolean(raw: &str) -> Result<Converted, String> {
    let normalized = raw.trim().to_ascii_lowercase();
    plain(Value::Bool(matches!(
        normalized.as_str(),
        "true" | "1" | "yes"
    )))
}

fn convert_number(def: &script::SettingDef, raw: &str) -> Result<Converted, String> {
    let parsed = js_string_to_number(raw);
    if !parsed.is_finite() {
        return Err(format!(
            "'{raw}' is not a finite number (rs2b0t used the parameter's default instead)"
        ));
    }
    let mut clamped = parsed;
    if let Some(min) = parse_bound(&def.min) {
        clamped = clamped.max(min);
    }
    if let Some(max) = parse_bound(&def.max) {
        clamped = clamped.min(max);
    }
    let number =
        Number::from_f64(clamped).ok_or_else(|| format!("'{raw}' is not a finite number"))?;
    let mut notes = Vec::new();
    if raw.trim().parse::<f64>().ok() != Some(parsed) {
        notes.push(format!("'{raw}' read as {parsed}, as rs2b0t does"));
    }
    if clamped != parsed {
        notes.push(format!(
            "{parsed} limited to the parameter's range, as rs2b0t does"
        ));
    }
    Ok(Converted {
        value: script::coerce_setting_value("number", &Value::Number(number)),
        note: (!notes.is_empty()).then(|| notes.join("; ")),
        dropped: Vec::new(),
    })
}

fn parse_bound(text: &Option<String>) -> Option<f64> {
    text.as_deref().and_then(|t| t.parse::<f64>().ok())
}

fn convert_option(def: &script::SettingDef, raw: &str) -> Result<Converted, String> {
    let chosen = find_option(def, raw.trim())
        .ok_or_else(|| format!("'{raw}' is not one of this parameter's options"))?;
    plain(Value::String(chosen))
}

fn find_option(def: &script::SettingDef, wanted: &str) -> Option<String> {
    def.options
        .iter()
        .find(|option| option.eq_ignore_ascii_case(wanted))
        .cloned()
}

fn convert_list(def: &script::SettingDef, raw: &str) -> Result<Converted, String> {
    let entries = raw.split(',').map(str::trim).filter(|s| !s.is_empty());
    if def.options.is_empty() {
        return plain(Value::Array(
            entries.map(|s| Value::String(s.to_owned())).collect(),
        ));
    }
    let mut values = Vec::new();
    let mut dropped = Vec::new();
    for entry in entries {
        match find_option(def, entry) {
            Some(chosen) => values.push(Value::String(chosen)),
            None => dropped.push(entry.to_owned()),
        }
    }
    Ok(Converted {
        value: Value::Array(values),
        note: None,
        dropped,
    })
}

fn convert_tile(raw: &str) -> Result<Converted, String> {
    let parts: Vec<f64> = raw.split(',').map(js_string_to_number).collect();
    if parts.len() < 2 || parts.iter().any(|part| !part.is_finite()) {
        return Err(format!("'{raw}' is not a tile (x,z or x,z,level)"));
    }
    let level = parts.get(2).copied().unwrap_or(0.0);
    let (Some(x), Some(z), Some(level)) = (
        whole_coordinate(parts[0]),
        whole_coordinate(parts[1]),
        whole_coordinate(level),
    ) else {
        return Err(format!(
            "'{raw}' has a coordinate that is not a whole number; 274bot tiles are whole tiles"
        ));
    };
    plain(serde_json::json!({
        "x": x,
        "z": z,
        "level": level,
    }))
}

fn whole_coordinate(n: f64) -> Option<i64> {
    (n.fract() == 0.0 && n.abs() <= i64::MAX as f64).then_some(n as i64)
}

/// ECMAScript's whitespace and line terminators (`StrWhiteSpaceChar`):
/// what JavaScript's `trim()` and `Number()` strip.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// JavaScript's `Number(text)` for a string (ECMAScript `StringToNumber`),
/// which rs2b0t uses to read stored numbers and tile parts
/// (`src/bot/runtime/Settings.ts:77-82,123-128`): surrounding whitespace is
/// trimmed; empty is 0; `0x`/`0o`/`0b` read an unsigned integer in base
/// 16/8/2; otherwise an optionally signed decimal with optional fraction
/// and exponent, or `Infinity`. Anything else is NaN (so is `-0x10`).
fn js_string_to_number(text: &str) -> f64 {
    let text = text.trim_matches(js_space);
    if text.is_empty() {
        return 0.0;
    }
    if let Some((radix, digits)) = js_radix_prefix(text.as_bytes(), text) {
        return js_radix_integer(digits, radix);
    }
    let bytes = text.as_bytes();
    let (negative, body) = match bytes[0] {
        b'+' => (false, &text[1..]),
        b'-' => (true, &text[1..]),
        _ => (false, text),
    };
    let magnitude = if body == "Infinity" {
        f64::INFINITY
    } else if js_decimal_literal(body) {
        body.parse().unwrap_or(f64::NAN)
    } else {
        return f64::NAN;
    };
    if negative {
        -magnitude
    } else {
        magnitude
    }
}
/// The `0x`/`0o`/`0b` prefix and the digits after it, when `text` has one.
fn js_radix_prefix<'a>(bytes: &[u8], text: &'a str) -> Option<(u32, &'a str)> {
    if bytes.len() <= 2 || bytes[0] != b'0' {
        return None;
    }
    let radix = match bytes[1] {
        b'x' | b'X' => 16,
        b'o' | b'O' => 8,
        b'b' | b'B' => 2,
        _ => return None,
    };
    Some((radix, &text[2..]))
}

/// ECMAScript `StrUnsignedDecimalLiteral` without `Infinity`: digits with
/// an optional fraction (at least one digit in all) and an optional
/// exponent with at least one digit.
fn js_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let whole = count_digits(bytes, 0);
    let mut at = whole;
    let mut fraction = 0;
    if bytes.get(at) == Some(&b'.') {
        fraction = count_digits(bytes, at + 1);
        at += 1 + fraction;
    }
    if whole + fraction == 0 {
        return false;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        let exponent = count_digits(bytes, at);
        if exponent == 0 {
            return false;
        }
        at += exponent;
    }
    at == bytes.len()
}

/// The number of ASCII digits in `bytes[from..]`.
fn count_digits(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count()
}

/// The value of `digits` in base 2, 8 or 16, rounded to the nearest double
/// (ties to even) as ECMAScript does; NaN without digits or with another
/// character.
fn js_radix_integer(digits: &str, radix: u32) -> f64 {
    let bits_per_digit = radix.trailing_zeros();
    let mut top: u64 = 0;
    let mut top_bits = 0u32;
    let mut dropped_bits = 0i32;
    let mut sticky = false;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            return f64::NAN;
        };
        for shift in (0..bits_per_digit).rev() {
            let bit = u64::from((digit >> shift) & 1);
            if top_bits == 0 && bit == 0 {
                continue;
            }
            if top_bits < 64 {
                top = (top << 1) | bit;
                top_bits += 1;
            } else {
                sticky |= bit == 1;
                dropped_bits = dropped_bits.saturating_add(1);
            }
        }
    }
    if digits.is_empty() {
        return f64::NAN;
    }
    let value = (top | u64::from(sticky)) as f64;
    value * 2f64.powi(dropped_bits)
}
