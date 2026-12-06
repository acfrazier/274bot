//! The prayer, range and supply-read calls: prayer choice and sipping,
//! attack/engage ranges, the gap rule, key state and escape runes.

use super::rules::{
    arg, arg_text, attack_range, chase, field, flag, gap_to, in_cell, key_state, key_status, num,
    spot,
};
use crate::combat::policy;
use crate::hunt::scene::{self};
use serde_json::{json, Value};

const PROTECT_FROM_MELEE: &str = "Protect from Melee";
const ANTIFIRE_MARGIN_TICKS: f64 = 20.0;

/// The prayer, range and supply-read calls; the antifire pair chains behind.
pub(super) fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    supply_reads(name, args).or_else(|_| antifire_reads(name, args))
}

fn supply_reads(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "prayerFor" => Ok(prayer_for(args)),
        "prayerSipDue" => Ok(prayer_sip_due(args)),
        "attackRangeFor" => Ok(attack_range_for(args)),
        "engageRangeFor" => Ok(engage_range_for(args)),
        "gapTo" => Ok(gap_to_call(args)),
        "keyStatus" => Ok(key_status_call(args)),
        "escapeRunesFor" => escape_runes_for(args),
        "inCell" => Ok(json!(in_cell())),
        "keyState" => Ok(key_state_call(args)),
        _ => Err(format!("not impl: hunting {name}")),
    }
}

fn antifire_reads(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "antifireDue" => Ok(antifire_due(args)),
        "antifireLapsed" => Ok(antifire_lapsed(args)),
        _ => Err(format!("not impl: hunting {name}")),
    }
}

fn antifire_due(args: &[Value]) -> Value {
    let s = arg(args, 0);
    json!(
        flag(field(s, "inLair"))
            && num(field(s, "tick")) >= num(field(s, "until")) - ANTIFIRE_MARGIN_TICKS
    )
}

fn antifire_lapsed(args: &[Value]) -> Value {
    json!(flag(arg(args, 0)) && !flag(arg(args, 1)))
}
fn prayer_for(args: &[Value]) -> Value {
    if chase(&arg_text(args, 0), flag(arg(args, 1))) {
        json!(PROTECT_FROM_MELEE)
    } else {
        Value::Null
    }
}

fn prayer_sip_due(args: &[Value]) -> Value {
    let (points, max) = (num(arg(args, 0)) as i32, num(arg(args, 1)) as i32);
    json!(policy::prayer_sip_due(points, max))
}

fn attack_range_for(args: &[Value]) -> Value {
    attack_range(&arg_text(args, 0))
}

fn engage_range_for(args: &[Value]) -> Value {
    let style = arg_text(args, 0);
    match attack_range(&style).as_f64() {
        Some(range) if style != "melee" => json!(range - 1.0),
        Some(range) => json!(range),
        None => json!(f64::NAN),
    }
}

fn gap_to_call(args: &[Value]) -> Value {
    json!(gap_to(
        spot(arg(args, 0)),
        spot(arg(args, 1)),
        num(arg(args, 2))
    ))
}

fn key_status_call(args: &[Value]) -> Value {
    json!(key_status(num(arg(args, 0)), num(arg(args, 1))))
}

fn escape_runes_for(args: &[Value]) -> Result<Value, String> {
    let id = arg_text(args, 0);
    match crate::escape_runes::escape_runes_for_optional(scene::selected_data().as_deref(), &id) {
        Ok(fact) => Ok(json!({
            "runes": fact.runes.iter().map(|r| json!({ "rune": r.rune, "count": r.count })).collect::<Vec<_>>(),
            "level": fact.level,
            "label": fact.label,
        })),
        // Frozen: an id the catalog does not name casts nothing.
        Err(_) => Ok(json!({ "runes": [], "level": 0, "label": id })),
    }
}

fn key_state_call(args: &[Value]) -> Value {
    match arg(args, 0)
        .and_then(Value::as_i64)
        .and_then(|id| i32::try_from(id).ok())
    {
        Some(id) => json!(key_state(id)),
        None => json!("held"),
    }
}
