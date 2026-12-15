//! Slot-safe, bank-first food supply planning (`supply_food`).
//!
//! Picks the highest-HP-per-slot food the account already owns (pack first,
//! then known bank), strictly bounded by `28 - reserved_slots` so quest items,
//! coins, teleports, and loot are never wedged out by low-HP filler like
//! cabbages.

use api::game_data::SelectedGameData;
use api::stock::Stock;
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "food_tests.rs"]
mod tests;

/// Maximum backpack slots in rev 274/289/377.
pub const PACK_CAPACITY: usize = 28;

/// Request for stocking food up to a target HP budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoodRequest {
    /// Total healing HP desired in the backpack.
    pub target_hp: i32,
    /// Minimum HP-per-slot required to be eligible (prevents cabbage-wedging).
    pub min_heal_per_slot: i32,
    /// Slots reserved for quest items, tools, teleports, coins, or loot.
    pub reserved_slots: usize,
    /// Whether known bank food may be withdrawn.
    pub include_bank: bool,
}

impl FoodRequest {
    pub fn for_hp(target_hp: i32, reserved_slots: usize) -> Self {
        Self {
            target_hp: target_hp.max(0),
            min_heal_per_slot: 5,
            reserved_slots: reserved_slots.min(PACK_CAPACITY),
            include_bank: true,
        }
    }

    pub fn max_food_slots(&self) -> usize {
        PACK_CAPACITY.saturating_sub(self.reserved_slots)
    }
}

/// Planned food supply from pack + bank.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoodPlan {
    /// HP already carried in eligible food slots.
    pub carried_hp: i32,
    /// Bank withdrawals (`(obj_id, qty)`), highest HP/slot first.
    pub withdraw: Vec<(i32, i32)>,
    /// Total HP available after withdrawals.
    pub total_hp: i32,
    /// Total backpack slots occupied by food after withdrawals.
    pub slots_used: usize,
    /// Unmet HP budget (`0` when fully satisfied).
    pub shortfall_hp: i32,
}

impl FoodPlan {
    pub fn satisfied(&self) -> bool {
        self.shortfall_hp <= 0
    }
}

/// Total HP healed by one full slot of `obj_id` (walking multi-bite `next_stage`
/// chains such as cakes and pizzas). Returns `None` for non-food, noted items,
/// or members-only items on F2P worlds.
pub fn food_hp_per_slot(data: &SelectedGameData, obj_id: i32, members: bool) -> Option<i32> {
    let item = data.item_by_id(obj_id)?;
    if item.certificate_template != -1 || item.stack_variant || (item.members && !members) {
        return None;
    }
    let mut current_id = obj_id;
    let mut total = 0_i32;
    for _ in 0..6 {
        let fact = data
            .consumption_facts()
            .iter()
            .find(|row| row.item.id == current_id)?;
        let bite = fact.fixed_hp_heal()?;
        total = total.saturating_add(bite);
        let Some(next_id) = next_healing_stage(data, fact.next_stage.as_deref()) else {
            break;
        };
        current_id = next_id;
    }
    (total > 0).then_some(total)
}

fn next_healing_stage(data: &SelectedGameData, next_alias: Option<&str>) -> Option<i32> {
    let next_item = data.item_by_alias(next_alias?)?;
    let heals = data
        .consumption_facts()
        .iter()
        .find(|row| row.item.id == next_item.id)
        .and_then(|row| row.fixed_hp_heal())
        .is_some();
    heals.then_some(next_item.id)
}

fn carried_food_hp(
    stock: &Stock<'_>,
    data: &SelectedGameData,
    members: bool,
    min_hp: i32,
    max_slots: usize,
) -> (i32, usize) {
    let Some(pack) = stock.pack else {
        return (0, 0);
    };
    let mut slots: Vec<i32> = Vec::new();
    for row in pack.iter().filter(|r| r.count > 0) {
        if let Some(hp) = food_hp_per_slot(data, row.def.id, members) {
            if hp >= min_hp {
                slots.push(hp);
            }
        }
    }
    slots.sort_by(|a, b| b.cmp(a));
    let mut total_hp = 0_i32;
    let mut used = 0_usize;
    for hp in slots.into_iter().take(max_slots) {
        total_hp = total_hp.saturating_add(hp);
        used += 1;
    }
    (total_hp, used)
}

fn bank_food_candidates(
    stock: &Stock<'_>,
    data: &SelectedGameData,
    members: bool,
    min_hp: i32,
) -> Vec<(i32, i32, i32)> {
    let Some(bank) = stock.bank.filter(|b| b.known()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &(id, count) in bank.rows() {
        if count <= 0 {
            continue;
        }
        if let Some(hp) = food_hp_per_slot(data, id, members) {
            if hp >= min_hp {
                out.push((hp, id, count));
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    out
}

fn plan_bank_topup(
    request: FoodRequest,
    candidates: Vec<(i32, i32, i32)>,
    max_slots: usize,
    plan: &mut FoodPlan,
) {
    let mut taken: BTreeMap<i32, i32> = BTreeMap::new();
    for (hp, id, avail) in candidates {
        if plan.total_hp >= request.target_hp || plan.slots_used >= max_slots {
            break;
        }
        let remaining_slots = max_slots - plan.slots_used;
        let remaining_hp = request.target_hp - plan.total_hp;
        let needed_slots = ((remaining_hp + hp - 1) / hp).max(1) as usize;
        let take = remaining_slots.min(needed_slots).min(avail as usize);
        if take == 0 {
            continue;
        }
        *taken.entry(id).or_insert(0) += take as i32;
        plan.slots_used += take;
        plan.total_hp = plan.total_hp.saturating_add(hp.saturating_mul(take as i32));
    }
    plan.withdraw = taken.into_iter().collect();
}

/// Plan slot-safe, bank-first food withdrawals up to `request.target_hp`.
pub fn plan_food_supply(
    request: FoodRequest,
    stock: &Stock<'_>,
    data: &SelectedGameData,
    members: bool,
) -> FoodPlan {
    let max_slots = request.max_food_slots();
    if request.target_hp <= 0 || max_slots == 0 {
        return FoodPlan {
            shortfall_hp: request.target_hp.max(0),
            ..FoodPlan::default()
        };
    }

    let (carried_hp, slots_used) =
        carried_food_hp(stock, data, members, request.min_heal_per_slot, max_slots);
    let mut plan = FoodPlan {
        carried_hp,
        total_hp: carried_hp,
        slots_used,
        ..FoodPlan::default()
    };

    if plan.total_hp < request.target_hp && request.include_bank && plan.slots_used < max_slots {
        let candidates = bank_food_candidates(stock, data, members, request.min_heal_per_slot);
        plan_bank_topup(request, candidates, max_slots, &mut plan);
    }

    plan.shortfall_hp = (request.target_hp - plan.total_hp).max(0);
    plan
}
