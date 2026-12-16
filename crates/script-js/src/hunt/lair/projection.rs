//! The Enter projection: the site row's gates, approach and kept fields,
//! and the reply readers the machine reads.

use crate::hunt::fight::{Area, Tile};
use crate::hunt::wire::{i32_of, parse_boxes, parse_tile};
use serde_json::Value;

#[derive(Clone, Debug)]
pub(super) struct TalkGate {
    pub(super) npc: String,
    pub(super) op: String,
    pub(super) choose: String,
    pub(super) stand: Tile,
}

#[derive(Clone, Debug)]
pub(super) struct FeeGate {
    pub(super) npc: String,
    pub(super) op: String,
    pub(super) coins: i32,
    pub(super) stand: Tile,
    pub(super) entrance_loc: i32,
    pub(super) entrance_op: String,
    pub(super) paid_line: String,
    pub(super) prepaid_line: String,
}

#[derive(Clone, Debug)]
pub(super) struct Gate {
    pub(super) loc_id: i32,
    pub(super) op: String,
    pub(super) outside: Tile,
}

#[derive(Clone, Debug)]
pub struct EnterProj {
    pub(super) parked: bool,
    pub(super) shield_ready: bool,
    pub(super) hp_fraction: f64,
    pub(super) panic_hp: f64,
    pub(super) key: String,
    pub(super) area: Area,
    pub(super) approach: Vec<Tile>,
    pub(super) talk: Option<TalkGate>,
    pub(super) fee: Option<FeeGate>,
    pub(super) gate: Option<Gate>,
    pub(super) key_item: Option<(i32, String)>,
    pub(super) loc_ids: Vec<i32>,
}

/// A posted string field, `default` when absent or not a string.
fn string_or(input: &Value, key: &str, default: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .to_string()
}

/// The origin tile a gate stand falls back to when the row omits it.
const ORIGIN: Tile = Tile {
    x: 0,
    z: 0,
    level: 0,
};

fn parse_talk_gate(input: &Value) -> Option<TalkGate> {
    let v = input.get("talkGate")?;
    if !v.is_object() {
        return None;
    }
    Some(TalkGate {
        npc: string_or(v, "npc", ""),
        op: string_or(v, "op", "Talk-to"),
        choose: string_or(v, "choose", ""),
        stand: parse_tile(v.get("stand")).unwrap_or(ORIGIN),
    })
}

fn parse_fee_gate(input: &Value) -> Option<FeeGate> {
    let v = input.get("feeGate")?;
    if !v.is_object() {
        return None;
    }
    Some(FeeGate {
        npc: string_or(v, "npc", ""),
        op: string_or(v, "op", "Pay"),
        coins: i32_of(v.get("coins")),
        stand: parse_tile(v.get("stand")).unwrap_or(ORIGIN),
        entrance_loc: entrance_loc(v),
        entrance_op: entrance_op(v),
        paid_line: string_or(v, "paidLine", ""),
        prepaid_line: string_or(v, "prepaidLine", ""),
    })
}

/// The fee gate's entrance location id, `0` when the row omits it.
fn entrance_loc(v: &Value) -> i32 {
    let entrance = v.get("entrance");
    i32_of(entrance.and_then(|e| e.get("locId")))
}

/// The fee gate's entrance action, `Enter` when the row omits it.
fn entrance_op(v: &Value) -> String {
    let entrance = v.get("entrance");
    entrance
        .and_then(|e| e.get("op"))
        .and_then(Value::as_str)
        .unwrap_or("Enter")
        .to_string()
}

fn parse_gate(input: &Value) -> Option<Gate> {
    let v = input.get("gate")?;
    if !v.is_object() {
        return None;
    }
    Some(Gate {
        loc_id: i32_of(v.get("locId")),
        op: string_or(v, "op", "Open"),
        outside: parse_tile(v.get("outside")).unwrap_or(ORIGIN),
    })
}

fn parse_key_item(input: &Value) -> Option<(i32, String)> {
    let v = input.get("keyItem")?;
    if !v.is_object() {
        return None;
    }
    Some((i32_of(v.get("id")), string_or(v, "name", "")))
}

/// One posted location row: a whole number, or its `locId`/`id` field.
fn push_loc_id(ids: &mut Vec<i32>, v: Option<&Value>) {
    let Some(v) = v else {
        return;
    };
    if let Some(n) = v.as_i64() {
        ids.push(n as i32);
        return;
    }
    if let Some(n) = v.get("locId").and_then(Value::as_i64) {
        ids.push(n as i32);
    }
    if let Some(n) = v.get("id").and_then(Value::as_i64) {
        ids.push(n as i32);
    }
}

/// The route and approach location ids, then the gate and fee entrance ids.
fn parse_route_ids(input: &Value, gate: Option<&Gate>, fee: Option<&FeeGate>) -> Vec<i32> {
    let mut loc_ids = Vec::new();
    for key in ["route", "approach"] {
        if let Some(rows) = input.get(key).and_then(Value::as_array) {
            for stop in rows {
                push_loc_id(&mut loc_ids, Some(stop));
            }
        }
    }
    if let Some(id) = gate.map(|g| g.loc_id) {
        loc_ids.push(id);
    }
    if let Some(id) = fee.map(|f| f.entrance_loc) {
        loc_ids.push(id);
    }
    loc_ids
}

/// The approach walk tiles, empty when the row is absent.
fn parse_approach(input: &Value) -> Vec<Tile> {
    let Some(rows) = input.get("approach").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| parse_tile(Some(row)))
        .collect()
}

fn parse_bool(input: &Value, key: &str) -> bool {
    input.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn parse_f64(input: &Value, key: &str, default: f64) -> f64 {
    input.get(key).and_then(Value::as_f64).unwrap_or(default)
}

pub(super) fn parse_proj(input: &Value) -> EnterProj {
    let talk = parse_talk_gate(input);
    let fee = parse_fee_gate(input);
    let gate = parse_gate(input);
    let key_item = parse_key_item(input);
    let loc_ids = parse_route_ids(input, gate.as_ref(), fee.as_ref());
    let approach = parse_approach(input);
    EnterProj {
        parked: parse_bool(input, "parked"),
        shield_ready: parse_bool(input, "shieldReady"),
        hp_fraction: parse_f64(input, "hpFraction", 1.0),
        panic_hp: parse_f64(input, "panicHp", 0.2),
        key: string_or(input, "key", ""),
        area: Area::of(parse_boxes(input)),
        approach,
        talk,
        fee,
        gate,
        key_item,
        loc_ids,
    }
}

/// Whether a reply carries an effect this machine did not ask for.
pub(super) fn unexpected(reply: Option<&Value>) -> bool {
    let Some(reply) = reply else {
        return false;
    };
    if reply.get("eatOk").is_some() {
        return true;
    }
    let kind = reply.get("kind").and_then(Value::as_str).unwrap_or("");
    let op = reply.get("op").and_then(Value::as_str).unwrap_or("");
    let action = reply.get("action").and_then(Value::as_str).unwrap_or("");
    matches!(
        kind,
        "walk-to" | "bank-open" | "attack" | "teleport" | "wait-fed-done"
    ) || matches!(op, "walk-to" | "bank-open" | "attack" | "teleport")
        || action.eq_ignore_ascii_case("attack")
}
