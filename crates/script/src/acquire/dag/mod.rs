//! Bounded recipe-DAG item acquisition.
//!
//! Given an item the pack, worn set and bank cannot cover, the planner finds
//! the cheapest way to make it from shop stock, ground spawns, gather
//! methods, world harvests and recipes, at most [`MAX_DAG_DEPTH`] levels deep
//! and [`MAX_DAG_NODES`] steps wide. It plans nothing it cannot do now: a
//! missing stat level, quest or membership refuses the branch, and a request
//! no branch can serve fails with the most actionable typed reason. The bank
//! must have been seen this session first, because a plan made against a
//! guessed bank would walk away to gather what the bank already holds.
//!
//! The planner is pure over its inputs and allocates only its own plan. It
//! never drives a machine: executing a plan is the caller's work.

mod capacity;
mod craft;
mod ledger;
mod model;
mod search;
mod selected;
mod sources;

pub use model::{
    DagNeed, DagNodeOp, DagPlan, DagStep, DagVerdict, DagWorld, GatherOption, HarvestOp, ItemFact,
    Process, QuestProgress, ShopQuote, SkillGate, SkillLevels, Supply, ToolOption,
};
pub use selected::{CatalogSupply, StatLevels};

use self::ledger::{label, seed_counts};
use self::search::{Path, RawStep, Search, State};
use crate::acquire::{BlockReason, SourceSet};
use crate::native_bank::Withdrawal;
use api::bank_memory::Origin;

/// Deepest chain of ingredients below the request.
pub const MAX_DAG_DEPTH: u8 = 4;
/// Most world-work steps in one plan.
pub const MAX_DAG_NODES: usize = 32;

/// Plan the acquisition of `need`, or say why it cannot be planned.
pub fn plan_dag(need: &DagNeed, world: &DagWorld<'_>) -> Result<DagVerdict, BlockReason> {
    let present = present_count(need, world);
    if present >= need.target {
        return Ok(DagVerdict::Satisfied);
    }
    if need.sources.contains(SourceSet::BANK) && world.counts.banked_origin() != Origin::Session {
        return Ok(DagVerdict::NeedsBankScan);
    }
    let working = capacity::PACK_SLOTS.saturating_sub(u32::from(need.protected_slots));
    let fit = capacity::fit(
        need.target - present,
        working,
        &|id| is_stackable(world, id),
        &|units| search_units(need, world, present, units),
    )?;
    Ok(DagVerdict::Plan(assemble(world, fit)))
}

fn is_stackable(world: &DagWorld<'_>, id: i32) -> bool {
    match world.supply.item(id) {
        Some(item) => item.stackable,
        None => false,
    }
}

fn present_count(need: &DagNeed, world: &DagWorld<'_>) -> i32 {
    let (pack, _) = seed_counts(world.counts, need.sources, false, need.item);
    pack
}

/// Search for `units` more of the item, with the pack's own copies already counted.
fn search_units(
    need: &DagNeed,
    world: &DagWorld<'_>,
    present: i32,
    units: i32,
) -> Result<State, BlockReason> {
    let search = Search {
        world,
        sources: need.sources,
        bank_ok: need.sources.contains(SourceSet::BANK),
    };
    let mut state = State::default();
    state
        .ledger
        .exclude_pack(need.item, present, &|id| search.seed(id));
    search
        .acquire(&mut state, need.item, units, Path::root())
        .map_err(|fail| fail.0)?;
    Ok(state)
}

fn assemble(world: &DagWorld<'_>, fit: capacity::Fit) -> DagPlan {
    let steps = fit
        .trip
        .steps
        .iter()
        .map(|step| plan_step(step, &fit.full.steps))
        .collect();
    let withdrawals = fit
        .trip
        .ledger
        .withdrawals()
        .map(|(id, taken)| Withdrawal {
            id,
            name: label(world.supply, id),
            target: world
                .counts
                .held(id)
                .unwrap_or(0)
                .max(0)
                .saturating_add(taken),
        })
        .collect();
    DagPlan {
        steps,
        initial_withdrawals: withdrawals,
        coin_reserve: fit.full.coin_reserve,
        peak_working_slots: u8::try_from(fit.peak).unwrap_or(u8::MAX),
        trips: fit.trips,
        est_ticks: fit.full.cost.ticks,
    }
}

/// A trip step with the whole-request count of the same action.
fn plan_step(trip: &RawStep, full: &[RawStep]) -> DagStep {
    let target = full
        .iter()
        .find(|step| step.item == trip.item && same_action(&step.op, &trip.op))
        .map_or(trip.qty, |step| step.qty.max(trip.qty));
    DagStep {
        item_id: trip.item,
        target_qty: target,
        batch_qty: trip.qty,
        bank_between_batches: trip.qty < target,
        op: trip.op.clone(),
    }
}

/// Whether two ops are the same action, ignoring how many times it runs.
fn same_action(left: &DagNodeOp, right: &DagNodeOp) -> bool {
    match (left, right) {
        (DagNodeOp::Smelt(a), DagNodeOp::Smelt(b))
        | (DagNodeOp::Smith(a), DagNodeOp::Smith(b))
        | (DagNodeOp::CraftUseOn(a), DagNodeOp::CraftUseOn(b))
        | (DagNodeOp::Cook(a), DagNodeOp::Cook(b))
        | (DagNodeOp::SpinWheel(a), DagNodeOp::SpinWheel(b)) => a.recipe == b.recipe,
        (DagNodeOp::ShopBuy { .. }, DagNodeOp::ShopBuy { .. }) => true,
        _ => std::mem::discriminant(left) == std::mem::discriminant(right) && left == right,
    }
}

#[cfg(test)]
mod tests;
