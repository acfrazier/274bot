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
    DagNeed, DagNodeOp, DagPlan, DagStep, DagVerdict, DagWorld, GatherOption, GroundSpawns,
    HarvestOp, ItemFact, Process, QuestProgress, ShopQuote, SkillGate, SkillLevels, Supply,
    ToolOption,
};
pub use selected::{CatalogSupply, SnapshotQuests, StatLevels};

use self::ledger::{label, seed_counts, worn_count, COINS};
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
    let carried = carried_count(need, world);
    let present = carried.saturating_add(worn_count(world.counts, need.sources, need.item));
    if present >= need.target {
        return Ok(DagVerdict::Satisfied);
    }
    if need.sources.contains(SourceSet::BANK) && world.counts.banked_origin() != Origin::Session {
        return Ok(DagVerdict::NeedsBankScan);
    }
    let working = capacity::PACK_SLOTS.saturating_sub(u32::from(need.protected_slots));
    let mut start = State::default();
    let search = search_for(need, world);
    start
        .ledger
        .exclude_pack(need.item, carried, &|id| search.seed(id));
    let stays: Vec<(i32, i32)> = if carried > 0 {
        vec![(need.item, carried)]
    } else {
        Vec::new()
    };
    let fit = capacity::fit(
        need.target - present,
        working,
        &|id| is_stackable(world, id),
        capacity::Opening {
            request: &stays,
            start,
            bank_ok: need.sources.contains(SourceSet::BANK),
        },
        &|base, units| search_units(&search, base, need.item, units),
    )?;
    Ok(DagVerdict::Plan(assemble(world, fit)))
}

fn search_for<'a>(need: &DagNeed, world: &'a DagWorld<'a>) -> Search<'a> {
    Search {
        world,
        sources: need.sources,
        bank_ok: need.sources.contains(SourceSet::BANK),
    }
}

/// Coins are one stack however many there are, known to the planner even when
/// the item table does not name them.
fn is_stackable(world: &DagWorld<'_>, id: i32) -> bool {
    id == COINS
        || match world.supply.item(id) {
            Some(item) => item.stackable,
            None => false,
        }
}

/// Units of the item the pack carries, counted when the request allows the pack.
fn carried_count(need: &DagNeed, world: &DagWorld<'_>) -> i32 {
    seed_counts(world.counts, need.sources, false, need.item).0
}

/// Search for `units` more of the item from `base`, with the pack's own copies
/// already counted.
fn search_units(
    search: &Search<'_>,
    base: &State,
    item: i32,
    units: i32,
) -> Result<State, BlockReason> {
    let mut state = base.clone();
    search
        .acquire(&mut state, item, units, Path::root())
        .map_err(|fail| fail.0)?;
    state.coins_carried = state.coin_reserve > 0 || search.coins(&mut state).0 > 0;
    Ok(state)
}

fn assemble(world: &DagWorld<'_>, fit: capacity::Fit) -> DagPlan {
    let withdrawals = fit.trips[0]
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
        steps: merge_trips(&fit.trips).into(),
        initial_withdrawals: withdrawals,
        coin_reserve: fit.trips.iter().map(|trip| trip.coin_reserve).sum(),
        peak_working_slots: u8::try_from(fit.peak).unwrap_or(u8::MAX),
        trips: u32::try_from(fit.trips.len()).unwrap_or(u32::MAX),
        est_ticks: fit
            .trips
            .iter()
            .fold(0u32, |total, trip| total.saturating_add(trip.cost.ticks)),
    }
}

/// One step per action across every trip: the units it adds in all of them,
/// the most it adds in one, and the shape of that fullest trip. A step only a
/// later trip needs (the mining of a bar the bank could not cover) is still in
/// the plan, placed after the steps that feed it and before the ones it feeds.
/// The same action twice in one trip (a container filled, used, then filled
/// again) stays two steps, and lines up with the same two in the other trips.
fn merge_trips(trips: &[State]) -> Vec<DagStep> {
    let mut merged: Vec<DagStep> = Vec::new();
    for trip in trips {
        let actions = trip_actions(&trip.steps);
        for (at, step) in actions.iter().enumerate() {
            match placed_at(&merged, &actions, at) {
                Some(index) => absorb_trip(&mut merged[index], step),
                None => {
                    let place = insertion(&merged, &actions, at);
                    merged.insert(place, plan_step(step));
                }
            }
        }
    }
    for step in &mut merged {
        step.bank_between_batches = step.batch_qty < step.target_qty;
    }
    merged
}

/// Add one trip's run of an action to the merged step.
fn absorb_trip(have: &mut DagStep, step: &RawStep) {
    have.target_qty = have.target_qty.saturating_add(step.qty);
    let spent = gp_of(&have.op).saturating_add(gp_of(&step.op));
    if step.qty > have.batch_qty {
        have.batch_qty = step.qty;
        have.op = step.op.clone();
    }
    if let DagNodeOp::ShopBuy { est_cost_gp } = &mut have.op {
        *est_cost_gp = spent;
    }
}

/// A trip's steps with a repeated action added to its earlier run, unless a
/// step in between makes something the later run uses up: then the later run
/// must stay after that step.
fn trip_actions(steps: &[RawStep]) -> Vec<RawStep> {
    let mut actions: Vec<RawStep> = Vec::with_capacity(steps.len());
    for step in steps {
        match fold_target(&actions, step) {
            Some(at) => fold_into(&mut actions[at], step),
            None => actions.push(step.clone()),
        }
    }
    actions
}

/// The earlier run `step` may be added to: the last run of the same action,
/// when no step after it feeds `step`.
fn fold_target(actions: &[RawStep], step: &RawStep) -> Option<usize> {
    let at = actions.iter().rposition(|have| same_key(have, step))?;
    let fed = actions[at + 1..].iter().any(|between| feeds(between, step));
    (!fed).then_some(at)
}

/// Whether `producer` makes an item `consumer` uses up.
fn feeds(producer: &RawStep, consumer: &RawStep) -> bool {
    for (made, _) in &producer.produces {
        if consumer.consumes.iter().any(|(used, _)| used == made) {
            return true;
        }
    }
    false
}

/// Add a later run of the same action to an earlier one, counting every run.
fn fold_into(have: &mut RawStep, step: &RawStep) {
    have.qty = have.qty.saturating_add(step.qty);
    match (&mut have.op, &step.op) {
        (DagNodeOp::Smelt(a), DagNodeOp::Smelt(b))
        | (DagNodeOp::Smith(a), DagNodeOp::Smith(b))
        | (DagNodeOp::CraftUseOn(a), DagNodeOp::CraftUseOn(b))
        | (DagNodeOp::Cook(a), DagNodeOp::Cook(b))
        | (DagNodeOp::SpinWheel(a), DagNodeOp::SpinWheel(b)) => {
            a.processes = a.processes.saturating_add(b.processes);
            a.attempts = a.attempts.saturating_add(b.attempts);
        }
        (DagNodeOp::ShopBuy { est_cost_gp: a }, DagNodeOp::ShopBuy { est_cost_gp: b }) => {
            *a = a.saturating_add(*b);
        }
        _ => {}
    }
}

/// Where a new action goes: before the first later step of its trip that is
/// already placed, and after every earlier one.
fn insertion(merged: &[DagStep], actions: &[RawStep], at: usize) -> usize {
    let after = (0..at).filter_map(|i| placed_at(merged, actions, i)).max();
    let before = (at + 1..actions.len())
        .filter_map(|i| placed_at(merged, actions, i))
        .min();
    match (after, before) {
        (Some(after), Some(before)) if before > after => before,
        (Some(after), _) => after + 1,
        (None, Some(before)) => before,
        (None, None) => merged.len(),
    }
}

fn same_key(left: &RawStep, right: &RawStep) -> bool {
    left.item == right.item && same_action(&left.op, &right.op)
}

/// Where the trip's `at`-th action stands in the merged steps: the same
/// numbered run of that action in the merged list as in the trip.
fn placed_at(merged: &[DagStep], actions: &[RawStep], at: usize) -> Option<usize> {
    let step = &actions[at];
    let run = actions[..at]
        .iter()
        .filter(|other| same_key(other, step))
        .count();
    merged
        .iter()
        .enumerate()
        .filter(|(_, have)| have.item_id == step.item && same_action(&have.op, &step.op))
        .map(|(index, _)| index)
        .nth(run)
}

/// What a shop step costs, 0 for any other.
fn gp_of(op: &DagNodeOp) -> i64 {
    match op {
        DagNodeOp::ShopBuy { est_cost_gp } => *est_cost_gp,
        _ => 0,
    }
}

fn plan_step(step: &RawStep) -> DagStep {
    DagStep {
        item_id: step.item,
        target_qty: step.qty,
        batch_qty: step.qty,
        bank_between_batches: false,
        op: step.op.clone(),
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
