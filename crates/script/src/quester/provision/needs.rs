//! Needs: what the Path requires, what it may optionally carry, and what the
//! survival plan adds. Each need is registered with the shared planner.
use super::slots::{current_stage_inventory, planned_required_slots, planned_survival_slots};
use super::OptionalCarrySpec;
use super::PrepareFitContext;
use crate::acquire::plan::{Planner, UnmetCause, UnmetNeed};
use crate::acquire::{NeedKind, Presence, SourceSet};
use crate::bank::ops;
use crate::native::{ActionContext, ActionError};
use crate::native_bank::BankItem;
use crate::quester::compile::{CompiledGatherToolNeed, CompiledItemKind, CompiledProvisioning};
use crate::quester::survival::SurvivalNeed;
use api::selected::{FactKey, Truth};
use api::stock::Stock;
use std::sync::Arc;

pub(super) fn survival_label(
    plan: &CompiledProvisioning,
    current: Option<usize>,
    item: &str,
    why: Option<crate::combat::risk::UnknownWhy>,
) -> Arc<str> {
    let stage = current.and_then(|stage| plan.stages.get(stage));
    let targets = plan.survival.as_ref().zip(current).map_or_else(
        || "unknown exposure".to_owned(),
        |(model, stage)| model.stage_targets(stage),
    );
    Arc::from(format!(
        "{item} [stage {}; {targets}]{}",
        stage.map_or("unknown", |stage| stage.0.as_ref()),
        why.map_or_else(String::new, |why| format!(": {why}")),
    ))
}

/// Index of the quest's current stage in compiled sequence order.
/// Unknown (or unlisted) stages resolve to `None`, which keeps gated
/// items out: an early acquisition must never start on a guess.
pub(super) fn stage_index(
    plan: &CompiledProvisioning,
    current_stage: Option<&FactKey>,
) -> Option<usize> {
    let stage = current_stage?;
    plan.stages.iter().position(|key| key == stage)
}

/// Translate a Path target into the shared planner's per-need contract.
pub(super) fn bank_need(
    item: i32,
    name: &Arc<str>,
    target: i32,
    kind: NeedKind,
    presence: Presence,
) -> crate::acquire::Need {
    static NO_ALTERNATIVES: std::sync::LazyLock<Arc<[i32]>> =
        std::sync::LazyLock::new(|| Arc::from([]));
    crate::acquire::Need {
        item,
        name: Arc::clone(name),
        target,
        minimum: target,
        kind,
        presence,
        sources: SourceSet::PACK | SourceSet::WORN | SourceSet::BANK,
        alternatives: Arc::clone(&NO_ALTERNATIVES),
        fetch: crate::acquire::FetchOptions::default(),
    }
}

pub(super) fn admit_optional_held_item(
    plan: &CompiledProvisioning,
    stock: &Stock<'_>,
    fit: &PrepareFitContext<'_>,
    needs: &mut Planner<'_>,
    spec: &OptionalCarrySpec<'_>,
) -> Result<(), ActionError> {
    let have = ops::count_id(fit.inventory, spec.id);
    let fits = stock.banked(spec.id).is_none_or(|banked| {
        let incoming = Stock::incoming_slots(have, spec.qty, spec.stackable, banked);
        let already_planned = planned_required_slots(
            plan,
            needs,
            fit.inventory,
            fit.active_need,
            fit.active_recipe,
        );
        incoming
            <= fit
                .capacity
                .saturating_add(fit.safe_slots)
                .saturating_sub(already_planned)
    });
    if fits {
        needs.require(&bank_need(
            spec.id,
            spec.name,
            spec.qty,
            NeedKind::Optional,
            Presence::Held,
        ))?;
    } else {
        needs.note_unmet(UnmetNeed {
            item: Arc::clone(spec.name),
            need: spec.qty,
            have,
            cause: UnmetCause::NoRoom,
        });
    }
    Ok(())
}

pub(super) fn add_recipe_and_acquirable_hints(
    plan: &CompiledProvisioning,
    stock: &Stock<'_>,
    fit: &PrepareFitContext<'_>,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    if let Some(recipe) = fit.active_recipe {
        for input in recipe.peak_items.iter() {
            needs.require(&bank_need(
                input.item.id,
                &input.item.name,
                input.qty,
                NeedKind::Optional,
                Presence::Held,
            ))?;
        }
    }
    for item in plan
        .items
        .iter()
        .filter(|item| item.kind == CompiledItemKind::Acquirable && item.acquire.is_none())
        .filter(|_| !plan.owns_inventory)
        .filter(|item| item_due(item, fit.current))
    {
        let target = i32::try_from(item.qty)
            .map_err(|_| ActionError::Unavailable(Arc::from("compiled item quantity overflow")))?;
        if let Some(banked) = stock.banked(item.id) {
            let pack = ops::count_id(fit.inventory, item.id);
            let incoming = Stock::incoming_slots(pack, target, item.stackable, banked);
            let immediate = planned_required_slots(
                plan,
                needs,
                fit.inventory,
                fit.active_need,
                fit.active_recipe,
            );
            if incoming
                > fit
                    .capacity
                    .saturating_add(fit.safe_slots)
                    .saturating_sub(immediate)
            {
                // An optional later-stage hint must not park a runnable Path.
                // Its authored steps still acquire it when it is needed.
                needs.note_unmet(UnmetNeed {
                    item: Arc::clone(&item.name),
                    need: target,
                    have: pack,
                    cause: UnmetCause::NoRoom,
                });
                continue;
            }
        }
        needs.require(&bank_need(
            item.id,
            &item.name,
            target,
            NeedKind::Optional,
            Presence::Carried,
        ))?;
    }
    Ok(())
}

/// The item's due stage has been reached, or it has no stage gate.
pub(super) fn item_due(
    item: &crate::quester::compile::CompiledQuestItem,
    current: Option<usize>,
) -> bool {
    match item.from_stage_index {
        None => true,
        Some(gate) => current.is_some_and(|stage| stage >= gate),
    }
}

/// Requires the Path's own items, then the gather tools its methods need.
pub(super) fn add_required_and_tool_needs(
    cx: &ActionContext<'_>,
    stock: &Stock<'_>,
    plan: &CompiledProvisioning,
    current: Option<usize>,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    require_path_items(plan, current, needs)?;
    require_gather_tools(cx, stock, plan, needs)
}

/// Each required item that is due at this stage. Acquirable goals without a
/// recipe wait for their authored steps.
fn require_path_items(
    plan: &CompiledProvisioning,
    current: Option<usize>,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    for item in plan.items.iter().filter(|_| !plan.owns_inventory) {
        if !item_due(item, current) {
            // The quest has not reached this item's stage yet: no need,
            // and no Unknown-bank scan, until it is due.
            continue;
        }
        if item.kind == CompiledItemKind::Acquirable && item.acquire.is_none() {
            // Authored steps may gather or transform these goals in stages.
            // Consider their bank hints only after the immediate needs.
            continue;
        }
        let target = i32::try_from(item.qty)
            .map_err(|_| ActionError::Unavailable(Arc::from("compiled item quantity overflow")))?;
        let mut need = bank_need(
            item.id,
            &item.name,
            target,
            NeedKind::Required,
            Presence::Carried,
        );
        if item.kind == CompiledItemKind::Acquirable && item.acquire.is_some() {
            need.sources = need.sources | SourceSet::CHILD;
        }
        needs.require(&need)?;
    }
    Ok(())
}

/// Survival food: it takes only the room the gear and required items leave.
/// An optional shortfall never grants or refuses movement; route admission
/// owns that decision.
pub(super) fn add_survival_food_needs(
    plan: &CompiledProvisioning,
    stock: &Stock<'_>,
    survival: Option<&SurvivalNeed>,
    fit: &PrepareFitContext<'_>,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    // Gear is now worn and required quest items have reserved their slots.
    // Food takes only the space left; an optional shortfall never grants or
    // refuses movement. Route admission owns that decision.
    let Some(target) = survival else {
        return Ok(());
    };
    if let Some(food) = &target.food {
        require_survival_food(plan, stock, target, food, fit, needs)?;
    }
    if target.food.is_none() {
        if let Some(why) = target.unknown {
            needs.note_unmet(UnmetNeed {
                item: survival_label(plan, fit.current, "survival supplies", Some(why)),
                need: 0,
                have: 0,
                cause: UnmetCause::AssessmentUnavailable,
            });
        }
    }
    Ok(())
}

/// Requires the survival food the room allows, and records any shortfall.
fn require_survival_food(
    plan: &CompiledProvisioning,
    stock: &Stock<'_>,
    target: &SurvivalNeed,
    food: &(BankItem, i32),
    fit: &PrepareFitContext<'_>,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    let (item, count) = (&food.0, food.1);
    let reserved = planned_survival_slots(
        plan,
        needs,
        fit.inventory,
        fit.current,
        fit.active_need,
        fit.active_recipe,
    );
    let held = stock.held(item.id).unwrap_or(0);
    let quest_food = quest_food_held(plan, fit, item.id, held);
    let room = fit
        .capacity
        .saturating_add(if plan.owns_inventory {
            fit.safe_slots
        } else {
            0
        })
        .saturating_sub(reserved)
        .saturating_add(quest_food)
        .max(held);
    let fits = count.min(room);
    if fits > 0 || stock.banked(item.id).is_none() {
        // Draw the attainable target. Record one shortfall below,
        // rather than a second target from Planner::require.
        let attainable = stock.total(item.id).map_or(fits, |have| fits.min(have));
        needs.require(&bank_need(
            item.id,
            &item.name,
            attainable,
            NeedKind::Optional,
            Presence::Held,
        ))?;
    }
    if let Some(cause) = food_cause(target, stock, item.id, count, fits) {
        let label = survival_label(plan, fit.current, &item.name, target.unknown);
        needs.note_unmet(UnmetNeed {
            item: label,
            need: count,
            have: held,
            cause,
        });
    }
    Ok(())
}

/// Why the survival food cannot be fully supplied, when it cannot.
fn food_cause(
    target: &SurvivalNeed,
    stock: &Stock<'_>,
    id: i32,
    count: i32,
    fits: i32,
) -> Option<UnmetCause> {
    if target.unknown.is_some() {
        Some(UnmetCause::AssessmentUnavailable)
    } else if stock
        .total(id)
        .is_some_and(|have| have < count && have <= fits)
    {
        Some(UnmetCause::NoSupply)
    } else if fits < count {
        Some(UnmetCause::NoRoom)
    } else if target.bound > crate::combat::risk::consts::DEATH_BOUND {
        Some(UnmetCause::SurvivalBound)
    } else {
        None
    }
}

/// The food the Path's current stage holds for its own items, on Paths that own
/// their inventory. Otherwise the held count alone.
fn quest_food_held(
    plan: &CompiledProvisioning,
    fit: &PrepareFitContext<'_>,
    id: i32,
    held: i32,
) -> i32 {
    if !plan.owns_inventory {
        return held;
    }
    let Some(stage) = current_stage_inventory(plan, fit.current) else {
        return held;
    };
    stage
        .items
        .iter()
        .find(|row| row.item.id == id)
        .map_or(held, |row| held.max(row.qty))
}

/// Requires each gather tool that a gather need is short of, unless the
/// Path owns its inventory.
fn require_gather_tools(
    cx: &ActionContext<'_>,
    stock: &Stock<'_>,
    plan: &CompiledProvisioning,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    for need in plan
        .gather_tool_needs
        .iter()
        .filter(|_| !plan.owns_inventory)
    {
        require_gather_need(cx, stock, need, needs)?;
    }
    Ok(())
}

/// The tool a gather need is short of: the banked candidate when one is held,
/// otherwise the first stat-legal tool. Nothing is required when a method is ready.
fn require_gather_need(
    cx: &ActionContext<'_>,
    stock: &Stock<'_>,
    need: &CompiledGatherToolNeed,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    let snapshot = cx.snapshot();
    let Some(stats) = snapshot.stats() else {
        return Ok(());
    };
    let mut ready = false;
    let mut first_tool = None;
    let mut banked_tool = None;
    for &index in need.methods.iter() {
        let Some(method) = need.catalog.methods().get(index) else {
            continue;
        };
        match crate::gatherer::supply::method_ready(snapshot, method, true) {
            Ok(true) => {
                ready = true;
                break;
            }
            Err("gather usable tool missing") => {
                for candidate in
                    crate::gatherer::supply::method_tool_candidates(method, stats.value)
                {
                    let Some(item) = need.tools.iter().find(|item| item.id == candidate.item)
                    else {
                        continue;
                    };
                    first_tool.get_or_insert(item);
                    if stock.bank_has(candidate.item, 1) == Truth::True {
                        banked_tool = Some(item);
                        break;
                    }
                }
            }
            Ok(false) | Err(_) => {}
        }
        if banked_tool.is_some() {
            break;
        }
    }
    if ready {
        return Ok(());
    }
    // The banked candidate is the withdrawal; otherwise the first
    // stat-legal tool carries the need to `require`, whose origin
    // rule decides: an `Unknown` bank scans once; a `Hint` or `Session`
    // bank without a usable tool leaves the optional need alone.
    if let Some(item) = banked_tool.or(first_tool) {
        needs.require(&bank_need(
            item.id,
            &item.name,
            1,
            NeedKind::Optional,
            Presence::Carried,
        ))?;
    }
    Ok(())
}
