//! Derive compact condition facts from one complete snapshot.

use api::condition::{
    BotCondition, ConditionError, CureDoses, FoodSummary, PoisonState, SessionMark,
};
use api::snapshot::GameSnapshot;

use crate::combat::tables::{CombatTables, FoodFact};

/// Derive the local player's condition from a complete snapshot and selected tables.
///
/// The caller supplies any poison observed by its session reducer.
/// This function reads inventory rows without copying them.
pub fn derive(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
) -> Result<BotCondition, ConditionError> {
    let mut condition = base_condition(snapshot)?;
    let selected = tables.selected();
    let fruit_id = selected
        .item_by_alias("macro_triffidfruit")
        .map(|item| item.id);
    let mut first_food_kind = None;
    for item in snapshot.inventory() {
        if item.count <= 0 {
            continue;
        }
        let count = item.count as u32;
        if let Some(food) = tables.food(item.def.id).filter(|food| ordinary(food)) {
            add_ordinary_food(
                &mut condition.food,
                food,
                count,
                &mut first_food_kind,
                item.def.id,
            );
        }

        if fruit_id == Some(item.def.id) {
            condition.cures.strange_fruit = condition
                .cures
                .strange_fruit
                .saturating_add(u8::try_from(count).unwrap_or(u8::MAX));
        }

        add_consumption_cures(&mut condition.cures, tables, item.def.id, count);
    }

    Ok(condition)
}

/// Check the snapshot's local player, inventory and HP stat rows, and build
/// the condition with no food or cure counts yet.
fn base_condition(snapshot: &GameSnapshot) -> Result<BotCondition, ConditionError> {
    if snapshot.local_player().is_none() {
        return Err(ConditionError::NoLocalPlayer);
    }
    if snapshot.inventory_packet_generation().is_none() {
        return Err(ConditionError::InventoryUnavailable);
    }

    let mut hitpoints = snapshot.stats().iter().filter(|row| row.index == 3);
    let row = hitpoints.next().ok_or(ConditionError::StatsUnavailable)?;
    if hitpoints.next().is_some() || !row.used {
        return Err(ConditionError::StatsUnavailable);
    }
    let hp = u8::try_from(row.effective).map_err(|_| ConditionError::StatsUnavailable)?;
    let hp_max = u8::try_from(row.base).map_err(|_| ConditionError::StatsUnavailable)?;

    Ok(BotCondition {
        tick: snapshot.tick(),
        session: if hp == 0 {
            SessionMark::Dead
        } else {
            SessionMark::Live
        },
        hp,
        hp_max,
        hp_known: true,
        poison: PoisonState::Clear,
        food: FoodSummary::default(),
        cures: CureDoses::default(),
        quiet_since: None,
        poison_armed_at: None,
    })
}

/// Fold one held stack of an ordinary food kind into the food summary.
fn add_ordinary_food(
    food_summary: &mut FoodSummary,
    food: &FoodFact,
    count: u32,
    first_food_kind: &mut Option<i32>,
    item_id: i32,
) {
    let count_u8 = u8::try_from(count).unwrap_or(u8::MAX);
    food_summary.ordinary_count = food_summary.ordinary_count.saturating_add(count_u8);
    let heal = u64::try_from(food.heal).unwrap_or(0);
    let total = u64::from(count).saturating_mul(heal);
    food_summary.ordinary_heal_total = food_summary
        .ordinary_heal_total
        .saturating_add(u16::try_from(total).unwrap_or(u16::MAX));
    let heal = u8::try_from(food.heal).unwrap_or(u8::MAX);
    food_summary.best_heal = food_summary.best_heal.max(heal);
    food_summary.smallest_heal = if food_summary.smallest_heal == 0 {
        heal
    } else {
        food_summary.smallest_heal.min(heal)
    };
    if first_food_kind.is_some_and(|id| id != item_id) {
        food_summary.more_kinds = true;
    } else {
        *first_food_kind = Some(item_id);
    }
    if combo_food(food) {
        food_summary.combo_count = food_summary.combo_count.saturating_add(count_u8);
    }
}

/// Add the antipoison doses that each consumption fact of `item_id` holds.
fn add_consumption_cures(cures: &mut CureDoses, tables: &CombatTables, item_id: i32, count: u32) {
    for fact in tables
        .selected()
        .consumption_facts()
        .iter()
        .filter(|fact| fact.item.id == item_id)
    {
        let Some(doses) = fact.dose_count.filter(|doses| *doses > 0) else {
            continue;
        };
        let total_doses = count.saturating_mul(u32::from(doses));
        let held = u8::try_from(total_doses).unwrap_or(u8::MAX);
        match fact.dose_family.as_deref() {
            Some("potion_antipoison") => {
                cures.antipoison = cures.antipoison.saturating_add(held);
            }
            Some("potion_2antipoison") => {
                cures.super_antipoison = cures.super_antipoison.saturating_add(held);
            }
            _ => {}
        }
    }
}

fn ordinary(food: &FoodFact) -> bool {
    food.eat_delay_arg == Some(2)
        && food.message_delay.is_none_or(|delay| delay <= 0)
        && food.heal > 0
}

fn combo_food(food: &FoodFact) -> bool {
    food.eat_delay_arg
        .zip(food.skill_delay_arg)
        .is_some_and(|(eat_delay, skill_delay)| skill_delay < eat_delay)
}
