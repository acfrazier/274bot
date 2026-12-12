//! The phase steps of an acquisition run. Each step settles one `Phase` of the
//! poll loop and says what the loop does next.

use super::*;
use api::game_data::SelectedGameData;
use api::named_banks::{NamedBank, NamedBankFacts};

/// What one phase step leaves for the poll loop.
pub(super) enum Flow {
    /// Run the next step at once: the phase changed without a new tick.
    Again,
    /// The step ended without a stop: the loop checks the tick budget.
    Fall,
    /// The run ends with this outcome.
    Done(AcquireOutcome),
}

type Turn = Poll<Result<Flow, ActionError>>;

/// A refusal or completion of the run, as a step's turn.
fn settled(outcome: Poll<Result<AcquireOutcome, ActionError>>) -> Turn {
    outcome.map(|result| result.map(Flow::Done))
}

impl AcquireRun {
    /// `Phase::Select`: choose the bank for this run.
    pub(super) fn step_select(&mut self, tick: &mut NativeTick<'_>) -> Turn {
        if !tick.cx.may_continue_this_tick() {
            return Poll::Pending;
        }
        let Some(from) = tick.cx.snapshot().here() else {
            let error = if matches!(self.bank_return_to, BankReturnTarget::NotRequired) {
                self.attach_last_access_reason(ActionError::Unavailable(Arc::from(
                    "player position unavailable for bank selection",
                )))
            } else {
                self.no_bank_candidate(Some(Arc::from(BANK_RETURN_POSITION_UNAVAILABLE)))
            };
            return Poll::Ready(Err(error));
        };
        let args = bank::SelectArgs {
            facts: Arc::clone(&self.banks),
            from: from.value,
            preferences: self.bank_preferences,
            options: self.request.walk,
            explicit: self.explicit.clone(),
            allow_air_fallback: false,
            return_to: match self.bank_return_to {
                BankReturnTarget::Required(target) => Some(target),
                BankReturnTarget::NotRequired | BankReturnTarget::Unavailable => None,
            },
        };
        if let Some(avoid) = self.access_recovery.as_ref().and_then(|state| state.avoid) {
            self.active = Active::SelectOther(PrereqSelectOther::begin(
                bank::SelectOtherArgs {
                    select: args,
                    avoid,
                },
                tick.actions,
                &mut tick.cx,
            )?);
        } else {
            self.active = Active::Select(PrereqSelect::begin(args, tick.actions, &mut tick.cx)?);
        }
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Walk`: walk to the selected bank, retrying or taking an
    /// alternate bank when the walk fails.
    pub(super) fn step_walk(&mut self, tick: &mut NativeTick<'_>) -> Turn {
        let target = self.target.ok_or(ActionError::Stale)?;
        let alternatives = usize::from(self.access_recovery.is_some() && self.explicit.is_none());
        let retry = self
            .walk_retry
            .get_or_insert_with(|| Box::new(WalkRecovery::new(alternatives)));
        let attempt = std::task::ready!(retry.next(WalkRecoveryFrame::new(&tick.cx)))
            .map_err(WalkRecoveryFailure::into_action_error)?;
        if let WalkAttempt::Alternative(_) = attempt {
            let avoid = candidate_index(self.bank, &self.banks);
            let state = self
                .access_recovery
                .as_mut()
                .expect("alternate bank requires selection");
            if !state.alternative_selected {
                state.avoid = avoid;
                if state.avoid.is_some() {
                    self.phase = Phase::Select;
                } else {
                    retry.alternatives_exhausted();
                }
                return Poll::Ready(Ok(Flow::Again));
            }
        }
        if matches!(attempt, WalkAttempt::Initial | WalkAttempt::Alternative(_))
            && at_target(tick, target)
        {
            self.finish_walk_arrival();
            self.phase = Phase::Open;
            return Poll::Ready(Ok(Flow::Again));
        }
        if !tick.cx.may_continue_this_tick() {
            return Poll::Pending;
        }
        let handle = match begin_bank_walk(&self.request, target, attempt, tick) {
            Ok(handle) => handle,
            Err(ActionError::BudgetExhausted) => return Poll::Pending,
            Err(error) => {
                return Poll::Ready(Err(self.attach_last_access_reason(error)));
            }
        };
        retry.submitted(attempt, WalkRecoveryFrame::new(&tick.cx), None);
        self.active = Active::Walk(handle);
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Open`: begin one bank open attempt.
    pub(super) fn step_open(&mut self, tick: &mut NativeTick<'_>, gate: OpenGate) -> Turn {
        if gate == OpenGate::Hold || !tick.cx.may_continue_this_tick() {
            return Poll::Pending;
        }
        if self.open_attempts == MAX_OPEN_ATTEMPTS {
            let message = match self
                .access_recovery
                .as_ref()
                .and_then(|state| state.last_reason.as_deref())
            {
                Some(reason) => Arc::from(format!(
                    "bank-unavailable: bank did not open after {MAX_OPEN_ATTEMPTS} attempts; last reason: {reason}"
                )),
                None => Arc::from(format!(
                    "bank-unavailable: bank did not open after {MAX_OPEN_ATTEMPTS} attempts"
                )),
            };
            return Poll::Ready(Err(ActionError::Failed(message)));
        }
        let Some(access) = &self.access else {
            return Poll::Ready(Err(ActionError::Unavailable(Arc::from(
                "selected bank has no access stand",
            ))));
        };
        let handle = tick.actions.begin::<bank::Open>(
            bank::OpenArgs {
                access: Arc::clone(access),
            },
            &mut tick.cx,
        )?;
        self.open_attempts += 1;
        self.active = Active::Open(handle);
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Deposit`: start the deposit of the request's products or of
    /// the capacity it asks for.
    pub(super) fn step_deposit(&mut self, tick: &mut NativeTick<'_>) -> Turn {
        if self.deposit_done || self.request.deposit.is_none() {
            self.phase = self.after_deposit();
            return Poll::Ready(Ok(Flow::Again));
        }
        if !tick.cx.may_continue_this_tick() {
            return Poll::Pending;
        }
        let selected = api::game_data::for_revision(tick.cx.revision())
            .map_err(|error| ActionError::Unavailable(Arc::from(error.to_string())))?;
        self.begin_deposit(tick, &selected)?;
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Replan`: install the replanned work, or stop when it is
    /// satisfied or blocked.
    pub(super) fn step_replan(&mut self, tick: &mut NativeTick<'_>) -> Turn {
        match self.replan(tick, CountMode::LiveBank)? {
            AcquireVerdict::Satisfied => {
                self.clear_work();
            }
            AcquireVerdict::Plan(plan) => {
                self.install(plan);
            }
            AcquireVerdict::Blocked(block) => return settled(self.refuse(block)),
        }
        self.phase = Phase::Actions;
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Actions`: begin the next bank action of the plan.
    pub(super) fn step_actions(&mut self, tick: &mut NativeTick<'_>) -> Turn {
        let Some(action) = self.action() else {
            self.phase = Phase::Close;
            return Poll::Ready(Ok(Flow::Again));
        };
        if !tick.cx.may_continue_this_tick() {
            return Poll::Pending;
        }
        let before = withdrawn_count(&action, &tick.cx.snapshot().stock());
        let handle = tick.actions.begin::<BankMachine>(
            BankRequest {
                bank: self.bank,
                action,
                partial_ok: self.request.partial_ok,
                access: self.access.clone(),
            },
            &mut tick.cx,
        )?;
        self.withdrawal_before = before;
        self.active = Active::Machine(handle);
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Close`: close the bank when the run asked for it.
    pub(super) fn step_close(&mut self, tick: &mut NativeTick<'_>) -> Turn {
        if (self.request.close == CloseBank::LeaveOpen
            && self.purchases.is_none()
            && self.dag.is_none())
            || !bank_open(&tick.cx)
        {
            self.phase = Phase::Shop;
            return Poll::Ready(Ok(Flow::Again));
        }
        if !tick.cx.may_continue_this_tick() {
            return Poll::Pending;
        }
        if self.close_attempts == MAX_CLOSE_ATTEMPTS {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "bank-close-failed: bank did not close after 3 attempts",
            ))));
        }
        let handle = tick.actions.begin::<bank::Close>((), &mut tick.cx)?;
        self.close_attempts += 1;
        self.active = Active::Close(handle);
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Shop`: run the shop purchase of the current need.
    pub(super) fn step_shop(&mut self, tick: &mut NativeTick<'_>, gate: OpenGate) -> Turn {
        let Some(purchase) = self
            .purchases
            .as_deref()
            .and_then(|purchases| purchases.get(usize::from(self.purchase_index)))
            .copied()
        else {
            self.shop = None;
            self.phase = Phase::Dag;
            return Poll::Ready(Ok(Flow::Again));
        };
        if self.shop.is_none() {
            if !plan::tiered_shop_need(&self.request.needs[usize::from(purchase.need)])
                && tick
                    .cx
                    .snapshot()
                    .stock()
                    .held(purchase.item)
                    .is_some_and(|held| held >= purchase.target)
            {
                self.purchase_index += 1;
                return Poll::Ready(Ok(Flow::Again));
            }
            self.shop = Some(Box::new(super::super::shop_run::ShopRun::new(
                &self.request,
                purchase,
                &tick.cx,
            )?));
        }
        match self
            .shop
            .as_mut()
            .expect("active purchase")
            .poll(&self.request, tick, gate)
        {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            Poll::Ready(Ok(super::super::shop_run::Outcome::Complete {
                bought,
                short,
                wear,
            })) => {
                self.settle_purchase_complete(purchase.need, bought, short, wear)?;
            }
            Poll::Ready(Ok(super::super::shop_run::Outcome::Blocked(mut block))) => {
                block.looked.short_of_target += self.short_of_target;
                return settled(self.refuse(block));
            }
        }
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Dag`: execute the bounded recipe-DAG steps of the plan.
    pub(super) fn step_dag(&mut self, tick: &mut NativeTick<'_>, gate: OpenGate) -> Turn {
        let Some(dag) = self.dag.as_mut() else {
            self.phase = Phase::Wear;
            return Poll::Ready(Ok(Flow::Again));
        };
        match dag.poll(&self.request, tick, gate) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(receipt)) => {
                self.bought = self.bought.saturating_add(receipt.bought);
                self.deposited = self.deposited.saturating_add(receipt.deposited);
                self.withdrew_any |= receipt.withdrew_any;
                self.dag = None;
                self.phase = Phase::Wear;
                Poll::Ready(Ok(Flow::Fall))
            }
        }
    }

    /// `Phase::Wear`: wield or wear the tool of the next wear step.
    pub(super) fn step_wear(&mut self, tick: &mut NativeTick<'_>) -> Turn {
        let step = self
            .wears
            .as_deref()
            .and_then(|steps| steps.get(usize::from(self.wear_index)))
            .copied();
        let id = match step {
            Some(WearStep::Ready(id)) => id,
            Some(WearStep::Skip) => {
                self.wear_index += 1;
                return Poll::Ready(Ok(Flow::Again));
            }
            Some(WearStep::PendingPurchase(_)) => {
                return Poll::Ready(Err(ActionError::Stale));
            }
            None => {
                self.phase = Phase::Child;
                return Poll::Ready(Ok(Flow::Again));
            }
        };
        if tick
            .cx
            .snapshot()
            .stock()
            .worn(id)
            .is_some_and(|count| count > 0)
        {
            self.wear_index += 1;
            return Poll::Ready(Ok(Flow::Again));
        }
        std::task::ready!(self.begin_equip(tick, id))?;
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Child`: stop for the child run that the plan needs, or move on.
    pub(super) fn step_child(&mut self) -> Turn {
        if let Some(need) = self.child {
            return Poll::Ready(Ok(Flow::Done(AcquireOutcome::ChildDue { need })));
        }
        self.phase = Phase::Done;
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Resume`: replan after the child run returned.
    pub(super) fn step_resume(&mut self, tick: &mut NativeTick<'_>) -> Turn {
        let mode = if bank_open(&tick.cx) {
            CountMode::LiveBank
        } else {
            CountMode::Remembered
        };
        match self.replan(tick, mode)? {
            AcquireVerdict::Satisfied => {
                self.clear_work();
                self.phase = Phase::Close;
            }
            AcquireVerdict::Plan(plan) => {
                let bank_work = self.install(plan);
                self.start_stage(bank_work, &tick.cx);
            }
            AcquireVerdict::Blocked(block) => return settled(self.refuse(block)),
        }
        Poll::Ready(Ok(Flow::Fall))
    }

    /// `Phase::Done`: the run's receipt.
    pub(super) fn step_done(&mut self, tick: &NativeTick<'_>) -> Turn {
        Poll::Ready(Ok(Flow::Done(AcquireOutcome::Done(AcquireReceipt {
            complete: self.complete,
            withdrew_any: self.withdrew_any,
            deposited: self.deposited,
            kept_unbankable: self.kept_unbankable,
            bank_open: bank_open(&tick.cx),
            bought: self.bought,
            last_bank: self.last_bank.take(),
        }))))
    }

    /// Begin the deposit the request names: its listed products, or the
    /// capacity it asks to free.
    fn begin_deposit(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &SelectedGameData,
    ) -> Result<(), ActionError> {
        match self.request.deposit.as_ref().expect("checked deposit") {
            DepositSpec::Ids { products, keep } => {
                if let Some(rows) = tick.cx.snapshot().inventory() {
                    for row in rows.value.iter() {
                        if row.count > 0
                            && keep.iter().any(|rule| rule.id() == row.def.id)
                            && super::super::unbankable_index(selected, row).is_some()
                        {
                            self.kept_unbankable = true;
                        }
                    }
                }
                let handle = tick.actions.begin::<bank::Deposit>(
                    bank::DepositArgs {
                        products: Arc::clone(products),
                        keep: Arc::clone(keep),
                        access: self.access.clone(),
                    },
                    &mut tick.cx,
                )?;
                self.active = Active::Deposit(handle);
            }
            DepositSpec::Capacity { keep, slots } => {
                let handle = tick.actions.begin::<BankMachine>(
                    BankRequest {
                        bank: self.bank,
                        action: BankAction::DepositCapacity {
                            keep: Arc::clone(keep),
                            extra_keep: None,
                            slots: *slots,
                        },
                        partial_ok: false,
                        access: self.access.clone(),
                    },
                    &mut tick.cx,
                )?;
                self.active = Active::Machine(handle);
            }
        }
        Ok(())
    }

    /// Equip the tool of the wear step, when it is not already worn.
    fn begin_equip(&mut self, tick: &mut NativeTick<'_>, id: i32) -> Poll<Result<(), ActionError>> {
        if !tick.cx.may_continue_this_tick() {
            return Poll::Pending;
        }
        let snapshot = tick.cx.snapshot();
        let Some(rows) = snapshot.inventory() else {
            return Poll::Pending;
        };
        let row = rows
            .value
            .iter()
            .find(|row| row.def.id == id && row.count > 0)
            .ok_or_else(|| {
                ActionError::Failed(Arc::from(
                    "tool-missing: the selected tool left the inventory",
                ))
            })?;
        let name = row.def.name.as_deref().ok_or_else(|| {
            ActionError::Failed(Arc::from(
                "tool-missing: the selected tool has no observed name",
            ))
        })?;
        let action = row
            .actions
            .iter()
            .flatten()
            .find(|action| {
                action.eq_ignore_ascii_case("Wield") || action.eq_ignore_ascii_case("Wear")
            })
            .ok_or_else(|| {
                ActionError::Failed(Arc::from(
                    "tool-unusable: the selected tool has no observed equip action",
                ))
            })?;
        let handle = tick.actions.begin::<OneOp>(
            OneOpArgs::wear(Arc::from(name), id, row.slot, action),
            &mut tick.cx,
        )?;
        self.active = Active::Wear(handle);
        Poll::Ready(Ok(()))
    }

    /// The completed shop purchase of one need: its count, shortfall and wear.
    fn settle_purchase_complete(
        &mut self,
        need: u8,
        bought: u32,
        short: bool,
        wear: Option<i32>,
    ) -> Result<(), ActionError> {
        self.bought = self
            .bought
            .checked_add(bought)
            .ok_or_else(|| ActionError::Failed(Arc::from("observed purchase count exceeds u32")))?;
        self.complete &= !short;
        self.short_of_target += u8::from(short);
        self.settle_shop_wear(need, wear);
        self.shop = None;
        self.purchase_index += 1;
        Ok(())
    }
}

/// Begin the walk to the bank. A retry refreshes the evidence stamp the walk
/// requires.
fn begin_bank_walk(
    request: &AcquireRequest,
    target: WorldTile,
    attempt: WalkAttempt,
    tick: &mut NativeTick<'_>,
) -> Result<PrereqWalk, ActionError> {
    let required_after = if attempt != WalkAttempt::Initial {
        tick.cx.evidence()
    } else {
        request.required_after
    };
    PrereqWalk::begin(
        WalkRequest {
            dialogue_prefer: None,
            target,
            candidate_goals: None,
            loc_id: None,
            radius: 0,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            options: request.walk,
            required_after,
            evidence: None,
            cross: Box::default(),
            avoid: Box::new([]),
            protect: false,
            food_guard: false,
            cure_guard: false,
            allow: Default::default(),
        },
        tick.actions,
        &mut tick.cx,
    )
}

/// Whether the player stands on the walk's target tile.
fn at_target(tick: &NativeTick<'_>, target: WorldTile) -> bool {
    tick.cx
        .snapshot()
        .here()
        .is_some_and(|here| here.value == target)
}

/// The stage a run reports for its settling phases.
pub(super) fn tail_stage(phase: Phase) -> &'static str {
    match phase {
        Phase::Close => "Close",
        Phase::Shop => "Shop",
        Phase::Dag => "Dag",
        Phase::Wear => "Wear",
        Phase::Child => "Child",
        _ => "Done",
    }
}

/// The index of the current bank among the candidate banks: the one a retry
/// avoids.
fn candidate_index(bank: Option<NamedBank>, banks: &NamedBankFacts) -> Option<u16> {
    let bank = bank?;
    let index = banks
        .banks()
        .iter()
        .position(|candidate| candidate.tile == bank.tile)?;
    u16::try_from(index).ok()
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
