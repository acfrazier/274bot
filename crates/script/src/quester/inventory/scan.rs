//! Step walk: predicates, per-kind step reads, nested steps, and acquire recipes.
use super::predicate::{scan_embedded_predicates, scan_predicate};
use super::steps;
use super::{Collector, Recipes, Source, MAX_RECIPE_NESTING_DEPTH};
use crate::quester::compile::{nested_step_parts, CompileError};
use crate::quester::path::StepDocument;

pub(super) fn scan_step(
    collector: &mut Collector<'_>,
    step: &StepDocument,
    source: &Source<'_, '_>,
    recipes: &mut Recipes,
    depth: usize,
) -> Result<(), CompileError> {
    scan_step_core(collector, step, source, recipes, depth)?;
    scan_embedded_steps(collector, &step.args, source, recipes, depth)
}

fn scan_step_core(
    collector: &mut Collector<'_>,
    step: &StepDocument,
    source: &Source<'_, '_>,
    recipes: &mut Recipes,
    depth: usize,
) -> Result<(), CompileError> {
    scan_predicate(collector, &step.skip_if, true, source)?;
    scan_predicate(collector, &step.settle, true, source)?;
    if let Some(signal) = &step.failure_signal {
        scan_predicate(collector, signal, true, source)?;
    }
    scan_embedded_predicates(collector, &step.args, source)?;
    scan_direct_kind(collector, step)?;
    scan_composite_kind(collector, step, source, recipes, depth)
}

/// Steps that name their own items: bank, buy, make, equip, gather, partner.
fn scan_direct_kind(
    collector: &mut Collector<'_>,
    step: &StepDocument,
) -> Result<(), CompileError> {
    let args = &step.args;
    match step.kind.as_str() {
        "bank" => steps::scan_bank(collector, args)?,
        "buy" => steps::scan_buy(collector, args)?,
        "make" => steps::scan_make(collector, args)?,
        "equip" | "unequip" => steps::scan_equip(collector, step)?,
        "gather" | "thieve" => steps::scan_gather(collector, args)?,
        "partner" => steps::scan_partner(collector, args)?,
        _ => {}
    }
    Ok(())
}

/// Steps that reach items through a loadout, a goal, or a recipe.
fn scan_composite_kind(
    collector: &mut Collector<'_>,
    step: &StepDocument,
    source: &Source<'_, '_>,
    recipes: &mut Recipes,
    depth: usize,
) -> Result<(), CompileError> {
    let args = &step.args;
    match step.kind.as_str() {
        "loadout" => steps::scan_loadout(collector, args, source)?,
        "interact" => steps::scan_interact(collector, args, source)?,
        "use_on" => steps::scan_use_on(collector, args, source)?,
        "combat" => steps::scan_combat(collector, args, source)?,
        "acquire" => steps::scan_acquire(collector, args, source, recipes, depth)?,
        _ => {}
    }
    Ok(())
}

fn scan_embedded_steps(
    collector: &mut Collector<'_>,
    value: &serde_json::Value,
    source: &Source<'_, '_>,
    recipes: &mut Recipes,
    depth: usize,
) -> Result<(), CompileError> {
    if nested_step_parts(value).is_some() {
        let step: StepDocument = serde_json::from_value(value.clone())
            .map_err(|_| CompileError::code("invalid-args"))?;
        scan_step(collector, &step, source, recipes, depth)?;
        return Ok(());
    }
    match value {
        serde_json::Value::Object(object) => {
            for child in object.values() {
                scan_embedded_steps(collector, child, source, recipes, depth)?;
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                scan_embedded_steps(collector, child, source, recipes, depth)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn scan_recipe(
    collector: &mut Collector<'_>,
    name: &str,
    source: &Source<'_, '_>,
    recipes: &mut Recipes,
    depth: usize,
) -> Result<(), CompileError> {
    if recipes.active.iter().any(|entry| entry == name) {
        return Err(CompileError::code("recipe-cycle").with_detail(name));
    }
    if recipes.visited.contains(name) {
        return Ok(());
    }
    let recipe = source
        .header
        .acquire
        .get(name)
        .ok_or_else(|| CompileError::code("unresolved-recipe").with_detail(name))?;
    if depth >= MAX_RECIPE_NESTING_DEPTH {
        return Err(CompileError::code("recipe-nesting-limit").with_detail(name));
    }
    recipes.active.push(name.to_owned());
    for step in recipe {
        scan_step(collector, step, source, recipes, depth + 1)?;
    }
    recipes.active.pop();
    recipes.visited.insert(name.to_owned());
    Ok(())
}
