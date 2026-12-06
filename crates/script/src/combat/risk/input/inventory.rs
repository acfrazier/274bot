use super::*;

const INVENTORY_SLOTS: usize = 28;

#[derive(Clone, Copy)]
struct FoodCandidate {
    id: i32,
    count: u8,
    heal: i32,
}

impl FoodCandidate {
    const EMPTY: Self = Self {
        id: 0,
        count: 0,
        heal: i32::MIN,
    };
}

pub(super) fn capture_inventory(
    frame: &Frame<'_>,
    tables: &CombatTables,
    input: &mut RiskInput,
    protected_food: &[super::super::super::FoodReserve],
) {
    let occupied = occupied_slots(frame, input);
    let occupied_count = occupied.iter().filter(|used| **used).count();
    input.free_slots = u8::try_from(INVENTORY_SLOTS - occupied_count).unwrap_or(0);
    capture_food(frame, tables, input, protected_food);
}

/// Marks each pack slot that holds an item. A slot that is out of range or
/// held twice is unproved: it sets the missing-facts and overflow flags.
fn occupied_slots(frame: &Frame<'_>, input: &mut RiskInput) -> [bool; INVENTORY_SLOTS] {
    let mut occupied = [false; INVENTORY_SLOTS];
    for item in frame.inventory {
        if item.count < 0 {
            input.set_missing_facts(true);
            continue;
        }
        if item.count == 0 {
            continue;
        }
        let Ok(slot) = usize::try_from(item.slot) else {
            input.set_missing_facts(true);
            input.set_overflow(true);
            continue;
        };
        let Some(used) = occupied.get_mut(slot) else {
            input.set_missing_facts(true);
            input.set_overflow(true);
            continue;
        };
        if *used {
            input.set_missing_facts(true);
            input.set_overflow(true);
        }
        *used = true;
    }
    occupied
}

/// Selects the healing food the pack holds, best first, keeping the top six.
fn capture_food(
    frame: &Frame<'_>,
    tables: &CombatTables,
    input: &mut RiskInput,
    protected_food: &[super::super::super::FoodReserve],
) {
    let mut foods = [FoodCandidate::EMPTY; 6];
    let mut len = 0usize;
    let mut more_food = false;
    for index in 0..frame.inventory.len() {
        if let Some(candidate) = food_candidate(frame, tables, input, protected_food, index) {
            retain_food(&mut foods, &mut len, &mut more_food, candidate);
        }
    }
    input.food_len = u8::try_from(len).unwrap_or(6);
    input.set_more_food(more_food);
    for (index, food) in foods[..len].iter().enumerate() {
        input.food_ids[index] = food.id;
        input.food_counts[index] = food.count;
    }
}

/// The food candidate one pack slot offers. `None` when the slot is empty,
/// repeats an earlier stack, is fully reserved, or has no usable food facts.
fn food_candidate(
    frame: &Frame<'_>,
    tables: &CombatTables,
    input: &mut RiskInput,
    protected_food: &[super::super::super::FoodReserve],
    index: usize,
) -> Option<FoodCandidate> {
    let item = &frame.inventory[index];
    if item.count <= 0
        || frame.inventory[..index]
            .iter()
            .any(|previous| previous.def.id == item.def.id && previous.count > 0)
    {
        return None;
    }
    let total = unreserved_total(frame, protected_food, item.def.id);
    if total == Some(0) {
        return None;
    }
    let Some(food) = tables.food(item.def.id) else {
        if item
            .actions
            .iter()
            .flatten()
            .any(|action| action.eq_ignore_ascii_case("eat"))
        {
            input.set_missing_facts(true);
        }
        return None;
    };
    if food.heal < 0 {
        input.set_missing_facts(true);
        return None;
    }
    let count = match total {
        Some(total) if total <= u32::from(u8::MAX) => u8::try_from(total).unwrap_or(u8::MAX),
        Some(_) | None => {
            input.set_overflow(true);
            u8::MAX
        }
    };
    Some(FoodCandidate {
        id: item.def.id,
        count,
        heal: food.heal,
    })
}

/// The pack count of one item id, less the declared reserve. `None` when the
/// stacks do not sum into `u32`.
fn unreserved_total(
    frame: &Frame<'_>,
    protected_food: &[super::super::super::FoodReserve],
    id: i32,
) -> Option<u32> {
    let total = frame
        .inventory
        .iter()
        .filter(|row| row.def.id == id)
        .try_fold(0u32, |sum, row| {
            let count = u32::try_from(row.count.max(0)).ok()?;
            sum.checked_add(count)
        });
    let reserved = u32::try_from(super::super::super::FoodReserve::reserved(
        protected_food,
        id,
    ))
    .unwrap_or(u32::MAX);
    total.map(|total| total.saturating_sub(reserved))
}

#[inline]
fn food_before(left: FoodCandidate, right: FoodCandidate) -> bool {
    left.heal > right.heal || (left.heal == right.heal && left.id < right.id)
}

fn retain_food(
    foods: &mut [FoodCandidate; 6],
    len: &mut usize,
    more_food: &mut bool,
    candidate: FoodCandidate,
) {
    let insertion = foods[..*len]
        .iter()
        .position(|held| food_before(candidate, *held))
        .unwrap_or(*len);
    if *len < foods.len() {
        for slot in (insertion..*len).rev() {
            foods[slot + 1] = foods[slot];
        }
        foods[insertion] = candidate;
        *len += 1;
    } else {
        *more_food = true;
        if insertion < foods.len() {
            for slot in (insertion..foods.len() - 1).rev() {
                foods[slot + 1] = foods[slot];
            }
            foods[insertion] = candidate;
        }
    }
}
