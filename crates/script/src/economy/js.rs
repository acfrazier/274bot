//! JS value semantics the economy cores apply to callback results and
//! arguments: truthiness, `ToNumber`, `String(n)` and the shim's number
//! crossing.

use serde_json::{json, Value};

/// JS truthiness of a callback's settled value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A whole JS number, which reaches Rust as a float beyond int32.
pub fn whole(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    let n = value.as_f64()?;
    (n.fract() == 0.0).then_some(n as i64)
}

/// JS `ToNumber` for metric values. The shim passes `inventoryMetric` and
/// `baseline` results as `String(Number(v))` so `NaN` crosses intact.
pub fn to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) if s.trim().is_empty() => 0.0,
        Value::String(s) => s.trim().parse().unwrap_or(f64::NAN),
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

/// JS `String(n)` for the numbers log lines print.
pub fn js_num(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else if n.fract() == 0.0 && n.abs() < 1e21 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

/// Frozen `${d >= 0 ? '+' : ''}${d}`.
pub fn signed(delta: f64) -> String {
    format!("{}{}", if delta >= 0.0 { "+" } else { "" }, js_num(delta))
}

/// A number argument; a non-finite one crosses as its JS string, which the
/// shim turns back with `Number(…)`.
pub fn js_number(n: f64) -> Value {
    if !n.is_finite() {
        json!(js_num(n))
    } else if n.fract() == 0.0 && n.abs() < 9e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// JS `String(value)` for template literals.
pub fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => js_num(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(items) => join_items(items, ","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// JS `items.join(separator)`: `null` items print empty.
pub fn join_items(items: &[Value], separator: &str) -> String {
    let mut joined = String::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            joined.push_str(separator);
        }
        if !item.is_null() {
            joined.push_str(&js_string(item));
        }
    }
    joined
}
