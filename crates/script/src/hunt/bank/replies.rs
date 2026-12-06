use serde_json::Value;

pub(super) fn i32_of(v: Option<&Value>) -> i32 {
    v.and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

pub(super) fn strings(input: &Value, key: &str) -> Vec<String> {
    input
        .get(key)
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn token_of(input: &Value) -> u64 {
    input.get("token").and_then(token_field).unwrap_or(0)
}

/// The token field as a u64: a negative i64 has no u64 form.
fn token_field(t: &Value) -> Option<u64> {
    t.as_u64().or_else(|| negative_u64(t.as_i64()))
}

pub(super) fn reply_u64(reply: Option<&Value>, key: &str) -> Option<u64> {
    let v = reply?.get(key)?;
    u64_field(v)
}

/// A posted number as a u64: a negative i64 has no u64 form.
fn u64_field(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| negative_u64(v.as_i64()))
}

/// A signed count as a u64 when it fits.
fn negative_u64(v: Option<i64>) -> Option<u64> {
    v.and_then(|i| u64::try_from(i).ok())
}

pub(super) fn reply_flag(reply: Option<&Value>, key: &str) -> bool {
    reply.and_then(|r| r.get(key)).and_then(Value::as_bool) == Some(true)
}

pub(super) fn bad_reply(reply: Option<&Value>) -> bool {
    matches!(
        reply.and_then(|r| r.get("kind")).and_then(Value::as_str),
        Some("npc" | "obj" | "loc" | "use-on" | "teleport" | "attack" | "eat" | "fight")
    )
}
