//! Named-argument readers shared by the header, check and matcher parsers.

use api::snapshot::WorldTile;
use serde_json::{Map, Value};

use super::container::Amount;
use super::container::Exactness;

pub fn object(value: Value, field: &str) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(args) => Ok(args),
        _ => Err(format!("{field}: expected table with named fields")),
    }
}

pub fn empty(args: &Map<String, Value>) -> Result<(), String> {
    args.keys()
        .next()
        .map_or(Ok(()), |key| Err(format!("unknown argument {key:?}")))
}

pub fn take_string(args: &mut Map<String, Value>, field: &str) -> Result<String, String> {
    match args.remove(field) {
        Some(Value::String(text)) if (1..=160).contains(&text.len()) => Ok(text),
        _ => Err(format!("{field}: expected 1–160 bytes of text")),
    }
}

pub(super) fn optional_text(
    args: &mut Map<String, Value>,
    field: &str,
) -> Result<Option<String>, String> {
    args.remove(field)
        .map(|value| match value {
            Value::String(text) if (1..=160).contains(&text.len()) => Ok(text),
            _ => Err(format!("{field}: expected 1–160 bytes of text")),
        })
        .transpose()
}

pub(super) fn integer(value: &Value, min: i32, max: i32, field: &str) -> Result<i32, String> {
    value
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("{field}: expected integer in {min}..={max}"))
}

pub(super) fn optional_int(
    args: &mut Map<String, Value>,
    field: &str,
    min: i32,
    max: i32,
) -> Result<Option<i32>, String> {
    args.remove(field)
        .map(|value| integer(&value, min, max, field))
        .transpose()
}

pub(super) fn take_int(
    args: &mut Map<String, Value>,
    field: &str,
    min: i32,
    max: i32,
) -> Result<i32, String> {
    optional_int(args, field, min, max)?.ok_or_else(|| format!("missing {field}"))
}

pub(super) fn coordinates(args: &mut Map<String, Value>) -> Result<(i32, i32, i32), String> {
    Ok((
        take_int(args, "x", 0, 16383)?,
        take_int(args, "z", 0, 16383)?,
        take_int(args, "level", 0, 3)?,
    ))
}

pub(super) fn take_tile(args: &mut Map<String, Value>, field: &str) -> Result<WorldTile, String> {
    let value = args
        .remove(field)
        .ok_or_else(|| format!("missing {field}"))?;
    tile_value(value, field)
}

pub(super) fn tile_value(value: Value, field: &str) -> Result<WorldTile, String> {
    let mut fields = object(value, field)?;
    let (x, z, level) = coordinates(&mut fields)?;
    empty(&fields)?;
    Ok(WorldTile { x, z, level })
}

pub(super) fn skill(args: &mut Map<String, Value>) -> Result<i32, String> {
    let value = args.remove("skill").ok_or("missing skill")?;
    let index = if let Some(name) = value.as_str() {
        (0..api::snapshot::stat_count())
            .find(|&index| api::snapshot::stat_name(index).eq_ignore_ascii_case(name))
            .ok_or("unknown skill")?
    } else {
        integer(&value, 0, 24, "skill")? as usize
    };
    if !api::snapshot::stat_used(index) {
        return Err("skill not enabled".into());
    }
    Ok(index as i32)
}

pub(super) fn handle(args: &mut Map<String, Value>, field: &str) -> Result<u64, String> {
    args.remove(field)
        .and_then(|value| value.as_u64())
        .filter(|n| *n != 0)
        .ok_or_else(|| format!("{field}: expected a mark handle"))
}

pub(super) fn constraint(value: Value) -> Result<Amount, String> {
    if let Some(exact) = value.as_i64() {
        return Ok(Amount {
            min: exact,
            max: exact,
        });
    }
    let mut args = object(value, "amount")?;
    let result = amount(&mut args)?;
    empty(&args)?;
    Ok(result)
}

fn amount(args: &mut Map<String, Value>) -> Result<Amount, String> {
    let eq = amount_part(args, "eq")?;
    let low = amount_part(args, "min")?;
    let high = amount_part(args, "max")?;
    match (eq, low, high) {
        (Some(exact), None, None) => Ok(Amount {
            min: exact,
            max: exact,
        }),
        (None, low, high) if low.is_some() || high.is_some() => {
            let min = low.unwrap_or(i64::MIN);
            let max = high.unwrap_or(i64::MAX);
            if min <= max {
                Ok(Amount { min, max })
            } else {
                Err("amount: min exceeds max".into())
            }
        }
        _ => Err("amount: use eq or min/max".into()),
    }
}

fn amount_part(args: &mut Map<String, Value>, name: &str) -> Result<Option<i64>, String> {
    let Some(value) = args.remove(name) else {
        return Ok(None);
    };
    match value.as_i64() {
        Some(part) => Ok(Some(part)),
        None => Err("amount: expected integer".to_string()),
    }
}

pub(super) fn take_bool(args: &mut Map<String, Value>, field: &str) -> Result<bool, String> {
    args.remove(field)
        .map(|value| bool_value(&value, field))
        .transpose()?
        .ok_or_else(|| format!("missing {field}"))
}

pub(super) fn bool_value(value: &Value, field: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{field}: expected boolean"))
}

pub(super) fn take_positive_u64(args: &mut Map<String, Value>, field: &str) -> Result<u64, String> {
    args.remove(field)
        .and_then(|value| value.as_u64())
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("{field}: expected positive integer"))
}

pub(super) fn parse_amount_value(value: Value) -> Result<Amount, String> {
    constraint(value)
}

pub(super) fn take_amount(args: &mut Map<String, Value>, field: &str) -> Result<Amount, String> {
    args.remove(field)
        .ok_or_else(|| format!("missing {field}"))
        .and_then(constraint)
}

pub(super) fn amount_field_or_flat(args: &mut Map<String, Value>) -> Result<Amount, String> {
    if let Some(value) = args.remove("amount") {
        constraint(value)
    } else {
        amount(args)
    }
}

pub(super) fn optional_exactness(
    args: &mut Map<String, Value>,
) -> Result<Option<Exactness>, String> {
    args.remove("exact")
        .map(|value| exactness_value(&value))
        .transpose()
}

pub(super) fn take_exactness(args: &mut Map<String, Value>) -> Result<Exactness, String> {
    optional_exactness(args)?.ok_or_else(|| "missing exact".into())
}

fn exactness_value(value: &Value) -> Result<Exactness, String> {
    match value.as_str() {
        Some("value") => Ok(Exactness::Value),
        Some("packet") => Ok(Exactness::Packet),
        _ => Err("exact: expected \"value\" or \"packet\"".into()),
    }
}

pub(super) fn take_i32_list(
    args: &mut Map<String, Value>,
    field: &str,
    min: i32,
    max: i32,
) -> Result<Vec<i32>, String> {
    let Value::Array(values) = args
        .remove(field)
        .ok_or_else(|| format!("missing {field}"))?
    else {
        return Err(format!("{field}: expected integer list"));
    };
    if values.is_empty() {
        return Err(format!("{field}: expected a nonempty list"));
    }
    values
        .iter()
        .map(|value| integer(value, min, max, field))
        .collect()
}

pub(super) fn take_usize_list(
    args: &mut Map<String, Value>,
    field: &str,
    min: i32,
    max: i32,
) -> Result<Vec<usize>, String> {
    let values = take_i32_list(args, field, min, max)?;
    Ok(values.into_iter().map(|value| value as usize).collect())
}

pub(super) fn optional_string_list(
    args: &mut Map<String, Value>,
    field: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(value) = args.remove(field) else {
        return Ok(None);
    };
    let Value::Array(values) = value else {
        return Err(format!("{field}: expected string list"));
    };
    values
        .into_iter()
        .map(|value| string_element(value, field))
        .collect::<Result<Vec<String>, String>>()
        .map(Some)
}

fn string_element(value: Value, field: &str) -> Result<String, String> {
    match value {
        Value::String(text) if (1..=160).contains(&text.len()) => Ok(text),
        _ => Err(format!("{field}: expected 1–160 bytes of text")),
    }
}

pub(super) fn take_string_list(
    args: &mut Map<String, Value>,
    field: &str,
) -> Result<Vec<String>, String> {
    Ok(optional_string_list(args, field)?.unwrap_or_default())
}

pub(super) fn take_matcher_list<T>(
    args: &mut Map<String, Value>,
    field: &str,
    parse: fn(Value) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let Some(value) = args.remove(field) else {
        return Ok(Vec::new());
    };
    // Appendix C shorthand: `inventories = true` selects the carried and worn
    // inventories.
    let value = match value {
        Value::Bool(true) if field == "inventories" => {
            Value::Array(vec![Value::from("inventory"), Value::from("worn")])
        }
        value => value,
    };
    let Value::Array(values) = value else {
        return Err(format!("{field}: expected matcher list"));
    };
    values.into_iter().map(parse).collect()
}
