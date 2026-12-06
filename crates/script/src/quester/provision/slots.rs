//! Pack-slot arithmetic: how many slots the planned withdrawals, the active
//! recipe, and the survival stage need, and how many pack rows are safe to use.
use super::RecipeNeed;
use crate::acquire::plan::Planner;
use crate::bank::ops;
use crate::quester::compile::{CompiledAcquireRecipe, CompiledProvisioning};
use crate::quester::survival::SurvivalNeed;
use api::snapshot::ItemView;
use api::stock::Stock;

/// What a slot count reads: the plan, its planned needs, the pack, and the
/// recipe state.
#[derive(Clone, Copy)]
pub(super) struct SlotView<'a, 'n> {
    pub plan: &'a CompiledProvisioning,
    pub needs: &'a Planner<'n>,
    pub inventory: &'a [ItemView],
    pub active_need: Option<&'a RecipeNeed>,
    pub recipe: Option<&'a CompiledAcquireRecipe>,
}

/// Which recipe phases a slot count includes.
#[derive(Clone, Copy)]
pub(super) struct SlotMode {
    pub recipe_inputs: bool,
    pub final_outputs: bool,
}

/// Slots the planned items need now: no recipe phase, no active need.
pub(super) fn immediate_slots(
    plan: &CompiledProvisioning,
    needs: &Planner<'_>,
    inventory: &[ItemView],
) -> i32 {
    planned_slots(
        SlotView {
            plan,
            needs,
            inventory,
            active_need: None,
            recipe: None,
        },
        SlotMode {
            recipe_inputs: false,
            final_outputs: false,
        },
    )
}

/// The slots a planned count needs, with a recipe phase when one is active.
pub(super) fn planned_required_slots(
    plan: &CompiledProvisioning,
    needs: &Planner<'_>,
    inventory: &[ItemView],
    active_need: Option<&RecipeNeed>,
    recipe: Option<&CompiledAcquireRecipe>,
) -> i32 {
    match (active_need, recipe) {
        (Some(need), Some(recipe)) => {
            let view = SlotView {
                plan,
                needs,
                inventory,
                active_need: Some(need),
                recipe: Some(recipe),
            };
            planned_slots(
                view,
                SlotMode {
                    recipe_inputs: true,
                    final_outputs: false,
                },
            )
            .max(planned_slots(
                view,
                SlotMode {
                    recipe_inputs: false,
                    final_outputs: true,
                },
            ))
        }
        _ => immediate_slots(plan, needs, inventory),
    }
}

/// The survival stage's room: the required slots plus the stage's own items.
pub(super) fn planned_survival_slots(
    plan: &CompiledProvisioning,
    needs: &Planner<'_>,
    inventory: &[ItemView],
    current: Option<usize>,
    active_need: Option<&RecipeNeed>,
    recipe: Option<&CompiledAcquireRecipe>,
) -> i32 {
    let mut slots = planned_required_slots(plan, needs, inventory, active_need, recipe);
    if !plan.owns_inventory {
        return slots;
    }
    let Some(stage) = current_stage_inventory(plan, current) else {
        return slots;
    };
    for row in stage.items.iter() {
        let held = ops::count_id(inventory, row.item.id);
        let planned = needs
            .withdrawals()
            .find(|withdrawal| withdrawal.id == row.item.id)
            .map_or(held, |withdrawal| held.max(withdrawal.target));
        slots = slots.saturating_add(
            Stock::slots_for(planned.max(row.qty), row.stackable)
                .saturating_sub(Stock::slots_for(planned, row.stackable)),
        );
    }
    slots
}

/// The stage inventory of the current stage, when the Path has survival data.
pub(super) fn current_stage_inventory(
    plan: &CompiledProvisioning,
    current: Option<usize>,
) -> Option<&crate::quester::compile::StageInventory> {
    let stage = current?;
    plan.survival.as_ref()?.stage_inventory(stage)
}

/// Slots the planned items and recipe phases need, for the selected modes.
pub(super) fn planned_slots(view: SlotView<'_, '_>, mode: SlotMode) -> i32 {
    let mut slots = ops::occupied(view.inventory);
    if let Some(recipe) = view.recipe {
        if mode.recipe_inputs {
            slots = release_consumed(view, recipe, slots, true);
        }
        if mode.final_outputs {
            slots = release_consumed(view, recipe, slots, false);
        }
    }
    slots = withdrawal_slots(view, mode, slots);
    if let Some(recipe) = view.recipe {
        if mode.recipe_inputs {
            slots = recipe_input_slots(view, recipe, slots);
        }
        if mode.final_outputs {
            slots = recipe_output_slots(view, recipe, slots);
        }
    }
    if let Some(need) = view.active_need {
        if mode.final_outputs {
            slots = active_need_slots(view, need, slots);
        }
    }
    slots
}

/// Releases the slots of recipe inputs the pack already consumes. With
/// `skip_peak`, inputs whose peak target is planned are left alone.
fn release_consumed(
    view: SlotView<'_, '_>,
    recipe: &CompiledAcquireRecipe,
    mut slots: i32,
    skip_peak: bool,
) -> i32 {
    for id in recipe.consumed_ids.iter().copied() {
        if (skip_peak && recipe_peak_target(recipe, id) > 0)
            || has_other_recipe_state_need(view.plan, view.active_need, id)
        {
            continue;
        }
        let absent = Stock::slots_for(
            ops::count_id(view.inventory, id),
            item_stackable(view.plan, Some(recipe), view.inventory, id),
        );
        slots = slots.saturating_sub(absent).max(0);
    }
    slots
}

/// Slots of every planned withdrawal beyond what the pack already holds.
fn withdrawal_slots(view: SlotView<'_, '_>, mode: SlotMode, mut slots: i32) -> i32 {
    for withdrawal in view.needs.withdrawals() {
        if !mode.recipe_inputs
            && mode.final_outputs
            && view
                .recipe
                .is_some_and(|recipe| recipe.consumed_ids.contains(&withdrawal.id))
            && !has_other_recipe_state_need(view.plan, view.active_need, withdrawal.id)
        {
            continue;
        }
        let mut target = withdrawal.target;
        if mode.recipe_inputs {
            target = target.max(
                view.recipe
                    .map_or(0, |recipe| recipe_peak_target(recipe, withdrawal.id)),
            );
        }
        if mode.final_outputs {
            target = target.max(
                view.active_need
                    .filter(|need| need.need.id == withdrawal.id)
                    .map_or(0, |need| need.need.need),
            );
        }
        let pack = ops::count_id(view.inventory, withdrawal.id);
        let stackable = item_stackable(view.plan, view.recipe, view.inventory, withdrawal.id);
        slots = slots.saturating_add(
            Stock::slots_for(target, stackable).saturating_sub(Stock::slots_for(pack, stackable)),
        );
    }
    slots
}

/// Slots of the recipe's peak inputs that no withdrawal already covers.
fn recipe_input_slots(
    view: SlotView<'_, '_>,
    recipe: &CompiledAcquireRecipe,
    mut slots: i32,
) -> i32 {
    for input in recipe.peak_items.iter() {
        if has_withdrawal(view.needs, input.item.id) {
            continue;
        }
        let pack = ops::count_id(view.inventory, input.item.id);
        slots = slots.saturating_add(
            Stock::slots_for(input.qty, input.stackable)
                .saturating_sub(Stock::slots_for(pack, input.stackable)),
        );
    }
    slots
}

/// Slots of the recipe's final outputs that no withdrawal or need already covers.
fn recipe_output_slots(
    view: SlotView<'_, '_>,
    recipe: &CompiledAcquireRecipe,
    mut slots: i32,
) -> i32 {
    for input in recipe.peak_items.iter() {
        if has_withdrawal(view.needs, input.item.id)
            || (recipe.consumed_ids.contains(&input.item.id)
                && !has_other_recipe_state_need(view.plan, view.active_need, input.item.id))
            || view
                .active_need
                .is_some_and(|need| need.need.id == input.item.id)
        {
            continue;
        }
        let pack = ops::count_id(view.inventory, input.item.id);
        slots = slots.saturating_add(
            Stock::slots_for(input.qty, input.stackable)
                .saturating_sub(Stock::slots_for(pack, input.stackable)),
        );
    }
    slots
}

/// Slots of the active need's target, unless a withdrawal already covers it.
fn active_need_slots(view: SlotView<'_, '_>, need: &RecipeNeed, slots: i32) -> i32 {
    if has_withdrawal(view.needs, need.need.id) {
        return slots;
    }
    let stackable = item_stackable(view.plan, view.recipe, view.inventory, need.need.id);
    let recipe_target = view
        .recipe
        .map_or(0, |recipe| recipe_peak_target(recipe, need.need.id));
    let target = recipe_target.max(need.need.need);
    let pack = ops::count_id(view.inventory, need.need.id);
    slots.saturating_add(
        Stock::slots_for(target, stackable).saturating_sub(Stock::slots_for(pack, stackable)),
    )
}

/// Safe pack slots: rows the Path does not own, and survival does not claim.
pub(super) fn count_safe_slots(
    inventory: &[ItemView],
    spillover_keep: &[i32],
    plan: &CompiledProvisioning,
    survival: Option<&SurvivalNeed>,
) -> i32 {
    inventory
        .iter()
        .filter(|row| {
            row.count > 0
                && !spillover_keep.contains(&row.def.id)
                && !is_claimed_by_survival(row.def.id, plan, survival)
        })
        .count() as i32
}

/// A pack row survival claims: food the stage can eat, or gear and food the
/// planned survival needs.
fn is_claimed_by_survival(
    id: i32,
    plan: &CompiledProvisioning,
    survival: Option<&SurvivalNeed>,
) -> bool {
    let Some(need) = survival else {
        return false;
    };
    let food_kind = plan
        .survival
        .as_ref()
        .is_some_and(|model| model.tables().food(id).is_some());
    let needed = need.gear.iter().any(|item| item.id == id)
        || need.food.as_ref().is_some_and(|(item, _)| item.id == id);
    food_kind || needed
}

pub(super) fn has_withdrawal(needs: &Planner<'_>, id: i32) -> bool {
    needs.withdrawals().any(|withdrawal| withdrawal.id == id)
}

pub(super) fn recipe_peak_target(recipe: &CompiledAcquireRecipe, id: i32) -> i32 {
    recipe
        .peak_items
        .iter()
        .find(|item| item.item.id == id)
        .map_or(0, |item| item.qty)
}

/// Whether an item stacks. The pack row decides first, then the plan's own
/// rows, then the recipe's peak items.
pub(super) fn item_stackable(
    plan: &CompiledProvisioning,
    recipe: Option<&CompiledAcquireRecipe>,
    inventory: &[ItemView],
    id: i32,
) -> bool {
    pack_stackable(inventory, id)
        .or_else(|| plan_item_stackable(plan, id))
        .or_else(|| coin_stackable(plan, id))
        .or_else(|| carry_stackable(plan, id))
        .or_else(|| peak_stackable(recipe, id))
        .unwrap_or(false)
}

fn pack_stackable(inventory: &[ItemView], id: i32) -> Option<bool> {
    inventory
        .iter()
        .find(|row| row.count > 0 && row.def.id == id)
        .map(|row| row.def.stackable)
}

fn plan_item_stackable(plan: &CompiledProvisioning, id: i32) -> Option<bool> {
    plan.items
        .iter()
        .find(|item| item.id == id)
        .map(|item| item.stackable)
}

fn coin_stackable(plan: &CompiledProvisioning, id: i32) -> Option<bool> {
    plan.coin
        .as_ref()
        .filter(|item| item.item.id == id)
        .map(|item| item.stackable)
}

fn carry_stackable(plan: &CompiledProvisioning, id: i32) -> Option<bool> {
    plan.loadout_carry
        .values()
        .flat_map(|rows| rows.iter())
        .find(|item| item.item.id == id)
        .map(|item| item.stackable)
}

fn peak_stackable(recipe: Option<&CompiledAcquireRecipe>, id: i32) -> Option<bool> {
    recipe?
        .peak_items
        .iter()
        .find(|item| item.item.id == id)
        .map(|item| item.stackable)
}

fn has_other_recipe_state_need(
    plan: &CompiledProvisioning,
    active_need: Option<&RecipeNeed>,
    id: i32,
) -> bool {
    active_need.is_some_and(|need| need.need.id == id)
        || plan.items.iter().any(|item| item.id == id)
        || plan.coin.as_ref().is_some_and(|coin| coin.item.id == id)
        || plan.tools.iter().any(|tool| tool.id == id)
        || plan
            .loadout_carry
            .values()
            .flat_map(|rows| rows.iter())
            .any(|row| row.item.id == id)
}
