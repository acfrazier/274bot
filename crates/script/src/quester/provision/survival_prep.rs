//! Survival food and gear for the current stage: the target, its bank trips,
//! and the gear that stays unmet in the planner.
use super::{BankStatusReceipt, ProvisionPhase, Provisioner, SurvivalPrepOutcome};
use crate::acquire::plan::{UnmetCause, UnmetNeed};
use crate::acquire::run::bank_open;
use crate::native::ActionError;
use crate::native_bank::{BankAction, BankItem};
use crate::quester::compile::{CompiledProvisioning, StepContext};
use crate::quester::families::s2::SurvivalLoadoutRequest;
use crate::quester::survival::{CompiledSurvival, SurvivalNeed};
use api::bank_memory::Origin;
use api::snapshot::{ItemView, WorldTile};
use api::stock::Stock;
use std::sync::Arc;

impl Provisioner {
    /// Chooses the stage's survival target and starts whatever trip it needs.
    /// Unmet gear is recorded for the planner.
    pub(super) fn prepare_survival_stage<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        current: Option<usize>,
        spillover_keep: &Arc<[i32]>,
        return_to: Option<WorldTile>,
        unmet_gear: &mut Vec<UnmetNeed>,
    ) -> Result<SurvivalPrepOutcome, ActionError> {
        let Some((survival, stage)) =
            plan.survival
                .as_ref()
                .zip(current)
                .filter(|(survival, stage)| {
                    self.survival_stage != *stage && survival.stage_has_risk(*stage)
                })
        else {
            return Ok(SurvivalPrepOutcome::Ready(None));
        };
        let snapshot = cx.tick.cx.snapshot();
        let stock = snapshot.stock();
        let (Some(inventory), Some(frame)) = (
            snapshot.inventory().map(|inv| inv.value),
            crate::combat::frame::Frame::borrow(snapshot),
        ) else {
            return Ok(SurvivalPrepOutcome::Pending);
        };
        let input = stage_risk_input(cx, plan, survival, &frame);
        let target = survival
            .plan(
                stage,
                stock,
                input,
                Some(plan),
                self.preparation
                    .food
                    .as_ref()
                    .and_then(|assessment| assessment.route.as_deref()),
            )
            .unwrap_or_else(unknown_survival);
        #[cfg(any(test, feature = "test-hooks"))]
        self.log_survival_choice(&input, return_to, &target);
        if self.preparation.gear_stage != stage {
            if self.scan_survival_gear(cx, plan, stock, &target, return_to) {
                return Ok(SurvivalPrepOutcome::Pending);
            }
            let gear = held_target_gear(stock, &target);
            if gear_needs_withdrawal(stock, &gear, inventory, spillover_keep) {
                self.start_survival_gear(cx, plan, survival, stock, gear, spillover_keep)?;
                return Ok(SurvivalPrepOutcome::Pending);
            }
            self.preparation.gear_stage = stage;
        }
        record_unmet_gear(stock, &target.gear, unmet_gear);
        Ok(SurvivalPrepOutcome::Ready(Some(target)))
    }

    /// Trace of the survival choice made from this frame. Test and test-hook builds only.
    #[cfg(any(test, feature = "test-hooks"))]
    fn log_survival_choice(
        &self,
        input: &crate::combat::risk::RiskInput,
        return_to: Option<WorldTile>,
        target: &SurvivalNeed,
    ) {
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester food chosen tick={} request_id={:?} target={return_to:?} measured={} food={:?} unknown={:?}",
            input.tick,
            self.preparation.food.as_ref().map(|state| state.request_id),
            self.preparation
                .food
                .as_ref()
                .is_some_and(|state| state.route.is_some()),
            target.food.as_ref().map(|(item, count)| (item.id, *count)),
            target.unknown,
        );
    }

    /// Survival gear the carry lacks, while bank contents are still unknown, needs
    /// a bank scan first. `true` when that scan was started.
    fn scan_survival_gear(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        stock: Stock<'_>,
        target: &SurvivalNeed,
        return_to: Option<WorldTile>,
    ) -> bool {
        if bank_open(&cx.tick.cx) || stock.banked_origin() != Origin::Unknown {
            return false;
        }
        let wanted = target
            .gear
            .iter()
            .any(|item| stock.carried(item.id).unwrap_or(0) == 0);
        if !wanted {
            return false;
        }
        self.start_bank(
            cx,
            plan,
            BankAction::Scan,
            BankStatusReceipt {
                phase: ProvisionPhase::Scanning,
                item: target.gear.first().map(|item| Arc::clone(&item.name)),
                need: 1,
                pack: 0,
                bank: None,
            },
        );
        self.require_survival_return(cx, return_to);
        true
    }

    /// Starts the loadout run that withdraws survival gear and keeps the food
    /// reserve in the pack.
    fn start_survival_gear(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        survival: &CompiledSurvival,
        stock: Stock<'_>,
        gear: Vec<BankItem>,
        spillover_keep: &Arc<[i32]>,
    ) -> Result<(), ActionError> {
        self.preparation.gear_run = Some(crate::quester::families::begin_survival_loadout(
            SurvivalLoadoutRequest {
                items: &gear,
                bank: plan.bank,
                bank_required: plan.bank_required,
                keep_ids: crate::quester::compile::inventory::capacity_keep_with_held_foods(
                    stock,
                    spillover_keep,
                    |id| survival.tables().food(id).is_some(),
                ),
                carried_ids: Arc::clone(&plan.carried_items),
                equipment_slots: survival.equipment_slots(),
                protect_worn: true,
            },
            cx,
        )?);
        self.in_session = true;
        self.opening = !bank_open(&cx.tick.cx);
        self.bank_starts = self.bank_starts.wrapping_add(1);
        self.set_status(
            ProvisionPhase::Withdrawing,
            None,
            0,
            0,
            None,
            stock.banked_origin() != Origin::Unknown,
        );
        Ok(())
    }
}

/// A gear piece the account holds, in the pack or as a total count.
fn held_gear(stock: Stock<'_>, item: &BankItem) -> bool {
    stock
        .total(item.id)
        .or_else(|| stock.carried(item.id))
        .is_some_and(|count| count > 0)
}

/// Survival gear is not yet worn, and there is room or a spare pack item to
/// make way for it.
fn gear_needs_withdrawal(
    stock: Stock<'_>,
    gear: &[BankItem],
    inventory: &[ItemView],
    spillover_keep: &[i32],
) -> bool {
    gear.iter()
        .any(|item| stock.worn(item.id).unwrap_or(0) == 0)
        && (stock.free_slots().unwrap_or(0) > 0
            || gear.iter().any(|item| stock.held(item.id).unwrap_or(0) > 0)
            || inventory
                .iter()
                .any(|row| !spillover_keep.contains(&row.def.id)))
}

/// Each survival gear piece the carry lacks is an unmet need for the planner.
fn record_unmet_gear(stock: Stock<'_>, gear: &[BankItem], unmet: &mut Vec<UnmetNeed>) {
    for item in gear {
        if stock.carried(item.id).unwrap_or(0) == 0 {
            unmet.push(UnmetNeed {
                item: Arc::clone(&item.name),
                need: 1,
                have: 0,
                cause: if stock.banked(item.id).unwrap_or(0) > 0 {
                    UnmetCause::NoRoom
                } else {
                    UnmetCause::NoSupply
                },
            });
        }
    }
}

/// The risk input of the current frame: observed poison, the Path's food reserves.
fn stage_risk_input(
    cx: &StepContext<'_, '_>,
    plan: &CompiledProvisioning,
    survival: &CompiledSurvival,
    frame: &crate::combat::frame::Frame<'_>,
) -> crate::combat::risk::RiskInput {
    let poison = cx.tick.cx.condition().map_or(
        api::condition::PoisonState::Unknown { since: frame.tick },
        |condition| condition.poison,
    );
    crate::combat::risk::RiskInput::capture_excluding(
        frame,
        survival.tables(),
        &crate::combat::ThreatSet::default(),
        poison,
        false,
        plan.food_reserves.as_deref().unwrap_or(&[]),
    )
}

/// The target when no survival plan can be priced: nothing is planned, and the
/// reason is kept for the planner.
fn unknown_survival(why: crate::combat::risk::UnknownWhy) -> SurvivalNeed {
    SurvivalNeed {
        food: None,
        gear: Vec::new(),
        bound: 1.0,
        unknown: Some(why),
    }
}

/// The target's gear that the account holds, as the loadout run will withdraw it.
fn held_target_gear(stock: Stock<'_>, target: &SurvivalNeed) -> Vec<BankItem> {
    target
        .gear
        .iter()
        .filter(|item| held_gear(stock, item))
        .cloned()
        .collect()
}
