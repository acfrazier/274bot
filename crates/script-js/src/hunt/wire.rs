//! Decoding the site rows and step replies the hunt steppers read. The
//! families post the same shapes — token fields, box rows, tile rows,
//! location ids, reply flags — so one decoder serves every machine.

use crate::hunt::fight::{SiteBox, Tile};
use serde_json::Value;

/// A posted i32, `0` for absent or out-of-range values.
pub(super) fn i32_of(v: Option<&Value>) -> i32 {
    v.and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

/// A posted string, empty when absent.
pub(super) fn string_field(input: &Value, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// One posted `{x, z, level}` row, `None` for absent or non-object values.
pub(super) fn parse_tile(v: Option<&Value>) -> Option<Tile> {
    let v = v?;
    if !v.is_object() {
        return None;
    }
    Some(Tile {
        x: i32_of(v.get("x")),
        z: i32_of(v.get("z")),
        level: i32_of(v.get("level")),
    })
}

/// One posted box row.
pub(super) fn site_box(row: &Value) -> SiteBox {
    SiteBox {
        min_x: i32_of(row.get("minX")),
        max_x: i32_of(row.get("maxX")),
        min_z: i32_of(row.get("minZ")),
        max_z: i32_of(row.get("maxZ")),
        level: i32_of(row.get("level")),
    }
}

/// The posted `boxes` rows, empty when absent.
pub(super) fn parse_boxes(input: &Value) -> Vec<SiteBox> {
    input
        .get("boxes")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().map(site_box).collect())
        .unwrap_or_default()
}

/// Collect every `locId`/`id` in a posted value, recursing through arrays
/// and objects.
pub(super) fn push_loc_ids(ids: &mut Vec<i32>, v: &Value) {
    match v {
        Value::Array(rows) => {
            for row in rows {
                push_loc_ids(ids, row);
            }
        }
        Value::Object(map) => {
            for key in ["locId", "id"] {
                if let Some(n) = map.get(key).and_then(Value::as_i64) {
                    ids.push(n as i32);
                }
            }
            for (key, child) in map {
                if key != "locId" && key != "id" {
                    push_loc_ids(ids, child);
                }
            }
        }
        _ => {}
    }
}

/// Whether a posted value is present and non-null.
pub(super) fn present(v: Option<&Value>) -> bool {
    v.is_some_and(|v| !v.is_null())
}

/// A reply's whole-number field, `None` when absent or negative.
pub(super) fn reply_u64(reply: Option<&Value>, key: &str) -> Option<u64> {
    let v = reply?.get(key)?;
    value_to_u64(v)
}

/// The posted `token` field as a u64, `0` when absent.
pub(super) fn token_of(input: &Value) -> u64 {
    input.get("token").and_then(value_to_u64).unwrap_or(0)
}

/// A JSON number as a `u64`, falling back to a non-negative `i64`.
fn value_to_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| negative_to_u64(v.as_i64()))
}

/// A non-negative `i64` widened to `u64`, `None` when negative.
fn negative_to_u64(i: Option<i64>) -> Option<u64> {
    i.and_then(|i| u64::try_from(i).ok())
}

/// Case-insensitive substring test; an empty needle matches nothing.
pub(super) fn contains_ignore(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    hay.to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}
