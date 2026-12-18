//! The combat and safespot calls (`logic.ts`): chase, safespot rotation,
//! retreat and hold decisions, and spot geometry.

use super::rules::{arg, arg_text, chase, field, flag, nearest, num, spot, spots};
use crate::hunt::fight::SAFESPOT_BLIND_MS;
use serde_json::{json, Value};

/// The combat and safespot calls.
pub(super) fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "chasesTarget" => Ok(chases_target(args)),
        "nextSafespot" => Ok(next_safespot(args)),
        "hurtOnSpot" => Ok(hurt_on_spot(args)),
        "retreatDue" => Ok(retreat_due(args)),
        "lootHalts" => Ok(loot_halts(args)),
        "holdDue" => Ok(hold_due(args)),
        "nearestSpot" | "nextApproachIndex" => Ok(nearest_spot(args, name == "nextApproachIndex")),
        "retreatAim" => Ok(retreat_aim(args)),
        "chaseMode" => Ok(chase_mode(args)),
        _ => Err(format!("not impl: hunting {name}")),
    }
}

fn chases_target(args: &[Value]) -> Value {
    let style = arg_text(args, 0);
    let key = arg_text(args, 1);
    let blue_site = matches!(
        key.as_str(),
        "taverley-blue" | "heroes-blue" | "gutanoth-blue"
    );
    json!(chase(&style, flag(arg(args, 2)) || blue_site))
}

fn next_safespot(args: &[Value]) -> Value {
    let s = arg(args, 0);
    let (index, spots) = (num(field(s, "index")), num(field(s, "spots")));
    if spots <= 1.0 {
        json!(0)
    } else if !flag(field(s, "hurt")) && num(field(s, "blindMs")) < SAFESPOT_BLIND_MS as f64 {
        json!(index)
    } else {
        json!((index + 1.0) % spots)
    }
}

fn hurt_on_spot(args: &[Value]) -> Value {
    let s = arg(args, 0);
    let (last, hp) = (num(field(s, "lastHp")), num(field(s, "hp")));
    json!(!flag(field(s, "rangedThreat")) && flag(field(s, "onSpot")) && last >= 0.0 && hp < last)
}

fn retreat_due(args: &[Value]) -> Value {
    let s = arg(args, 0);
    let retreat = num(field(s, "retreatHp"));
    if !flag(field(s, "inLair"))
        || num(field(s, "spots")) <= 0.0
        || flag(field(s, "onSafespot"))
        || retreat <= 0.0
    {
        json!(false)
    } else {
        json!(!flag(field(s, "hasFood")) || num(field(s, "hpFrac")) < retreat)
    }
}

fn loot_halts(args: &[Value]) -> Value {
    let s = arg(args, 0);
    let (hp, panic, retreat) = (
        num(field(s, "hpFrac")),
        num(field(s, "panicHp")),
        num(field(s, "retreatHp")),
    );
    json!(hp < panic || (retreat > 0.0 && hp < retreat))
}

fn hold_due(args: &[Value]) -> Value {
    let s = arg(args, 0);
    json!(flag(field(s, "hasFood")) || !flag(field(s, "onSafespot")))
}

fn nearest_spot(args: &[Value], swap: bool) -> Value {
    let (from, rows) = if swap {
        (arg(args, 1), arg(args, 0))
    } else {
        (arg(args, 0), arg(args, 1))
    };
    json!(nearest(spot(from), &spots(rows)))
}

fn retreat_aim(args: &[Value]) -> Value {
    let s = arg(args, 0);
    let spots = spots(field(s, "spots"));
    let index = field(s, "rotated")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| nearest(spot(field(s, "from")), &spots) as f64);
    let next = if spots.is_empty() {
        index
    } else {
        (index + 1.0) % spots.len() as f64
    };
    json!({ "index": index, "next": next })
}

fn chase_mode(args: &[Value]) -> Value {
    json!(chase(&arg_text(args, 0), flag(arg(args, 1))))
}
