//! Dispatch: turns the planner's needs into one action this tick: a scan, a
//! block, a capacity deposit, a withdrawal, or a recipe run.
use super::slots::{immediate_slots, planned_required_slots, planned_survival_slots};
use super::{
    bank_known, BankStatusReceipt, PrepareDispatchInput, ProvisionEvent, ProvisionPhase,
    Provisioner, RecipeNeed,
};
use crate::acquire::plan::{NeedObservation, Planner};
use crate::bank::ops;
use crate::native::ActionError;
use crate::native_bank::BankAction;
use crate::quester::compile::{CompiledProvisioning, StepContext, StepPlan};
use crate::quester::families::AcquirePlan;
use api::snapshot::{ItemView, WorldTile};
use std::sync::Arc;
use std::task::Poll;

impl Provisioner {
    /// Picks the one action this tick serves. `Ok(None)` means nothing is owed.
    pub(super) fn dispatch_prepare_action<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        needs: &mut Planner<'_>,
        input: PrepareDispatchInput<'_>,
    ) -> Result<Option<Poll<Result<ProvisionEvent, ActionError>>>, ActionError> {
        if let Some(scan) = needs.scan() {
            self.dispatch_scan(cx, plan, scan, &input);
            return Ok(Some(Poll::Pending));
        }
        if let Some(missing) = needs.blocked() {
            return Ok(Some(self.dispatch_blocked(
                cx,
                missing,
                needs.blocked_reason(),
            )));
        }
        let survival_only = food_only_withdrawals(&input, needs);
        let required = required_slots(cx, plan, needs, &input);
        let deficit = required.saturating_sub(input.fit.capacity);
        if deficit > 0 {
            return self
                .dispatch_deficit(cx, plan, needs, &input, deficit, survival_only)
                .map(Some);
        }
        if needs.withdrawal_count() > 0 {
            return Ok(Some(self.dispatch_withdrawals(
                cx,
                plan,
                needs,
                input.return_to,
                survival_only,
            )));
        }
        if needs.dag().is_some() {
            return self.dispatch_dag(cx, plan, needs);
        }
        self.dispatch_recipe(cx, &input)
    }

    fn dispatch_scan(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        scan: &NeedObservation,
        input: &PrepareDispatchInput<'_>,
    ) {
        let item = Arc::clone(&scan.item);
        let (need, pack, bank) = (scan.need, scan.pack, scan.bank);
        self.start_bank(
            cx,
            plan,
            BankAction::Scan,
            BankStatusReceipt {
                phase: ProvisionPhase::Scanning,
                item: Some(item),
                need,
                pack,
                bank,
            },
        );
        if input
            .survival
            .and_then(|target| target.food.as_ref())
            .is_some_and(|(item, _)| item.id == scan.id)
        {
            self.require_survival_return(cx, input.return_to);
        }
    }

    fn dispatch_blocked(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        missing: &NeedObservation,
        reason: Option<&crate::acquire::BlockReason>,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        if let Some(ended) = self.end_session(cx) {
            return ended;
        }
        let item = format_blocked_item(missing, reason);
        self.set_status(
            ProvisionPhase::Blocked,
            Some(Arc::clone(&missing.item)),
            missing.need,
            missing.pack,
            missing.bank,
            true,
        );
        Poll::Ready(Ok(ProvisionEvent::Blocked { item }))
    }

    /// The pack is short of room for the next action: a capacity deposit, or a
    /// block when the safe slots cannot cover the shortfall.
    fn dispatch_deficit(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        needs: &Planner<'_>,
        input: &PrepareDispatchInput<'_>,
        deficit: i32,
        survival_only: bool,
    ) -> Result<Poll<Result<ProvisionEvent, ActionError>>, ActionError> {
        let fit = input.fit;
        if fit.safe_slots < deficit {
            if let Some(ended) = self.end_session(cx) {
                return Ok(ended);
            }
            let item = Arc::from(format!(
                "inventory capacity needs {deficit} additional safe slots"
            ));
            self.set_status(
                ProvisionPhase::Blocked,
                Some(Arc::clone(&item)),
                deficit,
                fit.safe_slots,
                None,
                bank_known(cx),
            );
            return Ok(Poll::Ready(Ok(ProvisionEvent::Blocked { item })));
        }
        let slots = u8::try_from(deficit).map_err(|_| {
            ActionError::Unavailable(Arc::from("inventory capacity deficit overflow"))
        })?;
        let status = deficit_status(needs, fit.active_need);
        let keep = deficit_keep(cx, plan, input);
        let extra_keep = input
            .survival
            .and_then(|target| target.food.as_ref())
            .map(|(item, _)| item.id);
        self.start_bank(
            cx,
            plan,
            BankAction::DepositCapacity {
                keep,
                extra_keep,
                slots,
            },
            BankStatusReceipt {
                phase: ProvisionPhase::Spillover,
                item: status.map(|need| Arc::clone(&need.item)),
                need: status.map_or(deficit, |need| need.need),
                pack: status.map_or(ops::occupied(fit.inventory), |need| need.pack),
                bank: status.and_then(|need| need.bank),
            },
        );
        if survival_only {
            self.require_survival_return(cx, input.return_to);
        }
        Ok(Poll::Pending)
    }

    /// Withdraws the planned items from the bank in one trip.
    fn dispatch_withdrawals(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        needs: &mut Planner<'_>,
        return_to: Option<WorldTile>,
        survival_only: bool,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let first = needs
            .first_withdrawal()
            .expect("withdrawal has a detail")
            .clone();
        let withdrawals = needs.take_withdrawals();
        self.start_bank(
            cx,
            plan,
            BankAction::WithdrawTo { withdrawals },
            BankStatusReceipt {
                phase: ProvisionPhase::Withdrawing,
                item: Some(Arc::clone(&first.item)),
                need: first.need,
                pack: first.pack,
                bank: first.bank,
            },
        );
        if survival_only {
            self.require_survival_return(cx, return_to);
        }
        Poll::Pending
    }

    /// Starts the active recipe as one acquisition pass, when one is due.
    fn dispatch_recipe(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        input: &PrepareDispatchInput<'_>,
    ) -> Result<Option<Poll<Result<ProvisionEvent, ActionError>>>, ActionError> {
        let (Some(recipe_need), Some(recipe)) = (input.recipe_need, input.fit.active_recipe) else {
            return Ok(None);
        };
        if let Some(ended) = self.end_session(cx) {
            return Ok(Some(ended));
        }
        let acquire = AcquirePlan {
            recipe: Arc::clone(&recipe_need.recipe),
            steps: Arc::clone(&recipe.steps),
            goal: None,
            max_restarts: Some(0),
        };
        let run = acquire.begin(cx)?;
        self.acquire_run = Some(run);
        self.set_status(
            ProvisionPhase::Acquiring,
            Some(Arc::clone(&recipe_need.need.item)),
            recipe_need.need.need,
            recipe_need.need.pack,
            recipe_need.need.bank,
            true,
        );
        Ok(Some(Poll::Pending))
    }

    fn dispatch_dag(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        needs: &mut Planner<'_>,
    ) -> Result<Option<Poll<Result<ProvisionEvent, ActionError>>>, ActionError> {
        let Some((detail, planned)) = needs.take_dag() else {
            return Ok(None);
        };
        if let Some(ended) = self.end_session(cx) {
            return Ok(Some(ended));
        }
        let need = crate::acquire::Need {
            item: detail.id,
            name: Arc::clone(&detail.item),
            target: detail.need,
            minimum: detail.need,
            presence: crate::acquire::Presence::Carried,
            kind: crate::acquire::NeedKind::Required,
            sources: crate::acquire::SourceSet::SELF_SUFFICIENT,
            alternatives: Arc::from([]),
            fetch: crate::acquire::FetchOptions::default(),
        };
        let request = crate::acquire::AcquireRequest {
            needs: Arc::from([need]),
            deposit: None,
            bank: crate::acquire::BankChoice {
                bank: plan.bank,
                explicit: None,
                required: plan.bank_required,
            },
            stage: crate::acquire::BankStage::Planned,
            partial_ok: false,
            close: crate::acquire::CloseBank::Close,
            vendor: crate::acquire::VendorChoice::Nearest,
            coins: crate::acquire::CoinPolicy::ForPurchase {
                sources: crate::acquire::SourceSet::PACK | crate::acquire::SourceSet::BANK,
            },
            walk: crate::native::WalkOptions::default(),
            required_after: cx.required_after,
        };
        let mut acquire_plan = crate::acquire::AcquirePlan::empty();
        acquire_plan.dag = Some(planned);
        self.bank_run = Some(Box::new(crate::acquire::run::AcquireRun::new(
            request,
            acquire_plan,
            cx.banks,
            &cx.tick.cx,
        )));
        self.attempts = self.attempts.saturating_add(1);
        self.set_status(
            ProvisionPhase::Acquiring,
            Some(Arc::clone(&detail.item)),
            detail.need,
            detail.pack,
            detail.bank,
            true,
        );
        Ok(Some(Poll::Pending))
    }
}

fn format_blocked_item(
    missing: &NeedObservation,
    reason: Option<&crate::acquire::BlockReason>,
) -> Arc<str> {
    use crate::acquire::BlockReason;
    match reason {
        Some(BlockReason::MissingSkill {
            skill,
            have,
            need,
            step_item,
        }) => Arc::from(format!(
            "{} x{} (missing-skill: need {skill} {need}, have {have} for {step_item})",
            missing.item, missing.need
        )),
        Some(BlockReason::MissingQuest { quest, step_item }) => Arc::from(format!(
            "{} x{} (missing-quest: complete {quest} for {step_item})",
            missing.item, missing.need
        )),
        Some(BlockReason::MembersOnlyItem { step_item }) => Arc::from(format!(
            "{} x{} (members-only-item: {step_item} requires a members world)",
            missing.item, missing.need
        )),
        Some(BlockReason::WildernessDisabled { step_item }) => Arc::from(format!(
            "{} x{} (wilderness-disabled: {step_item} requires Allow wilderness)",
            missing.item, missing.need
        )),
        Some(BlockReason::TooFewCoins {
            needed,
            held,
            banked,
        }) => Arc::from(format!(
            "{} x{} (too-few-coins: need {needed} gp, held {held}, banked {banked})",
            missing.item, missing.need
        )),
        Some(BlockReason::NoSpace { slots_needed }) => Arc::from(format!(
            "{} x{} (no-space: free {slots_needed} pack slots)",
            missing.item, missing.need
        )),
        _ => Arc::from(format!("{} x{}", missing.item, missing.need)),
    }
}

/// Every planned withdrawal is the survival food, so the trip serves survival only.
fn food_only_withdrawals(input: &PrepareDispatchInput<'_>, needs: &Planner<'_>) -> bool {
    let Some((item, _)) = input.survival.and_then(|target| target.food.as_ref()) else {
        return false;
    };
    needs.withdrawal_count() > 0
        && needs
            .withdrawals()
            .all(|withdrawal| withdrawal.id == item.id)
}

/// The slots the next action must have free: the planned withdrawals, or the
/// immediate plan, plus any incoming recipe capacity.
fn required_slots(
    cx: &mut StepContext<'_, '_>,
    plan: &CompiledProvisioning,
    needs: &Planner<'_>,
    input: &PrepareDispatchInput<'_>,
) -> i32 {
    let fit = input.fit;
    let mut required = if plan.owns_inventory && needs.withdrawal_count() > 0 {
        planned_survival_slots(plan, needs, fit.inventory, fit.current, None, None)
    } else {
        planned_required_slots(plan, needs, fit.inventory, None, None)
    };
    if required.saturating_sub(fit.capacity) > fit.safe_slots {
        required = immediate_slots(plan, needs, fit.inventory);
    }
    if fit.active_need.is_none() {
        if let Some(incoming) = fit.incoming {
            let immediate = immediate_slots(plan, needs, fit.inventory);
            required = required.max(incoming.required_slots(cx, fit.inventory, immediate, |id| {
                withdrawal_target(needs, fit.inventory, id)
            }));
        }
    }
    if needs.withdrawal_count() == 0 {
        if let Some((detail, planned)) = needs.dag() {
            let held_target_slots = fit
                .inventory
                .iter()
                .filter(|row| row.count > 0 && row.def.id == detail.id)
                .count() as i32;
            let dag_slots = ops::occupied(fit.inventory)
                .saturating_sub(held_target_slots)
                .saturating_add(i32::from(planned.plan.peak_working_slots));
            required = required.max(dag_slots);
        }
    }
    required
}

/// The count a planned withdrawal raises the held item to, or the held count
/// when no withdrawal is planned for it.
fn withdrawal_target(needs: &Planner<'_>, inventory: &[ItemView], id: i32) -> i32 {
    let held = ops::count_id(inventory, id);
    needs
        .withdrawals()
        .find(|row| row.id == id)
        .map_or(held, |row| held.max(row.target))
}

/// Whether the compiled survival plan prices `id` as food.
fn survival_food(plan: &CompiledProvisioning, id: i32) -> bool {
    plan.survival
        .as_ref()
        .is_some_and(|model| model.tables().food(id).is_some())
}

/// The need a capacity deposit serves: the first planned withdrawal, else the active need.
fn deficit_status<'a>(
    needs: &'a Planner<'_>,
    active: Option<&'a RecipeNeed>,
) -> Option<&'a NeedObservation> {
    match needs.first_withdrawal() {
        Some(first) => Some(first),
        None => active.map(|need| &need.need),
    }
}

/// The keep list of a capacity deposit: the Path's reserve, plus held food
/// when survival is due.
fn deficit_keep(
    cx: &StepContext<'_, '_>,
    plan: &CompiledProvisioning,
    input: &PrepareDispatchInput<'_>,
) -> Arc<[i32]> {
    if input.survival.is_none() {
        return Arc::clone(input.spillover_keep);
    }
    crate::quester::compile::inventory::capacity_keep_with_held_foods(
        cx.tick.cx.snapshot().stock(),
        input.spillover_keep,
        |id| survival_food(plan, id),
    )
}
