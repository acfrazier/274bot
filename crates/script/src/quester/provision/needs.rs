//! Needs: what the Path requires, what it may optionally carry, and what the
//! survival plan adds. Each need is registered with the shared planner.
use super::slots::{current_stage_inventory, planned_required_slots, planned_survival_slots};
use super::OptionalCarrySpec;
use super::PrepareFitContext;
use crate::acquire::plan::{Planner, SupplyOption, UnmetCause, UnmetNeed, MAX_SUPPLY_OPTIONS};
use crate::acquire::{FetchOptions, Need, NeedKind, Presence, SourceSet};
use crate::bank::ops;
use crate::combat::tables::{CombatTables, PotionKind};
use crate::native::{ActionContext, ActionError};
use crate::native_bank::BankItem;
use crate::quester::compile::{CompiledGatherToolNeed, CompiledItemKind, CompiledProvisioning};
use crate::quester::families::gather_tool::{select_gather_tool, GatherToolSelection};
use crate::quester::survival::{CompiledSurvival, SurvivalNeed};
use crate::survival::math::SurvivalNeed as RuntimeNeed;
use api::game_data::GameItem;
use api::selected::FactKey;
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
            continue;
        }
        if item.kind == CompiledItemKind::Acquirable && item.acquire.is_none() {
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
        } else if item.kind == CompiledItemKind::MustHave {
            need.sources = SourceSet::SELF_SUFFICIENT;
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
        let attainable = stock.total(item.id).map_or(fits, |have| fits.min(have));
        needs.require(&bank_need(
            item.id,
            &item.name,
            attainable,
            NeedKind::Optional,
            Presence::Held,
        ))?;
    }
    let cause = food_cause(target, stock, item.id, count, fits);
    if matches!(cause, Some(UnmetCause::NoSupply)) && target.unknown.is_none() {
        if let Some(survival) = plan.survival.as_ref() {
            let have = stock.total(item.id).unwrap_or(0).max(0);
            let heal = survival.tables().food(item.id).map_or(1, |fact| fact.heal);
            add_shortfall_supply(survival, stock, fits.saturating_sub(have), heal, needs)?;
        }
    }
    if let Some(cause) = cause {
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
    let GatherToolSelection::NeedTool {
        banked,
        first_legal,
    } = select_gather_tool(
        cx.snapshot(),
        stock,
        &need.catalog,
        &need.methods,
        &need.tools,
    )
    else {
        return Ok(());
    };
    if let Some(item) = banked.or(first_legal) {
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

/// Most units of one food a fetch asks for: the pack's slots. A food that
/// would need more to cover the ask is not an option.
const FOOD_SLOT_CAP: i32 = 28;

/// What a runtime want asks the fetch to cover.
struct SupplyAsk {
    /// Hit points the fetch's food must restore. Zero asks for no food.
    hp: i32,
    /// The heal one food unit is credited with at most: the want's own
    /// reference heal, which the survival math already capped below the
    /// room above the eating line.
    heal_cap: i32,
    /// A cure dose is the answer; food only stands in when `hp` is above zero.
    cure: bool,
}

fn ask(want: RuntimeNeed) -> SupplyAsk {
    match want {
        RuntimeNeed::Food { count, ref_heal } => SupplyAsk {
            hp: i32::from(count).saturating_mul(i32::from(ref_heal)),
            heal_cap: i32::from(ref_heal),
            cure: false,
        },
        RuntimeNeed::Cure {
            or_food, ref_heal, ..
        } => SupplyAsk {
            hp: i32::from(or_food).saturating_mul(i32::from(ref_heal)),
            heal_cap: i32::from(ref_heal),
            cure: true,
        },
    }
}

/// Final-held-count need for `units` more of `item`, fetched from every
/// self-sufficient source.
fn supply_need(item: &GameItem, stock: &Stock<'_>, units: i32, kind: NeedKind) -> Option<Need> {
    let name = item.name.as_deref()?;
    let target = stock.held(item.id).unwrap_or(0).saturating_add(units);
    Some(Need {
        item: item.id,
        name: Arc::from(name),
        target,
        minimum: target,
        presence: Presence::Held,
        kind,
        sources: SourceSet::PACK
            | SourceSet::WORN
            | SourceSet::BANK
            | SourceSet::SHOP
            | SourceSet::GROUND
            | SourceSet::GATHER
            | SourceSet::CRAFT,
        alternatives: Arc::from([]),
        fetch: FetchOptions::default(),
    })
}

/// The heal of an ordinary food: positive, eaten on the standard two-tick
/// delay with no message delay.
fn ordinary_food_heal(tables: &CombatTables, id: i32) -> Option<i32> {
    let fact = tables.food(id)?;
    let ordinary = fact.heal > 0
        && fact.eat_delay_arg == Some(2)
        && !matches!(fact.message_delay, Some(delay) if delay > 0);
    ordinary.then_some(fact.heal)
}

/// The account carries or has banked at least one of `id`.
fn owns(stock: &Stock<'_>, id: i32) -> bool {
    stock.carried(id).unwrap_or(0) > 0 || stock.banked(id).unwrap_or(0) > 0
}

/// Ordinary foods, each sized to cover `hp`. Foods the account already holds
/// (pack or bank) come first, then the rest cheapest content value first, so
/// no obtainable food is cut behind foods nobody can get. `heal_cap` bounds the
/// heal one unit is credited with: food above the eating line wastes the rest.
pub(super) fn food_options(
    tables: &CombatTables,
    stock: &Stock<'_>,
    hp: i32,
    heal_cap: Option<i32>,
    kind: NeedKind,
) -> Vec<SupplyOption> {
    let mut foods = Vec::new();
    for item in tables
        .selected()
        .items()
        .iter()
        .filter(|item| !item.stack_variant)
    {
        if let Some(heal) = ordinary_food_heal(tables, item.id) {
            foods.push((item, heal, owns(stock, item.id)));
        }
    }
    foods.sort_by_key(|(item, _, owned)| (!owned, item.cost));
    let mut options = Vec::new();
    for (item, heal, _) in foods {
        let credited = heal_cap.map_or(heal, |cap| heal.min(cap.max(1)));
        let units = (hp.max(1) + credited - 1) / credited;
        if units > FOOD_SLOT_CAP {
            continue;
        }
        if let Some(need) = supply_need(item, stock, units, kind) {
            options.push(SupplyOption { need });
        }
        if options.len() == MAX_SUPPLY_OPTIONS {
            break;
        }
    }
    options
}

/// One dose of each antipoison potion the selected content names.
pub(super) fn cure_options(
    tables: &CombatTables,
    stock: &Stock<'_>,
    kind: NeedKind,
) -> Vec<SupplyOption> {
    let mut options = Vec::new();
    for potion in [PotionKind::Antipoison, PotionKind::SuperAntipoison] {
        let Some(family) = tables.potion(potion) else {
            continue;
        };
        for dose in family.doses.iter().flatten() {
            let Some(item) = tables.selected().item_by_id(dose.id) else {
                continue;
            };
            if let Some(need) = supply_need(item, stock, 1, kind) {
                options.push(SupplyOption { need });
            }
        }
    }
    options
}

/// The fetch the runner asked for while the Path is parked on a survival
/// need: required, so an impossible fetch refuses with the planner's reason.
pub(super) fn add_runtime_supply_need(
    survival: &CompiledSurvival,
    stock: &Stock<'_>,
    want: RuntimeNeed,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    plan_runtime_supply(survival.tables(), stock, want, needs)
}

/// Groups of supply options in the order they are tried: a cure first, never
/// beaten by a food; then the foods the account already holds or banked; then
/// the foods it would have to fetch. A cure ask with no food in it (`or_food`
/// zero) names no food option at all: food does not clear poison.
fn plan_runtime_supply(
    tables: &CombatTables,
    stock: &Stock<'_>,
    want: RuntimeNeed,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    let asked = ask(want);
    let foods = if asked.hp > 0 || !asked.cure {
        food_options(
            tables,
            stock,
            asked.hp,
            Some(asked.heal_cap),
            NeedKind::Required,
        )
    } else {
        Vec::new()
    };
    let split = foods.partition_point(|option| owns(stock, option.need.item));
    let (owned, fetched) = foods.split_at(split);
    if asked.cure {
        let cures = cure_options(tables, stock, NeedKind::Required);
        needs.require_first_viable(&[&cures, owned, fetched])
    } else {
        needs.require_first_viable(&[owned, fetched])
    }
}

/// A stage's survival food that bank, pack and worn gear cannot cover: fetch
/// what the content lets the account fetch, and leave the rest as the unmet
/// need it already is.
fn add_shortfall_supply(
    survival: &CompiledSurvival,
    stock: &Stock<'_>,
    missing_units: i32,
    heal: i32,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    let hp = missing_units.max(1).saturating_mul(heal.max(1));
    let options = food_options(survival.tables(), stock, hp, None, NeedKind::Optional);
    needs.require_any(&options)
}

#[cfg(test)]
#[path = "needs_tests.rs"]
mod tests;
