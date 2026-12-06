//! Lenient reads of the integer and flag fields a scene op's JSON carries:
//! an absent or mistyped field reads as zero or `false`.

use serde_json::Value;

fn json_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64)
}

pub(crate) fn json_i32(value: Option<&Value>) -> i32 {
    json_i64(value)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

pub(crate) fn json_u64(value: Option<&Value>) -> u64 {
    if let Some(n) = value.and_then(Value::as_u64) {
        return n;
    }
    json_i64(value)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0)
}

pub(crate) fn json_bool(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}
