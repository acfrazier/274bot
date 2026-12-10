//! Worn-weapon, supply-aggregate, and 28-slot backpack encoders for [`super::Obs2196`].

use api::snapshot::GameSnapshot;
use api::spell_requirements::RIGHT_HAND_SLOT;
use script::combat::tables::{PotionKind, StyleMask};
use script::combat::CombatTables;

use super::action::SlotCooldowns;
use super::action_items::{
    available_escape_teleport, best_melee_switch, best_ranged_switch, best_spec_switch,
    classify_item, first_charged_glory, potion_doses_of, varp_value, worn_obj_at_slot,
    ItemSemanticClass,
};

const SHIELD_SLOT: i32 = 5;

#[derive(Default)]
struct SupplyTotals {
    std_food_cnt: i32,
    total_heal_hp: i32,
    karambwan_cnt: i32,
    pray_doses: i32,
    boost_doses: i32,
    antipois_doses: i32,
    occupied_slots: i32,
}

/// Encode `obs_f32[32..52]` (`20` scalars: worn style/rate/range/spec + aggregate supplies).
pub(crate) fn encode_worn_and_supplies(
    out: &mut [f32],
    snapshot: &GameSnapshot,
    tables: &CombatTables,
) {
    encode_worn_weapon(&mut out[0..8], snapshot, tables);
    let totals = tally_backpack_supplies(snapshot, tables);
    out[8] = (totals.std_food_cnt as f32 / 28.0).clamp(0.0, 1.0);
    out[9] = (totals.total_heal_hp as f32 / 500.0).clamp(0.0, 1.5);
    out[10] = (totals.karambwan_cnt as f32 / 14.0).clamp(0.0, 2.0);
    out[11] = (totals.pray_doses as f32 / 32.0).clamp(0.0, 2.0);
    out[12] = (totals.boost_doses as f32 / 16.0).clamp(0.0, 2.0);
    out[13] = (totals.antipois_doses as f32 / 16.0).clamp(0.0, 2.0);
    out[14] = f32::from(u8::from(
        available_escape_teleport(snapshot, tables).is_some(),
    ));
    out[15] = f32::from(u8::from(first_charged_glory(snapshot, tables).is_some()));
    let free_slots = (28 - totals.occupied_slots).clamp(0, 28);
    out[16] = free_slots as f32 / 28.0;
    out[17] = f32::from(u8::from(best_melee_switch(snapshot, tables).is_some()));
    out[18] = f32::from(u8::from(best_ranged_switch(snapshot, tables).is_some()));
    out[19] = f32::from(u8::from(best_spec_switch(snapshot, tables).is_some()));
}

fn encode_worn_weapon(out: &mut [f32], snapshot: &GameSnapshot, tables: &CombatTables) {
    let right_hand = worn_obj_at_slot(snapshot, RIGHT_HAND_SLOT);
    let (style_bits, rate, range, spec_cost) = worn_weapon_facts(right_hand, tables);
    let melee = u8::from(style_bits & StyleMask::MELEE.bits() != 0);
    let ranged = u8::from(style_bits & StyleMask::RANGED.bits() != 0);
    let magic = u8::from(style_bits & StyleMask::MAGIC.bits() != 0);
    let shield = u8::from(worn_obj_at_slot(snapshot, SHIELD_SLOT).is_some());

    out[0] = f32::from(melee);
    out[1] = f32::from(ranged);
    out[2] = f32::from(magic);
    out[3] = f32::from(rate) / 10.0;
    out[4] = f32::from(range) / 10.0;
    out[5] = (spec_cost as f32) / 1000.0;
    out[6] = (varp_value(snapshot, 43).clamp(0, 3) as f32) / 3.0;
    out[7] = f32::from(shield);
}

fn worn_weapon_facts(right_hand: Option<i32>, tables: &CombatTables) -> (u8, u8, u8, i32) {
    let Some(id) = right_hand else {
        return (StyleMask::MELEE.bits(), 4, 1, 0);
    };
    let (style_bits, rate) = match tables.weapon_style(id) {
        Some(ws) => (ws.style, ws.attackrate),
        None => (StyleMask::MELEE.bits(), 4),
    };
    let selected = tables.selected();
    let range = match selected.ranged_weapons().iter().find(|rw| rw.obj_id == id) {
        Some(rw) => rw.attackrange,
        None => 1,
    };
    let spec_cost = match selected.special_weapon(id) {
        Some(sp) => i32::from(sp.energy),
        None => 0,
    };
    (style_bits, rate, range, spec_cost)
}

fn tally_backpack_supplies(snapshot: &GameSnapshot, tables: &CombatTables) -> SupplyTotals {
    let mut totals = SupplyTotals::default();
    for item in snapshot.inventory() {
        if item.def.id < 0 || !(0..28).contains(&item.slot) {
            continue;
        }
        totals.occupied_slots += 1;
        accumulate_supply_item(&mut totals, tables, item.def.id);
    }
    totals
}

fn accumulate_supply_item(totals: &mut SupplyTotals, tables: &CombatTables, obj_id: i32) {
    if let Some(food) = tables.food(obj_id) {
        totals.total_heal_hp += food.heal.max(0);
        if food.eat_delay_arg.is_none() {
            totals.karambwan_cnt += 1;
        } else if food.heal > 0 {
            totals.std_food_cnt += 1;
        }
        return;
    }
    let Some((kind, doses)) = potion_doses_of(tables, obj_id) else {
        return;
    };
    let d = i32::from(doses);
    match kind {
        PotionKind::Prayer => totals.pray_doses += d,
        PotionKind::Antipoison | PotionKind::SuperAntipoison | PotionKind::Antifire => {
            totals.antipois_doses += d;
        }
        PotionKind::SuperAttack
        | PotionKind::SuperStrength
        | PotionKind::SuperDefence
        | PotionKind::Ranging
        | PotionKind::Magic => totals.boost_doses += d,
    }
}

/// Encode `obs_f32[52..108]` (`28 × 2`) and `obs_i32[0..56]` (`28` semantic tokens + `28` `obj_id + 1`).
pub(crate) fn encode_backpack_and_tokens(
    out_f32: &mut [f32],
    out_i32: &mut [i32],
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    cooldowns: &SlotCooldowns,
) {
    for item in snapshot.inventory() {
        if item.def.id < 0 || !(0..28).contains(&item.slot) {
            continue;
        }
        let slot = item.slot as usize;
        let class = classify_item(tables, item.def.id);
        out_i32[slot] = class as i32;
        out_i32[28 + slot] = item.def.id + 1;
        let (mag, usable) = slot_magnitude_and_usability(tables, item.def.id, class, cooldowns);
        out_f32[slot * 2] = mag;
        out_f32[slot * 2 + 1] = f32::from(u8::from(usable));
    }
}

fn slot_magnitude_and_usability(
    tables: &CombatTables,
    obj_id: i32,
    class: ItemSemanticClass,
    cooldowns: &SlotCooldowns,
) -> (f32, bool) {
    let locked = cooldowns.input_lock_rem() > 0;
    let eat_ready = !locked && cooldowns.eat_rem() == 0;
    match class {
        ItemSemanticClass::StandardFood => {
            let heal = tables.food(obj_id).map_or(0, |f| f.heal.max(0));
            ((heal as f32 / 22.0).clamp(0.0, 1.5), eat_ready)
        }
        ItemSemanticClass::ComboFood => {
            let heal = tables.food(obj_id).map_or(0, |f| f.heal.max(0));
            ((heal as f32 / 22.0).clamp(0.0, 1.5), !locked)
        }
        ItemSemanticClass::PrayerPotion
        | ItemSemanticClass::BoostPotion
        | ItemSemanticClass::CurePotion => {
            let doses = potion_doses_of(tables, obj_id).map_or(0, |(_, d)| d);
            (f32::from(doses) / 4.0, !locked)
        }
        ItemSemanticClass::Empty => (0.0, false),
        _ => (1.0, !locked),
    }
}
