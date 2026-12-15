//! One planning tick: decide whether the Path is ready, must wait for food or
//! survival gear, or needs a bank trip, a deposit, or a recipe.
use super::needs::{
    add_recipe_and_acquirable_hints, add_required_and_tool_needs, add_survival_food_needs,
    admit_optional_held_item, stage_index, survival_label,
};
use super::recipe::{resolve_active_recipe, resolve_recipe_need};
use super::slots::count_safe_slots;
use super::{
    bank_known, OptionalCarrySpec, PrepareDispatchInput, PrepareFitContext, ProvisionEvent,
    ProvisionPhase, Provisioner, RecipeNeed, SurvivalPrepOutcome,
};
use crate::acquire::plan::{Planner, UnmetNeed};
use crate::acquire::WorldFacts;
use crate::bank::ops;
use crate::native::{ActionContext, ActionError};
use crate::quester::compile::{CompiledProvisioning, StepContext};
use crate::quester::survival::SurvivalNeed;
use api::bank_memory::Origin;
use api::selected::FactKey;
use api::snapshot::{ItemView, WorldTile};
use api::stock::Stock;
use std::sync::Arc;
use std::task::Poll;

/// The planner for this tick, seeded with unmet survival gear and the Path's
/// required items, and the recipe the planned child needs.
fn build_needs<'s>(
    cx: &ActionContext<'_>,
    world: WorldFacts<'s>,
    stock: &'s Stock<'_>,
    plan: &CompiledProvisioning,
    current: Option<usize>,
    unmet_gear: Vec<UnmetNeed>,
) -> Result<(Planner<'s>, Option<RecipeNeed>), ActionError> {
    let mut needs = Planner::new(stock, world);
    for need in unmet_gear {
        needs.note_unmet(need);
    }
    add_required_and_tool_needs(cx, stock, plan, current, &mut needs)?;
    let recipe_need = resolve_recipe_need(&needs, plan)?;
    Ok((needs, recipe_need))
}

fn fallback_selected(cx: &StepContext<'_, '_>) -> Option<Arc<api::game_data::SelectedGameData>> {
    cx.tick
        .frame()
        .compiled()
        .selected
        .is_none()
        .then(|| api::game_data::for_revision(cx.tick.cx.revision()).ok())
        .flatten()
}

fn protected_pack_slots(inventory: &[ItemView], safe_slots: i32) -> u8 {
    u8::try_from(
        ops::occupied(inventory)
            .saturating_sub(safe_slots)
            .clamp(0, 28),
    )
    .unwrap_or(28)
}

/// The banked count of survival food, when a shortfall names that food.
fn shortfall_food_banked(
    need: &UnmetNeed,
    survival: Option<&SurvivalNeed>,
    plan: &CompiledProvisioning,
    current: Option<usize>,
    stock: &Stock<'_>,
) -> Option<i32> {
    let target = survival?;
    let (item, _) = target.food.as_ref()?;
    let names_food = need.item == item.name
        || need.item == survival_label(plan, current, &item.name, target.unknown);
    if names_food {
        stock.banked(item.id)
    } else {
        None
    }
}

/// Everything one planning tick reads from the pack and the survival plan.
struct TickPack<'a> {
    stock: Stock<'a>,
    inventory: &'a [ItemView],
    capacity: i32,
    spillover_keep: &'a Arc<[i32]>,
    survival: Option<SurvivalNeed>,
    unmet_gear: Vec<UnmetNeed>,
    active_loadout: Option<&'a str>,
    current: Option<usize>,
    return_to: Option<WorldTile>,
    incoming: Option<&'a crate::quester::compile::incoming::StepIncoming>,
}

impl Provisioner {
    pub(super) fn poll_prepare<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        active_loadout: Option<&str>,
        current_stage: Option<&FactKey>,
        return_to: Option<WorldTile>,
        incoming: Option<&crate::quester::compile::incoming::StepIncoming>,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let current = stage_index(plan, current_stage);
        if let Some(poll) = self.ready_without_survival(cx, plan, current, incoming) {
            return poll;
        }
        if self.await_food_assessment(cx, plan, current, return_to) {
            return Poll::Pending;
        }
        match self.prepare_needs_and_dispatch(
            cx,
            plan,
            active_loadout,
            current,
            return_to,
            incoming,
        ) {
            Ok(poll) => poll,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// A Path whose stage carries no survival risk is ready at once, after any
    /// bank session this provisioner owns is closed.
    fn ready_without_survival(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        current: Option<usize>,
        incoming: Option<&crate::quester::compile::incoming::StepIncoming>,
    ) -> Option<Poll<Result<ProvisionEvent, ActionError>>> {
        if !plan.owns_inventory
            || incoming.is_some()
            || self.supply_want.is_some()
            || plan
                .survival
                .as_ref()
                .zip(current)
                .is_some_and(|(survival, stage)| survival.stage_has_risk(stage))
        {
            return None;
        }
        if let Some(ended) = self.end_ready_session(cx) {
            return Some(ended);
        }
        self.set_status(ProvisionPhase::Ready, None, 0, 0, None, bank_known(cx));
        Some(Poll::Ready(Ok(ProvisionEvent::Ready)))
    }

    /// Waits for the food route when the stage crosses a zone. `true` while it is pending.
    fn await_food_assessment(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        current: Option<usize>,
        return_to: Option<WorldTile>,
    ) -> bool {
        let Some((model, stage)) = plan.survival.as_ref().zip(current) else {
            return false;
        };
        if !model.stage_has_crossing(stage) || self.poll_food_assessment(cx, stage, return_to) {
            return false;
        }
        self.set_status(ProvisionPhase::Scanning, None, 0, 0, None, bank_known(cx));
        true
    }

    /// Gathers the survival target and the pack, then plans and dispatches.
    fn prepare_needs_and_dispatch<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        active_loadout: Option<&str>,
        current: Option<usize>,
        return_to: Option<WorldTile>,
        incoming: Option<&crate::quester::compile::incoming::StepIncoming>,
    ) -> Result<Poll<Result<ProvisionEvent, ActionError>>, ActionError> {
        let snapshot = cx.tick.cx.snapshot();
        let stock = snapshot.stock();
        let Some((inventory, capacity)) = snapshot.inventory().zip(snapshot.inventory_capacity())
        else {
            self.set_status(
                ProvisionPhase::Scanning,
                None,
                0,
                0,
                None,
                stock.banked_origin() != Origin::Unknown,
            );
            return Ok(Poll::Pending);
        };
        let spillover_keep = if plan.owns_inventory {
            &plan.managed_items
        } else {
            &plan.base_spillover_keep
        };
        let mut unmet_gear = Vec::new();
        let survival = match self.prepare_survival_stage(
            cx,
            plan,
            current,
            spillover_keep,
            return_to,
            &mut unmet_gear,
        )? {
            SurvivalPrepOutcome::Pending => return Ok(Poll::Pending),
            SurvivalPrepOutcome::Ready(target) => target,
        };
        let pack = TickPack {
            stock,
            inventory: inventory.value,
            capacity: i32::from(capacity.value),
            spillover_keep,
            survival,
            unmet_gear,
            active_loadout,
            current,
            return_to,
            incoming,
        };
        self.plan_and_dispatch(cx, plan, pack)
    }

    /// Plans the needs of this tick and dispatches the one action that serves them.
    fn plan_and_dispatch<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        mut pack: TickPack<'_>,
    ) -> Result<Poll<Result<ProvisionEvent, ActionError>>, ActionError> {
        let safe_slots = count_safe_slots(
            pack.inventory,
            pack.spillover_keep,
            plan,
            pack.survival.as_ref(),
        );
        let fallback_data = fallback_selected(cx);
        let data_ref = cx
            .tick
            .frame()
            .compiled()
            .selected
            .or(fallback_data.as_deref());
        let snapshot = cx.tick.cx.snapshot();
        let quests = crate::acquire::dag::SnapshotQuests {
            data: data_ref,
            statuses: snapshot.quest_statuses().map(|rows| rows.value),
        };
        let world = WorldFacts {
            data: data_ref,
            owned_data: fallback_data.as_ref(),
            recipes: None,
            gather: None,
            members: snapshot.world().is_some_and(|w| w.value.members),
            allow_wilderness: cx.tick.cx.bank_preferences.use_mage_bank,
            wilderness: cx.tick.cx.wilderness(),
            stats: snapshot.stats().map_or(&[][..], |rows| rows.value),
            quests: Some(&quests),
            protected_slots: protected_pack_slots(pack.inventory, safe_slots),
        };
        let unmet_gear = std::mem::take(&mut pack.unmet_gear);
        let built = build_needs(
            &cx.tick.cx,
            world,
            &pack.stock,
            plan,
            pack.current,
            unmet_gear,
        )?;
        self.dispatch_built_needs(cx, plan, &pack, (safe_slots, built.0, built.1))
    }

    fn dispatch_built_needs<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        pack: &TickPack<'_>,
        built: (i32, Planner<'_>, Option<RecipeNeed>),
    ) -> Result<Poll<Result<ProvisionEvent, ActionError>>, ActionError> {
        let (safe_slots, mut needs, recipe_need) = built;
        let active_need = recipe_need.as_ref().filter(|_| needs.blocked().is_none());
        let active_recipe = resolve_active_recipe(plan, active_need)?;
        let fit = PrepareFitContext {
            inventory: pack.inventory,
            capacity: pack.capacity,
            safe_slots,
            current: pack.current,
            active_need,
            active_recipe,
            incoming: pack.incoming,
        };
        self.add_optional_carry_needs(plan, pack.active_loadout, &pack.stock, &fit, &mut needs)?;
        add_survival_food_needs(plan, &pack.stock, pack.survival.as_ref(), &fit, &mut needs)?;
        if let Some((want, survival)) = self.supply_want.zip(plan.survival.as_ref()) {
            super::needs::add_runtime_supply_need(survival, &pack.stock, want, &mut needs)?;
        }
        add_recipe_and_acquirable_hints(plan, &pack.stock, &fit, &mut needs)?;
        let dispatched = self.dispatch_prepare_action(
            cx,
            plan,
            &mut needs,
            PrepareDispatchInput {
                survival: pack.survival.as_ref(),
                fit: &fit,
                recipe_need: recipe_need.as_ref(),
                spillover_keep: pack.spillover_keep,
                return_to: pack.return_to,
            },
        )?;
        Ok(match dispatched {
            Some(poll) => poll,
            None => self.finish_prepare_ready(
                cx,
                plan,
                pack.current,
                pack.survival.as_ref(),
                needs.unmet(),
            ),
        })
    }

    /// Reports `Ready` once nothing is left to dispatch, logging the shortfall.
    fn finish_prepare_ready(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        current: Option<usize>,
        survival: Option<&SurvivalNeed>,
        unmet: &[UnmetNeed],
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        if let Some(ended) = self.end_ready_session(cx) {
            return ended;
        }
        if survival.is_some()
            || plan.survival.is_none()
            || self.survival_stage != current.unwrap_or(usize::MAX)
        {
            self.log_unmet(plan, unmet);
        }
        if let Some(target) = survival {
            let label = survival_label(plan, current, "survival target", target.unknown);
            if target.unknown.is_none() {
                api::host_log!(
                    api::hostlog::Category::BankOp,
                    api::hostlog::Level::Info,
                    "quester {}: {} computed food count {} ({}, bound {:.6})",
                    plan.path.0,
                    label,
                    target.food.as_ref().map_or(0, |(_, count)| *count),
                    target
                        .food
                        .as_ref()
                        .map_or("no extra food", |(item, _)| item.name.as_ref()),
                    target.bound,
                );
            }
            self.survival_stage = current.unwrap_or(usize::MAX);
        }
        let stock = cx.tick.cx.snapshot().stock();
        let shortfall = self.preparation.unmet_logged.first().cloned();
        let banked = shortfall
            .as_ref()
            .and_then(|need| shortfall_food_banked(need, survival, plan, current, &stock));
        self.set_status(
            ProvisionPhase::Ready,
            shortfall.as_ref().map(|need| Arc::clone(&need.item)),
            shortfall.as_ref().map_or(0, |need| need.need),
            shortfall.as_ref().map_or(0, |need| need.have),
            banked,
            bank_known(cx),
        );
        Poll::Ready(Ok(ProvisionEvent::Ready))
    }

    pub(super) fn add_optional_carry_needs(
        &mut self,
        plan: &CompiledProvisioning,
        active_loadout: Option<&str>,
        stock: &Stock<'_>,
        fit: &PrepareFitContext<'_>,
        needs: &mut Planner<'_>,
    ) -> Result<(), ActionError> {
        if plan.owns_inventory || plan.coin_float <= 0 {
            self.set_coin_drawn(true);
        } else if let Some(coin) = plan.coin.as_ref() {
            if !self.coin_drawn {
                if ops::count_id(fit.inventory, coin.item.id) >= coin.qty {
                    self.set_coin_drawn(true);
                } else {
                    admit_optional_held_item(
                        plan,
                        stock,
                        fit,
                        needs,
                        &OptionalCarrySpec {
                            id: coin.item.id,
                            name: &coin.item.name,
                            qty: coin.qty,
                            stackable: coin.stackable,
                        },
                    )?;
                }
            }
        }

        if let Some(carry) = active_loadout
            .filter(|_| !plan.owns_inventory)
            .and_then(|name| plan.loadout_carry.get(name))
        {
            for row in carry.iter() {
                let bit = 1u64 << row.latch_index;
                if self.carry_drawn & bit != 0 {
                    continue;
                }
                if row.qty <= 0 || ops::count_id(fit.inventory, row.item.id) >= row.qty {
                    self.set_carry_latch(row.latch_index);
                } else {
                    admit_optional_held_item(
                        plan,
                        stock,
                        fit,
                        needs,
                        &OptionalCarrySpec {
                            id: row.item.id,
                            name: &row.item.name,
                            qty: row.qty,
                            stackable: row.stackable,
                        },
                    )?;
                }
            }
        }
        Ok(())
    }
}
