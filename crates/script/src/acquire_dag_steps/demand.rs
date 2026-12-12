//! Live-inventory demand propagation across a planned recipe DAG.

use std::sync::Arc;

use api::game_data::SelectedGameData;
use api::gather_methods::{known_rows, GatherCatalog};
use api::recipes::{Harvest, Recipe, RecipeCatalog};
use api::stock::Stock;

use crate::acquire::dag::{DagNodeOp, DagPlan, DagStep, HarvestOp, Process};
use crate::acquire::PlannedDag;
use crate::native::ActionError;

pub(crate) fn selected_data<'a>(
    planned: &'a PlannedDag,
    pinned: Option<&'a SelectedGameData>,
) -> Result<&'a SelectedGameData, ActionError> {
    if let Some(pinned) = pinned {
        return Ok(pinned);
    }
    if let Some(owned) = planned.data.as_deref() {
        return Ok(owned);
    }
    Err(ActionError::Unavailable(Arc::from(
        "selected game data unavailable for DAG execution",
    )))
}

pub(crate) fn lookup_recipe<'a>(catalog: &'a RecipeCatalog, id: &str) -> Option<&'a Recipe> {
    let idx = catalog
        .recipes()
        .binary_search_by(|row| (*row.id).cmp(id))
        .ok()?;
    catalog.recipes().get(idx)
}

pub(crate) fn lookup_harvest<'a>(catalog: &'a RecipeCatalog, id: &str) -> Option<&'a Harvest> {
    let idx = catalog
        .harvests()
        .binary_search_by(|row| (*row.id).cmp(id))
        .ok()?;
    catalog.harvests().get(idx)
}

/// Maximum units of `root_item` one trip produces before banking.
pub(crate) fn root_batch_cap(plan: &DagPlan, root_item: i32, fallback: i32) -> i32 {
    plan.steps
        .iter()
        .rev()
        .find(|step| {
            step.item_id == root_item && !matches!(step.op, DagNodeOp::InPack | DagNodeOp::InBank)
        })
        .map_or(fallback.max(1), |step| step.batch_qty.max(1))
}

/// Whether `stock` already holds (or wears, for tools) `desired` of `step.item_id`.
pub(crate) fn satisfied(stock: &Stock<'_>, step: &DagStep, desired: i32) -> bool {
    if desired <= 0 {
        return true;
    }
    let held = stock.held(step.item_id).unwrap_or(0);
    if held >= desired {
        return true;
    }
    desired == 1
        && matches!(step.op, DagNodeOp::ShopBuy { .. } | DagNodeOp::GroundTake)
        && stock.worn(step.item_id).unwrap_or(0) >= 1
}

/// Whether `stock` currently holds every input and tool required for one run of `recipe`.
pub(crate) fn can_run_recipe(stock: &Stock<'_>, recipe: &Recipe) -> bool {
    let tools_ok = recipe
        .tools
        .iter()
        .all(|&tool| stock.held(tool).unwrap_or(0) >= 1 || stock.worn(tool).unwrap_or(0) >= 1);
    let inputs_ok = recipe.inputs.iter().all(|inp| {
        stock.held(inp.item).unwrap_or(0) >= i32::try_from(inp.count).unwrap_or(i32::MAX)
    });
    tools_ok && inputs_ok
}

/// Computes the exact held count of `steps[step_idx].item_id` that downstream
/// steps on this trip still require from `stock`.
pub(crate) fn desired_held_for_step(
    planned: &PlannedDag,
    stock: &Stock<'_>,
    step_idx: usize,
    root_item: i32,
    trip_root_goal: i32,
) -> i32 {
    let steps = &planned.plan.steps;
    let mut demand: Vec<(i32, i32)> = Vec::with_capacity(16);
    add_demand(&mut demand, root_item, trip_root_goal);

    for k in ((step_idx + 1)..steps.len()).rev() {
        let step_k = &steps[k];
        if matches!(step_k.op, DagNodeOp::InPack | DagNodeOp::InBank) {
            continue;
        }
        propagate_step_demand(planned, stock, step_k, &mut demand);
    }
    let item_id = steps[step_idx].item_id;
    let downstream = get_demand(&demand, item_id);
    if step_idx + 1 == steps.len() && item_id == root_item {
        trip_root_goal.max(downstream)
    } else {
        downstream
    }
}

fn propagate_step_demand(
    planned: &PlannedDag,
    stock: &Stock<'_>,
    step_k: &DagStep,
    demand: &mut Vec<(i32, i32)>,
) {
    let want = get_demand(demand, step_k.item_id);
    let have = stock.held(step_k.item_id).unwrap_or(0);
    let short = want.saturating_sub(have);
    if short <= 0 {
        return;
    }
    let absorbed = short.min(step_k.batch_qty.max(short));
    reduce_demand(demand, step_k.item_id, absorbed);

    match &step_k.op {
        DagNodeOp::Smelt(proc)
        | DagNodeOp::Smith(proc)
        | DagNodeOp::SpinWheel(proc)
        | DagNodeOp::CraftUseOn(proc)
        | DagNodeOp::Cook(proc) => {
            if let Some(recipe) = lookup_recipe(&planned.recipes, &proc.recipe) {
                propagate_recipe_inputs(stock, recipe, proc, step_k.item_id, short, demand);
            }
        }
        DagNodeOp::GatherNode {
            harvest: HarvestOp::Catalog { method },
        } => {
            if let Some(gather) = planned.gather.as_deref() {
                propagate_catalog_gather(stock, gather, method, short, demand);
            }
        }
        DagNodeOp::GatherNode {
            harvest: HarvestOp::World { harvest, .. },
        } => {
            if let Some(row) = lookup_harvest(&planned.recipes, harvest) {
                if let Some(held_id) = row.held {
                    let count = if row.consumes_held { short } else { 1 };
                    add_demand(demand, held_id, count);
                }
            }
        }
        DagNodeOp::InPack
        | DagNodeOp::InBank
        | DagNodeOp::ShopBuy { .. }
        | DagNodeOp::GroundTake => {}
    }
}

fn propagate_recipe_inputs(
    stock: &Stock<'_>,
    recipe: &Recipe,
    proc: &Process,
    product_id: i32,
    short: i32,
    demand: &mut Vec<(i32, i32)>,
) {
    let yield_per = recipe
        .outputs
        .iter()
        .find(|o| o.item == product_id)
        .map_or(1, |o| i32::try_from(o.count).unwrap_or(1))
        .max(1);
    let processes = (short + yield_per - 1) / yield_per;
    let attempts = scale_attempts(processes, proc);
    for &tool in recipe.tools.iter() {
        if stock.worn(tool).unwrap_or(0) <= 0 {
            ensure_min_demand(demand, tool, 1);
        }
    }
    for inp in recipe.inputs.iter() {
        let per = i32::try_from(inp.count).unwrap_or(i32::MAX);
        add_demand(demand, inp.item, attempts.saturating_mul(per));
    }
}

fn propagate_catalog_gather(
    stock: &Stock<'_>,
    gather: &GatherCatalog,
    method_id: &str,
    short: i32,
    demand: &mut Vec<(i32, i32)>,
) {
    let Ok(method) = gather.method(method_id) else {
        return;
    };
    let tools = known_rows(&method.tools);
    let has_tool = tools.is_empty()
        || tools
            .iter()
            .any(|t| stock.held(t.item).unwrap_or(0) >= 1 || stock.worn(t.item).unwrap_or(0) >= 1);
    if !has_tool {
        if let Some(last_tool) = tools.last() {
            ensure_min_demand(demand, last_tool.item, 1);
        }
    }
    for consumed in known_rows(&method.consumes) {
        add_demand(
            demand,
            consumed.item,
            short.saturating_mul(i32::try_from(consumed.count).unwrap_or(1)),
        );
    }
}

fn scale_attempts(processes: i32, proc: &Process) -> i32 {
    if proc.processes == 0 || proc.attempts <= proc.processes {
        return processes;
    }
    let num = i64::from(processes).saturating_mul(i64::from(proc.attempts));
    let den = i64::from(proc.processes);
    i32::try_from((num + den - 1) / den).unwrap_or(processes)
}

fn get_demand(demand: &[(i32, i32)], id: i32) -> i32 {
    demand
        .iter()
        .find(|(item, _)| *item == id)
        .map_or(0, |(_, qty)| *qty)
}

fn add_demand(demand: &mut Vec<(i32, i32)>, id: i32, delta: i32) {
    if delta <= 0 {
        return;
    }
    if let Some((_, qty)) = demand.iter_mut().find(|(item, _)| *item == id) {
        *qty = qty.saturating_add(delta);
    } else {
        demand.push((id, delta));
    }
}

fn ensure_min_demand(demand: &mut Vec<(i32, i32)>, id: i32, minimum: i32) {
    if let Some((_, qty)) = demand.iter_mut().find(|(item, _)| *item == id) {
        *qty = (*qty).max(minimum);
    } else {
        demand.push((id, minimum));
    }
}

fn reduce_demand(demand: &mut [(i32, i32)], id: i32, delta: i32) {
    if let Some((_, qty)) = demand.iter_mut().find(|(item, _)| *item == id) {
        *qty = qty.saturating_sub(delta);
    }
}
