use super::effects::{emit_log, emit_named_withdraw, emit_withdraw};
use super::inventory::{
    eq_name, find_named, food_count, food_forms, held, held_name, is_food_name, pack_full,
    slotted_count_id,
};
use super::plan::{casts_left, escape_fact, escape_targets, rune_targets, BankProj, KeyArm, Plan};
use super::scene::{observation, BankObservation};
use super::state::{BankRuntime, Item, Phase, Stage};
use super::{FOOD_GUARD, SHIELD};
use serde_json::{json, Value};

/// Frozen `withdrawFoodTo` ends the top-up leg and the acquire stop's
/// withdrawals; the trip goes on to the key.
fn after_food(rt: &BankRuntime, proj: &BankProj) -> Stage {
    if rt.in_topup || proj.acquire {
        Stage::Close
    } else {
        Stage::Key
    }
}

/// A trip withdraws food when asked; the acquire stop only for a fetch
/// from Velrak (frozen `if (!fromBank) withdrawFoodTo(h)`).
fn wants_food(rt: &BankRuntime, proj: &BankProj) -> bool {
    if proj.acquire {
        return rt
            .plan
            .as_ref()
            .is_some_and(|plan| plan.key == KeyArm::Fetch);
    }
    proj.withdraw_food
}

pub(super) fn food(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.food_done || !wants_food(rt, proj) {
        rt.food_done = true;
        rt.stage = after_food(rt, proj);
        return None;
    }
    if !rt.food_announced {
        rt.food_announced = true;
        rt.status(format!("withdrawing {}", proj.food_name));
    }
    let obs = observation();
    let forms = food_forms(&proj.food_name);
    let have = food_count(&obs, &forms);
    let plan = rt.plan.as_ref();
    let seen = plan.is_none_or(|plan| plan.food_seen);
    if have == 0 && !seen && !rt.food_warned {
        rt.food_warned = true;
        rt.food_done = true;
        return Some(emit_log(
            rt,
            format!(
                "WARNING: no '{}' in the bank. Deposit food to resume eating.",
                proj.food_name
            ),
        ));
    }
    if have >= proj.food_want || rt.food_rounds >= FOOD_GUARD || pack_full(&obs) {
        rt.food_done = true;
        rt.stage = after_food(rt, proj);
        return None;
    }
    let row = obs
        .bank
        .iter()
        .find(|row| row.count > 0 && is_food_name(&row.name, &forms) && !row.name.is_empty());
    let Some(row) = row.cloned() else {
        rt.food_done = true;
        if have == 0 && !rt.food_warned {
            rt.food_warned = true;
            return Some(emit_log(
                rt,
                format!(
                    "WARNING: no '{}' in the bank. Deposit food to resume eating.",
                    proj.food_name
                ),
            ));
        }
        rt.stage = after_food(rt, proj);
        return None;
    };
    Some(emit_named_withdraw(rt, &row, have, proj.food_want, false))
}

pub(super) fn key_arm(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.key_done || rt.in_topup {
        rt.stage = Stage::Gear;
        return None;
    }
    rt.key_done = true;
    let plan = rt.plan.clone();
    let Some(plan) = plan else {
        return Some(rt.yield_value(false));
    };
    match plan.key {
        KeyArm::Skip | KeyArm::Held | KeyArm::Opaque => {
            rt.stage = Stage::Gear;
            None
        }
        KeyArm::Nameless => Some(rt.yield_value(false)),
        KeyArm::Fetch => {
            let name = if plan.key_name.is_empty() {
                "key".to_string()
            } else {
                plan.key_name
            };
            Some(emit_log(
                rt,
                format!(
                    "no '{name}' in the bank or in the pack. Velrak has to hand out another one."
                ),
            ))
        }
        KeyArm::Bank => withdraw_bank_key(rt, proj, &plan),
    }
}

/// The bank key arm: withdraw the key row the plan names.
fn withdraw_bank_key(rt: &mut BankRuntime, proj: &BankProj, plan: &Plan) -> Option<Value> {
    let obs = observation();
    let Some(item) = &proj.key_item else {
        rt.stage = Stage::Gear;
        return None;
    };
    let row = obs
        .bank
        .iter()
        .find(|row| row.id == item.id && row.count > 0)
        .cloned();
    let Some(row) = row else {
        return Some(rt.yield_value(false));
    };
    if row.name.trim().is_empty() {
        return Some(rt.yield_value(false));
    }
    let name = if plan.key_name.is_empty() {
        row.name.clone()
    } else {
        plan.key_name.clone()
    };
    rt.status(format!("withdrawing the {name}"));
    Some(emit_withdraw(
        rt,
        &row,
        "Withdraw-1",
        true,
        slotted_count_id(&obs, row.id),
    ))
}

pub(super) fn gear(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.in_topup {
        rt.stage = Stage::Coins;
        return None;
    }
    if !rt.gear_ready {
        if let Some(parked) = park_for_shield(rt, proj) {
            return Some(parked);
        }
        gather_gear_names(rt, proj);
    }
    let obs = observation();
    while rt.gear_i < rt.gear_names.len() {
        let name = rt.gear_names[rt.gear_i].clone();
        rt.gear_i += 1;
        if held_name(&obs, &name) {
            continue;
        }
        let Some(row) = find_named(&obs.bank, &name).cloned() else {
            return Some(emit_log(
                rt,
                format!(
                    "WARNING: no '{name}' in the bank. Carrying on with the gear already worn."
                ),
            ));
        };
        return Some(emit_withdraw(rt, &row, "Withdraw-1", false, 0));
    }
    rt.stage = if proj.acquire {
        Stage::Food
    } else {
        Stage::Coins
    };
    None
}

/// The shield park: a needed shield the bank never showed stops the trip.
fn park_for_shield(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    let plan = rt.plan.as_ref();
    if !plan.is_some_and(|plan| plan.needs_shield && !plan.shield_seen) {
        return None;
    }
    rt.phase = Phase::AckPark;
    let reason = if proj.fire_at_range {
        "the metal dragons breathe fire at range, so every style here wears the Dragonfire shield, and there is none in the bank or worn. Duke Horacio in Lumbridge Castle hands one out free."
    } else {
        "melee needs the Dragonfire shield and there is none in the bank or worn. Duke Horacio in Lumbridge Castle hands one out free, or switch to mage or range, which fight from a fire-proof safespot."
    };
    Some(rt.emit(json!({ "kind": "park", "reason": reason })))
}

/// The gear list the wear pass walks: shield, weapon, wear and carry.
fn gather_gear_names(rt: &mut BankRuntime, proj: &BankProj) {
    let plan = rt.plan.as_ref();
    let mut names = Vec::new();
    if plan.is_some_and(|plan| plan.needs_shield) {
        names.push(SHIELD.to_string());
    }
    if !proj.weapon.is_empty() {
        names.push(proj.weapon.clone());
    }
    names.extend(proj.wear.iter().cloned());
    names.extend(proj.carry.iter().cloned());
    rt.gear_names = names.into_iter().filter(|name| !name.is_empty()).collect();
    rt.gear_i = 0;
    rt.gear_ready = true;
}

/// Start (or continue) withdrawing `name` toward `target`, remembering
/// where it began for its `withdrew …` line.
fn begin_item(rt: &mut BankRuntime, name: &str, have: i32, target: i32) {
    match rt.item.as_mut() {
        Some(item) if eq_name(&item.name, name) => item.last = have,
        _ => {
            rt.item = Some(Item {
                name: name.to_string(),
                start: have,
                last: have,
                target,
            })
        }
    }
}

pub(super) fn coins(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if let Some(item) = rt.item.take() {
        let have = held(&observation(), "Coins");
        let got = have - item.start;
        if got > 0 {
            rt.log(format!("withdrew {got} coins ({have}/{})", item.target));
        } else {
            rt.log(format!("WARNING: the bank cannot cover the {} coins the way in costs. Deposit coins to resume.", item.target));
        }
    }
    if rt.coins_done || rt.in_topup {
        rt.stage = Stage::Style;
        return None;
    }
    rt.coins_done = true;
    let Some(target) = proj.coins else {
        rt.stage = Stage::Style;
        return None;
    };
    let obs = observation();
    let have = held(&obs, "Coins");
    if have >= target {
        rt.stage = Stage::Style;
        return None;
    }
    rt.status("withdrawing coins".into());
    let Some(row) = find_named(&obs.bank, "Coins").cloned() else {
        return Some(emit_log(
            rt,
            format!("WARNING: the bank cannot cover the {target} coins the way in costs. Deposit coins to resume."),
        ));
    };
    begin_item(rt, "Coins", have, target);
    Some(emit_named_withdraw(rt, &row, have, target, false))
}

/// Frozen `withdrawStyleSupplies`.
pub(super) fn style_supplies(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.in_topup {
        rt.stage = Stage::Escape;
        return None;
    }
    if !rt.style_ready {
        rt.style_ready = true;
        rt.style_i = 0;
    }
    let obs = observation();
    if proj.style.eq_ignore_ascii_case("mage") {
        if let Some(effect) = mage_supplies(rt, proj, &obs) {
            return Some(effect);
        }
    } else if proj.style.eq_ignore_ascii_case("range") && !proj.ammo.is_empty() {
        if let Some(effect) = range_supplies(rt, proj, &obs) {
            return Some(effect);
        }
    }
    rt.stage = Stage::Escape;
    None
}

/// The mage style: announce, close out the in-flight item, withdraw the
/// rune targets, then warn once when not even one cast is supplied.
fn mage_supplies(rt: &mut BankRuntime, proj: &BankProj, obs: &BankObservation) -> Option<Value> {
    if !rt.style_announced {
        rt.style_announced = true;
        rt.status("withdrawing runes".into());
    }
    if let Some(item) = rt.item.take() {
        let have = held(obs, &item.name);
        rt.log(format!(
            "withdrew {} {} ({have}/{})",
            have - item.start,
            item.name,
            item.target
        ));
    }
    if let Some(effect) = withdraw_runes(rt, proj, obs) {
        return Some(effect);
    }
    if !rt.style_checked {
        rt.style_checked = true;
        if casts_left(proj, obs) < 1.0 {
            rt.log(format!(
                "WARNING: the bank cannot supply a single '{}' cast. Deposit runes to resume.",
                proj.spell
            ));
        }
    }
    None
}

/// Walk the rune targets in order; the first short one starts a withdraw.
fn withdraw_runes(rt: &mut BankRuntime, proj: &BankProj, obs: &BankObservation) -> Option<Value> {
    let runes = rune_targets(proj, obs);
    while rt.style_i < runes.len() {
        let rune = runes[rt.style_i].clone();
        rt.style_i += 1;
        let have = held(obs, &rune.name);
        if have >= rune.count {
            continue;
        }
        let Some(row) = find_named(&obs.bank, &rune.name).cloned() else {
            rt.log(format!("withdrew 0 {} ({have}/{})", rune.name, rune.count));
            continue;
        };
        begin_item(rt, &rune.name, have, rune.count);
        return Some(emit_named_withdraw(rt, &row, have, rune.count, false));
    }
    None
}

/// The range style: withdraw the ammo once, then report what arrived.
fn range_supplies(rt: &mut BankRuntime, proj: &BankProj, obs: &BankObservation) -> Option<Value> {
    if rt.style_i == 0 {
        rt.style_i = 1;
        rt.status(format!("withdrawing {}", proj.ammo));
        let have = held(obs, &proj.ammo);
        if have < proj.ammo_want {
            if let Some(row) = find_named(&obs.bank, &proj.ammo).cloned() {
                begin_item(rt, &proj.ammo, have, proj.ammo_want);
                return Some(emit_named_withdraw(rt, &row, have, proj.ammo_want, false));
            }
        }
    }
    if !rt.style_checked {
        rt.style_checked = true;
        report_ammo(rt, proj, obs);
    }
    None
}

/// The range style's closing line: what arrived, or the warning that
/// neither bank nor pack can supply the ammo.
fn report_ammo(rt: &mut BankRuntime, proj: &BankProj, obs: &BankObservation) {
    let got = rt
        .item
        .take()
        .map_or(0, |item| held(obs, &item.name) - item.start);
    let worn: i32 = obs
        .equipment
        .iter()
        .filter(|row| eq_name(&row.name, &proj.ammo))
        .map(|row| row.count.max(0))
        .sum();
    if got > 0 {
        rt.log(format!("withdrew {got} {}", proj.ammo));
    } else if held(obs, &proj.ammo) + worn == 0 {
        rt.log(format!(
            "WARNING: no '{}' in the bank. Deposit ammo to resume.",
            proj.ammo
        ));
    }
}

/// Frozen `withdrawEscapeRunes`: stock the escape, then warn once when it
/// still cannot be cast.
pub(super) fn escape_runes(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.in_topup {
        rt.stage = Stage::Flasks;
        return None;
    }
    if !rt.escape_ready {
        rt.escape_ready = true;
        rt.escape_i = 0;
    }
    let obs = observation();
    let runes = escape_targets(proj);
    while rt.escape_i < runes.len() {
        let rune = runes[rt.escape_i].clone();
        rt.escape_i += 1;
        let have = held(&obs, &rune.name);
        if have >= rune.count {
            continue;
        }
        let Some(row) = find_named(&obs.bank, &rune.name).cloned() else {
            continue;
        };
        return Some(emit_named_withdraw(rt, &row, have, rune.count, false));
    }
    if !rt.escape_checked {
        rt.escape_checked = true;
        warn_escape_shortfall(rt, proj);
    }
    rt.stage = Stage::Flasks;
    None
}

/// The escape warning: why the site's teleport still cannot be cast.
fn warn_escape_shortfall(rt: &mut BankRuntime, proj: &BankProj) {
    if let Some(esc) = escape_fact(proj) {
        let per_cast: Vec<(String, i32)> = esc
            .runes
            .iter()
            .map(|r| (r.rune.clone(), r.count))
            .collect();
        if let Some(why) = crate::hunt::teleport_out::escape_shortfall(esc.level, &per_cast) {
            rt.log(format!(
                "WARNING: the {} cannot be cast ({why}). The next trip walks out through the gate.",
                esc.label
            ));
        }
    }
}

/// Frozen `withdrawFlasks`: each plan topped up across its dose forms.
pub(super) fn flasks(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.in_topup {
        rt.stage = Stage::Wear;
        return None;
    }
    if !rt.flask_ready {
        rt.flask_ready = true;
        rt.flask_i = 0;
    }
    let obs = observation();
    while rt.flask_i < proj.flasks.len() {
        let plan = proj.flasks[rt.flask_i].clone();
        let doses = if plan.doses.is_empty() {
            vec![plan.name.clone()]
        } else {
            plan.doses.clone()
        };
        let have = doses.iter().map(|dose| held(&obs, dose)).sum::<i32>();
        let stalled = rt
            .item
            .as_ref()
            .is_some_and(|item| eq_name(&item.name, &plan.name) && have <= item.last);
        let row = find_named(&obs.bank, &plan.name).cloned();
        let Some(row) = row.filter(|_| have < plan.want && !pack_full(&obs) && !stalled) else {
            rt.flask_i += 1;
            let start = rt
                .item
                .take()
                .filter(|item| eq_name(&item.name, &plan.name))
                .map_or(have, |item| item.start);
            if have > start {
                rt.log(format!("withdrew {} {}", have - start, plan.name));
            } else if have == 0 {
                rt.log(format!(
                    "WARNING: no '{}' in the bank. The trip goes without.",
                    plan.name
                ));
            }
            continue;
        };
        begin_item(rt, &plan.name, have, plan.want);
        return Some(emit_withdraw(rt, &row, "Withdraw-1", false, have));
    }
    rt.stage = Stage::Wear;
    None
}
