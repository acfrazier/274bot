//! Acquisition-recipe compilation: recipe steps, inventory peaks, nesting,
//! cycle detection, and the stage trace-unit count.

use super::items::push_unique_id;
use super::steps::compile_steps;
use super::types::{CompileContext, CompileError, CompiledRecipeItem};
use crate::native_bank::BankItem;
use crate::quester::families::CompiledAcquireStep;
use crate::quester::path::{PathDocument, PredicateDocument, StepDocument};
use api::game_data::SelectedGameData;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) type RecipeInventoryPeak = (Arc<[CompiledRecipeItem]>, Arc<[i32]>);

pub(super) fn recipe_inventory_peak(
    selected: &SelectedGameData,
    steps: &[StepDocument],
    output_ids: &[i32],
) -> Result<RecipeInventoryPeak, CompileError> {
    let mut current = Vec::<CompiledRecipeItem>::new();
    let mut peak = Vec::<CompiledRecipeItem>::new();
    let mut consumed = Vec::new();
    let mut peak_slots = 0usize;
    for step in steps {
        if let Some(source) = use_on_item(selected, step) {
            apply_recipe_use(&mut current, &mut consumed, source);
            record_recipe_peak(&current, &mut peak, &mut peak_slots);
        }
        let mut absent = Vec::new();
        collect_proven_absent_ids(selected, &step.settle, &mut absent);
        for id in absent {
            current.retain(|item| item.item.id != id);
            push_unique_id(&mut consumed, id);
        }
        let mut settled = Vec::new();
        collect_settled_items(selected, &step.settle, &mut settled)?;
        add_settled_items(&mut current, &mut consumed, settled, output_ids);
        current.sort_unstable_by_key(|item| item.item.id);
        record_recipe_peak(&current, &mut peak, &mut peak_slots);
    }
    Ok((Arc::from(peak), Arc::from(consumed)))
}

fn use_on_item(selected: &SelectedGameData, step: &StepDocument) -> Option<CompiledRecipeItem> {
    if step.kind != "use_on" {
        return None;
    }
    step.args
        .get("item")
        .and_then(serde_json::Value::as_str)
        .and_then(|alias| recipe_item_for_alias(selected, alias))
}

fn recipe_item_for_alias(selected: &SelectedGameData, alias: &str) -> Option<CompiledRecipeItem> {
    selected
        .item_by_alias(alias)
        .map(|item| CompiledRecipeItem {
            item: BankItem {
                id: item.id,
                name: Arc::from(item.name.as_deref().unwrap_or(alias)),
            },
            qty: 1,
            stackable: item.stackable,
        })
}

fn apply_recipe_use(
    current: &mut Vec<CompiledRecipeItem>,
    consumed: &mut Vec<i32>,
    source: CompiledRecipeItem,
) {
    let id = source.item.id;
    consumed.retain(|consumed_id| *consumed_id != id);
    if let Some(existing) = current.iter_mut().find(|item| item.item.id == id) {
        existing.qty = existing.qty.max(source.qty);
    } else {
        current.push(source);
    }
    current.sort_unstable_by_key(|item| item.item.id);
}

fn add_settled_items(
    current: &mut Vec<CompiledRecipeItem>,
    consumed: &mut Vec<i32>,
    settled: Vec<CompiledRecipeItem>,
    output_ids: &[i32],
) {
    for item in settled {
        consumed.retain(|id| *id != item.item.id);
        if output_ids.contains(&item.item.id) {
            continue;
        }
        if let Some(existing) = current
            .iter_mut()
            .find(|existing| existing.item.id == item.item.id)
        {
            existing.qty = existing.qty.max(item.qty);
        } else {
            current.push(item);
        }
    }
}

fn record_recipe_peak(
    current: &[CompiledRecipeItem],
    peak: &mut Vec<CompiledRecipeItem>,
    peak_slots: &mut usize,
) {
    let slots = current.iter().fold(0usize, |slots, item| {
        let item_slots = if item.stackable {
            usize::from(item.qty > 0)
        } else {
            usize::try_from(item.qty.max(0)).unwrap_or(usize::MAX)
        };
        slots.saturating_add(item_slots)
    });
    if slots > *peak_slots {
        *peak_slots = slots;
        peak.clear();
        peak.extend_from_slice(current);
    }
}

fn collect_proven_absent_ids(
    selected: &SelectedGameData,
    predicate: &PredicateDocument,
    out: &mut Vec<i32>,
) {
    match predicate {
        PredicateDocument::All(items) => {
            for item in items {
                collect_proven_absent_ids(selected, item, out);
            }
        }
        PredicateDocument::Any(items) => {
            let Some((first, remaining)) = items.split_first() else {
                return;
            };
            let mut common = Vec::new();
            collect_proven_absent_ids(selected, first, &mut common);
            for item in remaining {
                let mut branch = Vec::new();
                collect_proven_absent_ids(selected, item, &mut branch);
                common.retain(|id| branch.contains(id));
            }
            for id in common {
                push_unique_id(out, id);
            }
        }
        PredicateDocument::Not(inner) => {
            let id = match inner.as_ref() {
                PredicateDocument::Fact { kind, args, .. } if kind == "has_item" => args
                    .get("obj")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|alias| selected.item_by_alias(alias))
                    .map(|item| item.id),
                _ => None,
            };
            if let Some(id) = id {
                push_unique_id(out, id);
            }
        }
        PredicateDocument::Fact { .. } => {}
    }
}

fn collect_settled_items(
    selected: &SelectedGameData,
    predicate: &PredicateDocument,
    out: &mut Vec<CompiledRecipeItem>,
) -> Result<(), CompileError> {
    match predicate {
        PredicateDocument::All(items) => {
            for item in items {
                collect_settled_items(selected, item, out)?;
            }
        }
        PredicateDocument::Fact { kind, args, .. } if kind == "has_item" => {
            let alias = args
                .get("obj")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| CompileError::code("invalid-args"))?;
            let item = selected
                .item_by_alias(alias)
                .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
            let name = item
                .name
                .as_deref()
                .ok_or_else(|| CompileError::code("unresolved-obj-name"))?;
            if let Some(existing) = out.iter_mut().find(|entry| entry.item.id == item.id) {
                existing.qty = existing.qty.max(1);
            } else {
                out.push(CompiledRecipeItem {
                    item: BankItem {
                        id: item.id,
                        name: Arc::from(name),
                    },
                    qty: 1,
                    stackable: item.stackable,
                });
            }
        }
        PredicateDocument::Any(_) | PredicateDocument::Not(_) | PredicateDocument::Fact { .. } => {}
    }
    Ok(())
}
pub(super) const MAX_RECIPE_NESTING_DEPTH: usize = 32;

/// Distinct trace lines one stage can log: one per step of the stage, plus one
/// per step of every recipe an `acquire` step runs, counting a nested recipe's
/// steps through its own `acquire` children. The compile step and the trace's
/// per-stage budget must agree on this count, so both read it here.
pub(crate) fn sequence_trace_units(
    steps: &[StepDocument],
    recipes: &std::collections::BTreeMap<String, Vec<StepDocument>>,
) -> usize {
    let mut memo = HashMap::new();
    steps
        .iter()
        .map(|step| 1usize.saturating_add(step_recipe_units(step, recipes, &mut memo, 0)))
        .fold(0, usize::saturating_add)
}

/// Steps one stage step adds through its recipe, if any. Each recipe's count
/// is memoized, so a recipe shared by two branches is counted once per branch
/// without walking it twice.
fn step_recipe_units(
    step: &StepDocument,
    recipes: &std::collections::BTreeMap<String, Vec<StepDocument>>,
    memo: &mut HashMap<String, usize>,
    depth: usize,
) -> usize {
    if step.kind != "acquire" {
        return 0;
    }
    let Some(recipe) = step.args.get("recipe").and_then(serde_json::Value::as_str) else {
        return 0;
    };
    if let Some(units) = memo.get(recipe) {
        return *units;
    }
    let Some(steps) = recipes.get(recipe) else {
        return 0;
    };
    if depth >= MAX_RECIPE_NESTING_DEPTH {
        return 0;
    }
    let units = steps
        .iter()
        .map(|step| 1usize.saturating_add(step_recipe_units(step, recipes, memo, depth + 1)))
        .fold(0, usize::saturating_add);
    memo.insert(recipe.to_owned(), units);
    units
}

pub(super) enum RecipeBinding {
    Active { index: usize },
    Bound { depth: usize },
}

fn recipe_nesting_error(document: &PathDocument, name: &str, depth: usize) -> CompileError {
    let mut error = CompileError::code("recipe-nesting-limit").with_path(document.id.clone());
    error.detail = Some(Arc::from(format!(
        "Recipe {name} needs nesting depth {depth}. The limit is {MAX_RECIPE_NESTING_DEPTH}."
    )));
    error
}

fn recipe_cycle_error(
    document: &PathDocument,
    name: &str,
    active: &[&str],
    index: usize,
) -> CompileError {
    let mut error = CompileError::code("recipe-cycle").with_path(document.id.clone());
    error.detail = Some(Arc::from(format!(
        "Acquisition recipe cycle: {} -> {name}",
        active[index..].join(" -> ")
    )));
    error
}

fn acquire_steps<'a>(
    document: &'a PathDocument,
    name: &str,
) -> Result<&'a Vec<StepDocument>, CompileError> {
    document
        .quest
        .as_ref()
        .expect("recipe compilation follows header validation")
        .acquire
        .get(name)
        .ok_or_else(|| CompileError::code("unresolved-recipe").with_path(document.id.clone()))
}

fn compile_acquire_steps(
    steps: &[StepDocument],
    context: &CompileContext<'_>,
    document: &PathDocument,
) -> Result<Arc<[CompiledAcquireStep]>, CompileError> {
    Ok(Arc::from(
        compile_steps(steps, context, document, false)?
            .into_iter()
            .map(acquire_step_view)
            .collect::<Vec<_>>(),
    ))
}

pub(super) fn compile_recipe<'a>(
    name: &'a str,
    document: &'a PathDocument,
    base: &CompileContext<'_>,
    recipes: &mut HashMap<String, Arc<[CompiledAcquireStep]>>,
    bindings: &mut HashMap<&'a str, RecipeBinding>,
    active: &mut Vec<&'a str>,
) -> Result<usize, CompileError> {
    match bindings.get(name) {
        Some(RecipeBinding::Bound { depth }) => return Ok(*depth),
        Some(RecipeBinding::Active { index }) => {
            return Err(recipe_cycle_error(document, name, active, *index));
        }
        None => {}
    }
    let steps = acquire_steps(document, name)?;
    if active.len() >= MAX_RECIPE_NESTING_DEPTH {
        return Err(recipe_nesting_error(document, name, active.len() + 1));
    }
    bindings.insert(
        name,
        RecipeBinding::Active {
            index: active.len(),
        },
    );
    active.push(name);
    let depth = recipe_dependency_depth(name, document, base, recipes, bindings, active)?;
    let context = CompileContext { recipes, ..*base };
    let compiled = compile_acquire_steps(steps, &context, document)?;
    recipes.insert(name.to_owned(), compiled);
    bindings.insert(name, RecipeBinding::Bound { depth });
    active.pop();
    Ok(depth)
}

fn recipe_dependency_depth<'a>(
    name: &'a str,
    document: &'a PathDocument,
    base: &CompileContext<'_>,
    recipes: &mut HashMap<String, Arc<[CompiledAcquireStep]>>,
    bindings: &mut HashMap<&'a str, RecipeBinding>,
    active: &mut Vec<&'a str>,
) -> Result<usize, CompileError> {
    let steps = document
        .quest
        .as_ref()
        .expect("recipe compilation follows header validation")
        .acquire
        .get(name)
        .expect("recipe dependencies resolve against the validated header");
    let mut depth = 1;
    for step in steps.iter().filter(|step| step.kind == "acquire") {
        let dependency = step
            .args
            .get("recipe")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                let mut error = CompileError::code("invalid-args").with_path(document.id.clone());
                error.step = Some(step.id.clone());
                error
            })?;
        let child_depth = compile_recipe(dependency, document, base, recipes, bindings, active)
            .map_err(|mut error| {
                if error.step.is_none() {
                    error.step = Some(step.id.clone());
                }
                error
            })?;
        depth = depth.max(child_depth + 1);
        if depth > MAX_RECIPE_NESTING_DEPTH {
            return Err(recipe_nesting_error(document, name, depth));
        }
    }
    Ok(depth)
}

fn acquire_step_view(step: super::types::CompiledStep) -> CompiledAcquireStep {
    CompiledAcquireStep {
        id: step.id,
        advances: step.advances,
        skip_if: step.skip_if,
        skip_if_summary: step.skip_if_summary,
        settle: step.settle,
        incoming: step.incoming,
        plan: step.plan,
    }
}
