//! The loot, clue and guard calls (`guarded.ts`): sighting notes, clue
//! drops, the loot guard radius and the style/shield gates.

use super::rules::{arg, arg_text, body_origin, field, flag, gap_to, is_clue_obj, num, spot};
use crate::hunt::scene::{self};
use serde_json::{json, Value};

const LOOT_GUARD: f64 = 4.0;
const SHIELD_AT_RANGE: &str = "the metal dragons breathe fire at range, so every style here wears the Dragonfire shield, and there is none in the bank or worn. Duke Horacio in Lumbridge Castle hands one out free.";
const SHIELD_MELEE: &str = "melee needs the Dragonfire shield and there is none in the bank or worn. Duke Horacio in Lumbridge Castle hands one out free, or switch to mage or range, which fight from a fire-proof safespot.";
const RANGE_REFUSED: &str = "range cannot fight the metal dragons: every style here wears the Dragonfire shield against the far breath, and a bow needs both hands. Switch to mage or melee.";

/// The loot, clue and guard calls.
pub(super) fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "bodyOrigin" => Ok(body_origin_call(args)),
        "noteSighting" => Ok(note_sighting(args)),
        "settled" => Ok(settled(args)),
        "lootReach" => Ok(loot_reach(args)),
        "isClueObj" => Ok(is_clue_obj_call(args)),
        "wantsDrop" => wants_drop(args),
        "guarded" => Ok(guarded(args)),
        "shieldGate" => Ok(shield_gate(args)),
        "styleGate" => Ok(style_gate(args)),

        _ => Err(format!("not impl: hunting {name}")),
    }
}

fn body_origin_call(args: &[Value]) -> Value {
    let (x, z) = body_origin(spot(arg(args, 0)), num(arg(args, 1)));
    json!({ "x": x, "z": z })
}

fn note_sighting(args: &[Value]) -> Value {
    let prev = arg(args, 0).filter(|v| v.is_object());
    let tile = spot(arg(args, 1));
    let now = arg(args, 2).cloned().unwrap_or(Value::Null);
    match prev {
        Some(prev) if spot(Some(prev)) == tile => {
            let mut next = prev.clone();
            next["at"] = now;
            next
        }
        _ => json!({ "x": tile.0, "z": tile.1, "since": now, "at": now }),
    }
}

fn settled(args: &[Value]) -> Value {
    let s = arg(args, 0).filter(|v| v.is_object());
    json!(s.is_some_and(|s| num(arg(args, 1)) - num(s.get("since")) >= num(arg(args, 2))))
}

fn loot_reach(args: &[Value]) -> Value {
    json!(if flag(arg(args, 0)) { 14 } else { 10 })
}

fn is_clue_obj_call(args: &[Value]) -> Value {
    json!(arg(args, 0)
        .and_then(Value::as_i64)
        .is_some_and(|id| { i32::try_from(id).is_ok_and(is_clue_obj) }))
}

fn wants_drop(args: &[Value]) -> Result<Value, String> {
    let (item, f) = (arg(args, 0), arg(args, 1));
    let id = posted_id(item);
    if flag(field(f, "solveClues")) && is_clue_obj(id) {
        return Ok(json!(true));
    }
    let name = field(item, "name").and_then(Value::as_str).unwrap_or("");
    if name.is_empty() {
        return Ok(json!(false));
    }
    let lower = name.to_lowercase();
    if wants_bone(f, &lower) {
        return Ok(json!(true));
    }
    Ok(json!(wants_common(f, &lower, name, id)))
}

/// The posted item id, -1 when absent or out of range.
fn posted_id(item: Option<&Value>) -> i32 {
    let id = field(item, "id").and_then(Value::as_i64).unwrap_or(-1);
    i32::try_from(id).unwrap_or(-1)
}

/// The drop is a bone the settings bury.
fn wants_bone(f: Option<&Value>, lower: &str) -> bool {
    let bone = field(f, "boneName").and_then(Value::as_str).unwrap_or("");
    flag(field(f, "buryBones")) && lower == bone.to_lowercase()
}

/// The drop is listed loot, or a common bank loot the settings keep.
fn wants_common(f: Option<&Value>, lower: &str, name: &str, id: i32) -> bool {
    loot_listed(f, lower)
        || (flag(field(f, "bankCommon"))
            && api::content::matches_common_bank_loot(scene::random_event_casket_id(), name, id))
}

/// The drop name is in the settings' loot list.
fn loot_listed(f: Option<&Value>, lower: &str) -> bool {
    field(f, "loot")
        .and_then(Value::as_array)
        .is_some_and(|loot| contains_str(loot, lower))
}

/// Any listed entry equals this name.
fn contains_str(loot: &[Value], lower: &str) -> bool {
    loot.iter().any(|l| l.as_str() == Some(lower))
}

fn guarded(args: &[Value]) -> Value {
    let drop = spot(arg(args, 0));
    let radius = arg(args, 2).and_then(Value::as_f64).unwrap_or(LOOT_GUARD);
    let bodies = arg(args, 1)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    json!(bodies
        .iter()
        .any(|b| gap_to(drop, spot(b.get("tile")), num(b.get("size"))) <= radius))
}

fn shield_gate(args: &[Value]) -> Value {
    let (style, at_range) = (arg_text(args, 0), flag(arg(args, 1)));
    if flag(arg(args, 2)) || (style != "melee" && !at_range) {
        Value::Null
    } else if at_range {
        json!(SHIELD_AT_RANGE)
    } else {
        json!(SHIELD_MELEE)
    }
}

fn style_gate(args: &[Value]) -> Value {
    if arg_text(args, 0) != "range" || !flag(arg(args, 1)) {
        Value::Null
    } else {
        json!(RANGE_REFUSED)
    }
}
