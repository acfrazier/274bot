use super::*;
use crate::acquire::run::AcquireRun;
use crate::acquire::{
    AcquirePlan, AcquireRequest, AcquireVerdict, BankChoice, BankStage, CloseBank, CoinPolicy,
    DepositSpec, Need, SourceSet, VendorChoice,
};
use crate::gatherer::supply;
use crate::gatherer::supply::SupplyPlan;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::{ItemView, StatView};
use std::sync::Arc;

impl Gatherer {
    pub(super) fn start_trip(&mut self, step: TripStep) {
        self.capture_live_timing();
        self.parked_cycle = None;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach clear reason=bank-trip target={:?}",
            self.target
                .as_ref()
                .map(|target| (target.entity, target.tile)),
        );
        self.target = None;
        self.wait_until = None;
        self.scratch.needs = None;
        self.scratch.kept_unbankable = false;
        self.scratch.withdrew_supplies = false;
        self.scratch.session_restarts = 0;
        self.scratch.fresh_access = false;
        self.scratch.trip_reason = None;
        self.reset_walk_retry();
        self.advance_trip(step);
        self.set_event("bank trip due");
    }

    pub(super) fn acquire_request(
        &self,
        needs: Arc<[Need]>,
        deposit: Option<DepositSpec>,
        close: CloseBank,
        cx: &crate::native::ActionContext<'_>,
    ) -> AcquireRequest {
        AcquireRequest {
            needs,
            deposit,
            bank: BankChoice {
                bank: None,
                explicit: (!self.settings().bank.eq_ignore_ascii_case("Nearest"))
                    .then(|| Arc::from(self.settings().bank.as_str())),
                required: false,
            },
            stage: BankStage::Planned,
            partial_ok: true,
            close,
            vendor: if self.settings().buy_tools {
                VendorChoice::Nearest
            } else {
                VendorChoice::None
            },
            coins: if self.settings().buy_tools {
                CoinPolicy::ForPurchase {
                    sources: SourceSet::PACK | SourceSet::BANK,
                }
            } else {
                CoinPolicy::None
            },
            walk: WalkOptions::default(),
            required_after: cx.evidence(),
        }
    }

    /// A new session inside a bank trip is information, not a failure
    /// (AGENTS.md: a walk failure is never terminal until its bounded
    /// retries are spent). The old session's acquisition is gone with its
    /// walk, modal and item table, and the reasons it recorded say nothing
    /// about the new session. The trip's acquisition starts again from the
    /// observed position, against the new session's inventory and bank table;
    /// its needs are held targets, so work the old session half applied is
    /// not repeated. Bounded by [`MAX_TRIP_SESSION_RESTARTS`]; once spent, the
    /// failure keeps the last reason the trip recorded.
    pub(super) fn restart_trip_after_session(&mut self, session: u64) {
        let step = self.trip;
        if !matches!(step, TripStep::Deposit | TripStep::Supply { .. }) {
            return;
        }
        if self.scratch.session_restarts >= MAX_TRIP_SESSION_RESTARTS {
            let reason = self
                .scratch
                .trip_reason
                .as_deref()
                .unwrap_or("none recorded");
            self.fail(
                "bank-unavailable",
                format!(
                    "bank-unavailable: the session changed again at {step:?} after \
                     {MAX_TRIP_SESSION_RESTARTS} restarts of the bank trip; last reason: {reason}"
                ),
            );
            return;
        }
        self.scratch.session_restarts += 1;
        self.scratch.fresh_access = true;
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "gatherer-bank-trip-restart session={session} step={step:?} attempt={}/{MAX_TRIP_SESSION_RESTARTS}",
            self.scratch.session_restarts,
        );
        self.target = None;
        self.wait_until = None;
        self.scratch.kept_unbankable = false;
        self.set_event("session changed; restarting bank trip");
    }

    pub(super) fn deposit_spec(&mut self, inventory: &[ItemView]) -> DepositSpec {
        for item in inventory.iter().filter(|item| item.count > 0) {
            let Some(index) = crate::acquire::unbankable_index(&self.prepared.selected, item)
            else {
                continue;
            };
            let mask = 1_u8 << index;
            if self.unbankable_logged & mask == 0 {
                self.unbankable_logged |= mask;
                api::host_log!(
                    api::hostlog::Category::BankOp,
                    api::hostlog::Level::Info,
                    "Gatherer keeps {} (id={}): engine content forbids banking this item",
                    item.def.name.as_deref().unwrap_or("unnamed item"),
                    item.def.id,
                );
            }
        }
        let mut keep = supply::protected_ids(&self.prepared, self.tool.id);
        keep.keep_unbankable(&self.prepared.selected, inventory);
        let spare_active_tool = crate::bank::ops::count_id(inventory, self.tool.id) > 1;
        let spare_fruit = self
            .prepared
            .selected
            .item_by_alias(crate::survival::cure::STRANGE_FRUIT_ALIAS)
            .and_then(|fruit| {
                (crate::bank::ops::count_id(inventory, fruit.id) > 0
                    && !keep.as_slice().contains(&fruit.id))
                .then_some(fruit.id)
            });
        let mut keep_rule_capacity = keep.as_slice().len();
        if spare_active_tool {
            keep_rule_capacity += 1;
        }
        if spare_fruit.is_some() {
            keep_rule_capacity += 1;
        }
        let mut keep_rules = Vec::with_capacity(keep_rule_capacity);
        keep_rules.extend(
            keep.as_slice()
                .iter()
                .copied()
                .map(crate::bank::ops::KeepRule::All),
        );
        if spare_active_tool {
            keep_rules.push(crate::bank::ops::KeepRule::BestEffortAtLeast {
                id: self.tool.id,
                count: 1,
            });
        }
        if let Some(fruit_id) = spare_fruit {
            keep_rules.push(crate::bank::ops::KeepRule::BestEffortAtLeast {
                id: fruit_id,
                count: 1,
            });
        }
        DepositSpec::Ids {
            products: supply::bank_deposit_ids(&self.prepared, self.tool.id, inventory),
            keep: Arc::from(keep_rules),
        }
    }

    /// A known shortage refuses before a trip; hints earn the core's scan.
    /// A known shortage refuses before a trip; hints earn the core's scan.
    pub(super) fn admit_supply(&mut self, cx: &crate::native::ActionContext<'_>) -> bool {
        let snapshot = cx.snapshot();
        let Some(stats) = snapshot.stats() else {
            return false;
        };
        if !SupplyPlan::due(&self.prepared, stats.value, snapshot.stock()) {
            return false;
        }
        let needs = match SupplyPlan::build_with_members(
            &self.prepared,
            stats.value,
            snapshot.stock(),
            snapshot.world().map(|world| world.value.members),
        ) {
            Ok(needs) => needs,
            Err(error) => {
                self.action_failure(error);
                return true;
            }
        };
        let mut request = self.acquire_request(needs, None, CloseBank::Close, cx);
        match self.admit_verdict(&mut request, stats.value, cx) {
            Ok(AcquireVerdict::Satisfied) => false,
            Ok(AcquireVerdict::Plan(plan)) => {
                self.start_supply_plan(request, plan, cx);
                true
            }
            Ok(AcquireVerdict::Blocked(block)) => {
                self.park_supply(request, block, cx.evidence().tick);
                true
            }
            Err(error) => {
                self.action_failure(error);
                true
            }
        }
    }

    /// The bank-trip verdict, rebuilding the needs once when the first plan
    /// would scan or withdraw.
    fn admit_verdict(
        &mut self,
        request: &mut AcquireRequest,
        stats: &[StatView],
        cx: &crate::native::ActionContext<'_>,
    ) -> Result<AcquireVerdict, ActionError> {
        let plan = match crate::acquire::run::plan_current(request, cx) {
            Ok(AcquireVerdict::Plan(plan)) if plan.scan || plan.withdrawal_count > 0 => plan,
            verdict => return verdict,
        };
        let needs = SupplyPlan::build_for_bank_trip(
            &self.prepared,
            stats,
            cx.snapshot().stock(),
            cx.snapshot().world().map(|world| world.value.members),
        )?;
        if needs.len() > request.needs.len() {
            request.needs = needs;
            crate::acquire::run::plan_current(request, cx)
        } else {
            Ok(AcquireVerdict::Plan(plan))
        }
    }

    pub(super) fn start_supply_plan(
        &mut self,
        mut request: AcquireRequest,
        plan: AcquirePlan,
        cx: &crate::native::ActionContext<'_>,
    ) {
        let bank_work = plan.scan || plan.withdrawal_count > 0;
        let continuing_return = self.trip == TripStep::Validate
            || matches!(
                self.trip,
                TripStep::Supply {
                    return_to_work: true,
                    ..
                }
            );
        if bank_work {
            if let Some(inventory) = cx.snapshot().inventory() {
                request.deposit = Some(self.deposit_spec(inventory.value));
            }
        }
        let step = TripStep::Supply {
            return_to_work: bank_work || plan.purchase_count > 0 || continuing_return,
            deposit_products: bank_work,
        };
        if continuing_return {
            self.advance_trip(step);
        } else {
            self.start_trip(step);
        }
        self.scratch.needs = Some(Arc::clone(&request.needs));
        self.active = Active::Acquire(Box::new(
            AcquireRun::new(request, plan, &self.prepared.banks, cx).with_access_recovery(),
        ));
    }

    pub(super) fn start_dispose(&mut self, tick: &mut NativeTick<'_>) {
        if self.settings().disposition.eq_ignore_ascii_case("Bank") {
            self.start_trip(TripStep::Deposit);
        } else {
            self.start_drop(tick, true);
        }
    }

    pub(super) fn begin_trip(&mut self, tick: &mut NativeTick<'_>) {
        if matches!(self.active, Active::Acquire(_) | Active::ParkClose(_)) {
            self.poll_active(tick);
            return;
        }
        match self.trip {
            TripStep::Idle => {}
            TripStep::Deposit => self.begin_deposit_trip(tick),
            TripStep::Supply {
                deposit_products, ..
            } => self.begin_supply_trip(deposit_products, tick),
            TripStep::Validate => self.validate_trip(tick),
            TripStep::Return => self.return_to_resources(tick),
        }
    }

    fn begin_deposit_trip(&mut self, tick: &mut NativeTick<'_>) {
        let snapshot = tick.cx.snapshot();
        let Some(inventory) = snapshot.inventory() else {
            return;
        };
        let deposit = self.deposit_spec(inventory.value);
        let request =
            self.acquire_request(Arc::from([]), Some(deposit), CloseBank::LeaveOpen, &tick.cx);
        self.begin_acquire(request, tick);
    }

    fn begin_supply_trip(&mut self, deposit_products: bool, tick: &mut NativeTick<'_>) {
        if !self.ensure_supply_needs(tick) {
            return;
        }
        let deposit = if deposit_products {
            let Some(deposit) = self.products_deposit(tick) else {
                return;
            };
            Some(deposit)
        } else {
            None
        };
        let request = self.acquire_request(
            Arc::clone(self.scratch.needs.as_ref().expect("admitted supply needs")),
            deposit,
            CloseBank::Close,
            &tick.cx,
        );
        self.begin_acquire(request, tick);
    }

    /// Builds the supply needs of a bank trip that has none yet. False when
    /// the trip cannot start this frame.
    fn ensure_supply_needs(&mut self, tick: &NativeTick<'_>) -> bool {
        if self.scratch.needs.is_some() {
            return true;
        }
        let snapshot = tick.cx.snapshot();
        let Some(stats) = snapshot.stats() else {
            return false;
        };
        match SupplyPlan::build_for_bank_trip(
            &self.prepared,
            stats.value,
            snapshot.stock(),
            snapshot.world().map(|world| world.value.members),
        ) {
            Ok(needs) => {
                self.scratch.needs = Some(needs);
                true
            }
            Err(error) => {
                self.action_failure(error);
                false
            }
        }
    }

    fn products_deposit(&mut self, tick: &NativeTick<'_>) -> Option<DepositSpec> {
        let snapshot = tick.cx.snapshot();
        let inventory = snapshot.inventory()?;
        Some(self.deposit_spec(inventory.value))
    }

    fn validate_trip(&mut self, tick: &mut NativeTick<'_>) {
        // V-resume derives the observed tool after the core's settled
        // Close and Wear steps, before the resource-return boundary.
        if self.needs_validate {
            return;
        }
        if self.scratch.kept_unbankable && tick.cx.snapshot().stock().pack_full() == Some(true) {
            if self.scratch.withdrew_supplies {
                self.fail(
                    "inventory-blocked",
                    "supply withdrawals filled the inventory; no space remains for gathering",
                );
            } else {
                self.deposit_failure(ActionError::BankDeposit(
                    crate::bank::ops::DepositFailure::Unbankable,
                ));
            }
            return;
        }
        self.advance_trip(TripStep::Return);
        self.set_event("returning to work area");
        self.return_to_resources(tick);
    }
    pub(super) fn begin_acquire(&mut self, request: AcquireRequest, tick: &mut NativeTick<'_>) {
        let fresh = self.scratch.fresh_access;
        let planned = if fresh {
            crate::acquire::run::plan_fresh(&request, &tick.cx)
        } else {
            crate::acquire::run::plan_current(&request, &tick.cx)
        };
        let plan = match planned {
            // A chained supply request must close the already-open bank even
            // when no transfer or wear is left to do.
            Ok(AcquireVerdict::Satisfied) => AcquirePlan::empty(),
            Ok(AcquireVerdict::Plan(plan)) => plan,
            Ok(AcquireVerdict::Blocked(block)) => {
                self.park_supply(request, block, tick.cx.evidence().tick);
                return;
            }
            Err(error) => {
                self.action_failure(error);
                return;
            }
        };
        let mut run =
            AcquireRun::new(request, plan, &self.prepared.banks, &tick.cx).with_access_recovery();
        if fresh {
            self.scratch.fresh_access = false;
            run = run.with_fresh_access();
        }
        self.active = Active::Acquire(Box::new(run));
        self.poll_active(tick);
    }
}
