//! One acquisition run over the existing native bank, walk and wear machines.

use super::plan::{self, Counts};
use super::*;
use crate::bank::{self, BankStandAccess, PickKind};
use crate::gatherer::oneop::{OneOp, OneOpArgs};
use crate::native::{
    ActionContext, ActionHandle, NativeActions, NativeTick, WalkAttempt, WalkEnd, WalkRecovery,
    WalkRecoveryFailure, WalkRecoveryFrame, WalkRequest,
};
use crate::native_bank::{BankMachine, BankRequest};
use crate::quester::prereq::reach::{PrereqSelect, PrereqSelectOther};
use crate::quester::prereq::walk::PrereqWalk;
use api::named_banks::{BankPreferences, NamedBankFacts};
use api::selected::RunKey;
use api::snapshot::ItemView;
use api::stock::Stock;
use std::task::Poll;

mod dag_exec;
mod settle;
mod steps;
pub(crate) use self::settle::{bank_open, plan_current, plan_fresh, resolved_current};
use self::settle::{plan_tick, withdrawn_count, CountMode};
use self::steps::Flow;

pub(crate) const MAX_OPEN_ATTEMPTS: u8 = 3;
pub(crate) const MAX_CLOSE_ATTEMPTS: u8 = 3;
pub(crate) const MAX_WEAR_ATTEMPTS: u8 = 4;
const BANK_RETURN_POSITION_UNAVAILABLE: &str =
    "player position unavailable for optional bank return check";
const _: () = assert!(2 * MAX_MEMO <= u8::MAX as usize);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Select,
    Walk,
    Open,
    Deposit,
    Replan,
    Actions,
    Close,
    Shop,
    Dag,
    Wear,
    Child,
    Resume,
    Done,
}

#[derive(Default)]
enum Active {
    #[default]
    None,
    Select(PrereqSelect),
    SelectOther(PrereqSelectOther),
    Walk(PrereqWalk),
    Open(ActionHandle<bank::Open>),
    Deposit(ActionHandle<bank::Deposit>),
    Machine(ActionHandle<BankMachine>),
    Close(ActionHandle<bank::Close>),
    Wear(ActionHandle<OneOp>),
}

/// Gatherer owns bank selection and its one ranked fallback. The walk core
/// owns every request in the episode, including the fallback's access walk.
#[derive(Default)]
struct AccessRecovery {
    avoid: Option<u16>,
    alternative_selected: bool,
    last_reason: Option<Arc<str>>,
}

#[derive(Clone, Copy)]
enum WearStep {
    Ready(i32),
    PendingPurchase(u8),
    Skip,
}

#[derive(Clone, Copy)]
enum BankReturnTarget {
    NotRequired,
    Required(WorldTile),
    Unavailable,
}

const _: () =
    assert!(std::mem::size_of::<BankReturnTarget>() <= std::mem::size_of::<Option<WorldTile>>());

pub struct AcquireRun {
    request: AcquireRequest,
    banks: Arc<NamedBankFacts>,
    bank_preferences: BankPreferences,
    run: RunKey,
    phase: Phase,
    active: Active,
    bank: Option<NamedBank>,
    pick_kind: Option<PickKind>,
    explicit: Option<Arc<str>>,
    required_bank_missing: bool,
    access: Option<Arc<BankStandAccess>>,
    target: Option<WorldTile>,
    walk_retry: Option<Box<WalkRecovery>>,
    bank_return_to: BankReturnTarget,
    withdrawals: Option<Arc<[Withdrawal]>>,
    wears: Option<Box<[WearStep]>>,
    purchases: Option<Arc<[Purchase]>>,
    purchase_index: u8,
    shop: Option<Box<super::shop_run::ShopRun>>,
    dag: Option<Box<dag_exec::DagExecutor>>,
    bought: u32,
    short_of_target: u8,
    child: Option<u8>,
    index: usize,
    wear_index: u8,
    wear_retries: u8,
    open_attempts: u8,
    close_attempts: u8,
    deposit_done: bool,
    cancelled: bool,
    interrupted: bool,
    /// The interrupted transfer ended at its boundary; the owner takes this once.
    interrupt_settled: bool,
    complete: bool,
    withdrew_any: bool,
    withdrawal_before: i64,
    deposited: u32,
    kept_unbankable: bool,
    last_bank: Option<BankReceipt>,
    block: Option<Box<AcquireBlock>>,
    /// The Gatherer's access recovery; absent for owners that bring their own.
    access_recovery: Option<Box<AccessRecovery>>,
}

const _: () = assert!(std::mem::size_of::<AcquireRun>() <= 1088);

impl AcquireRun {
    pub fn new(
        request: AcquireRequest,
        plan: AcquirePlan,
        banks: &Arc<NamedBankFacts>,
        cx: &ActionContext<'_>,
    ) -> Self {
        let wanted_tile = request.bank.bank.map(|wanted| wanted.tile);
        let explicit = match request.bank.explicit.clone() {
            Some(explicit) => Some(explicit),
            None if request.bank.required => {
                wanted_tile.and_then(|tile| resolve_catalog_bank_name(banks, tile))
            }
            None => None,
        };
        let required_bank_missing = request.bank.required && explicit.is_none();
        let block = if let BankStage::Authored(actions) = &request.stage {
            plan::session_shortage(actions, request.partial_ok, &cx.snapshot().stock()).map(
                |message| {
                    Box::new(AcquireBlock {
                        item: Arc::from(""),
                        need: 0,
                        reason: BlockReason::AuthoredShortage,
                        looked: Looked::default(),
                        message,
                    })
                },
            )
        } else {
            None
        };
        let mut run = Self {
            request,
            banks: Arc::clone(banks),
            bank_preferences: cx.bank_preferences,
            run: cx.run(),
            phase: Phase::Done,
            active: Active::None,
            bank: None,
            pick_kind: None,
            explicit,
            required_bank_missing,
            access: None,
            target: None,
            walk_retry: None,
            bank_return_to: BankReturnTarget::NotRequired,
            withdrawals: None,
            wears: None,
            purchases: None,
            purchase_index: 0,
            shop: None,
            dag: None,
            bought: 0,
            short_of_target: 0,
            child: None,
            index: 0,
            wear_index: 0,
            wear_retries: 0,
            open_attempts: 0,
            close_attempts: 0,
            deposit_done: false,
            cancelled: false,
            interrupted: false,
            interrupt_settled: false,
            complete: true,
            withdrew_any: false,
            withdrawal_before: 0,
            deposited: 0,
            kept_unbankable: false,
            last_bank: None,
            block,
            access_recovery: None,
        };
        let bank_work = run.install(plan);
        run.start_stage(bank_work, cx);
        run
    }

    /// Allow Gatherer to select one distinct fallback bank during access recovery.
    pub(crate) fn with_access_recovery(mut self) -> Self {
        self.access_recovery = Some(Box::default());
        self
    }

    /// Start the bank work from a fresh pick and access walk even when a bank
    /// modal is already open: after a session change the old session's page is
    /// stale, and the open that follows must be a real one.
    pub(crate) fn with_fresh_access(mut self) -> Self {
        if self.phase == Phase::Deposit {
            self.phase = Phase::Select;
            self.bank = None;
        }
        self
    }

    /// Optional supplies must not strand the owner away from its current stage.
    pub(crate) fn require_bank_return(&mut self, target: Option<WorldTile>) {
        self.bank_return_to =
            target.map_or(BankReturnTarget::Unavailable, BankReturnTarget::Required);
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Poll<Result<AcquireOutcome, ActionError>> {
        self.run_guard(tick)?;
        self.block_guard()?;
        loop {
            match std::task::ready!(self.step(tick, gate))? {
                Flow::Again => {}
                Flow::Fall => {
                    if !tick.cx.may_continue_this_tick() && !matches!(self.active, Active::None) {
                        return Poll::Pending;
                    }
                }
                Flow::Done(outcome) => return Poll::Ready(Ok(outcome)),
            }
        }
    }

    /// The run and cancellation gates of one poll.
    fn run_guard(&mut self, tick: &mut NativeTick<'_>) -> Result<(), ActionError> {
        if tick.cx.run() != self.run {
            let current = tick.cx.run();
            if current.slot == self.run.slot
                && current.run == self.run.run
                && self.phase == Phase::Walk
            {
                if let Active::Walk(mut walk) = std::mem::take(&mut self.active) {
                    walk.cancel();
                }
                self.run = current;
            } else {
                self.cancel(tick.actions);
                return Err(ActionError::Stale);
            }
        }
        if self.cancelled {
            return Err(ActionError::Cancelled);
        }
        Ok(())
    }

    /// The bank and block refusals that end a run before any step.
    fn block_guard(&mut self) -> Result<(), ActionError> {
        if self.required_bank_missing {
            return Err(ActionError::Unavailable(Arc::from(
                "required bank is not in the bank catalog",
            )));
        }
        if matches!(self.bank_return_to, BankReturnTarget::Unavailable) {
            return Err(self.no_bank_candidate(Some(Arc::from(BANK_RETURN_POSITION_UNAVAILABLE))));
        }
        if let Some(block) = &self.block {
            return Err(block.action_error());
        }
        Ok(())
    }

    /// One phase step, after the active operation has settled.
    fn step(
        &mut self,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Poll<Result<Flow, ActionError>> {
        if !matches!(self.active, Active::None) {
            if gate == OpenGate::Hold && matches!(self.active, Active::Open(_)) {
                return Poll::Pending;
            }
            match self.poll_active(tick) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(())) if self.interrupted && matches!(self.active, Active::None) => {
                    self.interrupted = false;
                    self.interrupt_settled = true;
                    return Poll::Pending;
                }
                Poll::Ready(Ok(())) => {}
            }
        }
        match self.phase {
            Phase::Select
            | Phase::Walk
            | Phase::Open
            | Phase::Deposit
            | Phase::Replan
            | Phase::Actions => self.step_bank_phase(tick, gate),
            Phase::Close
            | Phase::Shop
            | Phase::Dag
            | Phase::Wear
            | Phase::Child
            | Phase::Resume
            | Phase::Done => self.step_settle_phase(tick, gate),
        }
    }

    /// The phases that select, walk, open, deposit, replan and act on the bank.
    fn step_bank_phase(
        &mut self,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Poll<Result<Flow, ActionError>> {
        match self.phase {
            Phase::Select => self.step_select(tick),
            Phase::Walk => self.step_walk(tick),
            Phase::Open => self.step_open(tick, gate),
            Phase::Deposit => self.step_deposit(tick),
            Phase::Replan => self.step_replan(tick),
            Phase::Actions => self.step_actions(tick),
            Phase::Close
            | Phase::Shop
            | Phase::Dag
            | Phase::Wear
            | Phase::Child
            | Phase::Resume
            | Phase::Done => {
                unreachable!("dispatched to the settle phases")
            }
        }
    }

    /// The phases that close, shop, wear, await the child run, resume and finish.
    fn step_settle_phase(
        &mut self,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Poll<Result<Flow, ActionError>> {
        match self.phase {
            Phase::Close => self.step_close(tick),
            Phase::Shop => self.step_shop(tick, gate),
            Phase::Dag => self.step_dag(tick, gate),
            Phase::Wear => self.step_wear(tick),
            Phase::Child => self.step_child(),
            Phase::Resume => self.step_resume(tick),
            Phase::Done => self.step_done(tick),
            Phase::Select
            | Phase::Walk
            | Phase::Open
            | Phase::Deposit
            | Phase::Replan
            | Phase::Actions => {
                unreachable!("dispatched to the bank phases")
            }
        }
    }

    pub fn resume_after_child(&mut self) {
        if !self.cancelled {
            self.phase = Phase::Resume;
        }
    }

    pub fn block(&self) -> Option<&AcquireBlock> {
        self.block.as_deref()
    }

    /// Move a generated refusal and its original request to a parked consumer.
    pub(crate) fn into_blocked(self) -> Option<(AcquireRequest, AcquireBlock)> {
        self.block.map(|block| (self.request, *block))
    }

    /// Borrow the selected location, route kind and stage without another owner.
    pub(crate) fn progress(
        &self,
    ) -> (
        Option<&NamedBank>,
        Option<&WorldTile>,
        &'static str,
        Option<PickKind>,
    ) {
        let stage = match self.phase {
            Phase::Select => "Select",
            Phase::Walk => "Access",
            Phase::Open => "Open",
            Phase::Deposit => "Deposit",
            Phase::Replan | Phase::Resume => "Replan",
            Phase::Actions => "Withdraw",
            Phase::Close | Phase::Shop | Phase::Dag | Phase::Wear | Phase::Child | Phase::Done => {
                steps::tail_stage(self.phase)
            }
        };
        (
            self.bank.as_ref(),
            self.target.as_ref(),
            stage,
            self.pick_kind,
        )
    }

    pub fn cancel(&mut self, actions: &mut NativeActions) {
        match std::mem::take(&mut self.active) {
            Active::None => {}
            Active::Select(mut select) => select.cancel(),
            Active::SelectOther(mut select) => select.cancel(),
            Active::Walk(mut walk) => walk.cancel(),
            Active::Open(handle) => actions.cancel(handle),
            Active::Deposit(handle) => actions.cancel(handle),
            Active::Machine(handle) => actions.cancel(handle),
            Active::Close(handle) => actions.cancel(handle),
            Active::Wear(handle) => actions.cancel(handle),
        }
        self.cancel_tail_work(actions);
        self.phase = Phase::Done;
        self.cancelled = true;
        self.interrupted = false;
    }

    fn cancel_tail_work(&mut self, actions: &mut NativeActions) {
        if let Some(mut shop) = self.shop.take() {
            shop.cancel(actions);
        }
        if let Some(mut dag) = self.dag.take() {
            dag.cancel(actions);
        }
    }

    pub fn transfer_in_flight(&self) -> bool {
        let active_transfer = match &self.active {
            Active::Deposit(handle) => handle
                .inspect(|machine| machine.transfer_in_flight())
                .unwrap_or(false),
            Active::Machine(handle) => handle
                .inspect(|machine| machine.transfer_in_flight())
                .unwrap_or(false),
            _ => false,
        };
        active_transfer
            || self
                .dag
                .as_deref()
                .is_some_and(dag_exec::DagExecutor::transfer_in_flight)
    }

    /// Whether an interrupted transfer has ended at its boundary since the
    /// last call. The owner decides what follows (the survival click).
    pub(crate) fn take_interrupt_settled(&mut self) -> bool {
        std::mem::take(&mut self.interrupt_settled)
    }

    pub fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        if !self.transfer_in_flight() {
            return;
        }
        match &self.active {
            Active::Deposit(handle) => actions.interrupt(handle),
            Active::Machine(handle) => actions.interrupt(handle),
            _ => {
                if !self
                    .dag
                    .as_mut()
                    .is_some_and(|dag| dag.interrupt_transfer(actions))
                {
                    return;
                }
            }
        }
        self.interrupted = true;
    }

    fn install(&mut self, mut plan: AcquirePlan) -> bool {
        self.withdrawals = (plan.withdrawal_count > 0).then(|| {
            plan.withdrawals[..plan.withdrawal_count]
                .iter_mut()
                .filter_map(Option::take)
                .collect::<Vec<_>>()
                .into()
        });
        let pending_wears = plan.purchases[..plan.purchase_count]
            .iter()
            .flatten()
            .filter(|purchase| {
                let need = &self.request.needs[usize::from(purchase.need)];
                plan::tiered_shop_need(need) && need.presence == Presence::Wielded
            });
        let wear_count = plan.wear_count + pending_wears.clone().count();
        self.wears = if wear_count > 0 {
            let mut steps = Vec::with_capacity(wear_count);
            steps.extend(
                plan.wears[..plan.wear_count]
                    .iter()
                    .flatten()
                    .copied()
                    .map(WearStep::Ready),
            );
            steps.extend(pending_wears.map(|purchase| WearStep::PendingPurchase(purchase.need)));
            Some(steps.into_boxed_slice())
        } else {
            None
        };
        self.purchases = take_purchases(&plan);
        self.purchase_index = 0;
        self.shop = None;
        self.install_dag(plan.dag.take());
        self.short_of_target = plan.looked.short_of_target;
        self.child = plan.child;
        self.index = 0;
        self.wear_index = 0;
        plan.authored
            || plan.scan
            || self.withdrawals.is_some()
            || (self.request.deposit.is_some() && !self.deposit_done)
    }

    fn install_dag(&mut self, dag: Option<Arc<PlannedDag>>) {
        self.dag = dag.map(|planned| {
            Box::new(dag_exec::DagExecutor::new(
                &self.request,
                planned,
                &self.banks,
            ))
        });
    }

    fn clear_work(&mut self) {
        self.withdrawals = None;
        self.wears = None;
        self.purchases = None;
        self.purchase_index = 0;
        self.shop = None;
        self.dag = None;
        self.child = None;
        self.index = 0;
        self.wear_index = 0;
    }

    fn settle_shop_wear(&mut self, need: u8, item: Option<i32>) {
        if let Some(steps) = self.wears.as_mut() {
            for step in steps.iter_mut() {
                if matches!(*step, WearStep::PendingPurchase(index) if index == need) {
                    *step = item.map_or(WearStep::Skip, WearStep::Ready);
                    break;
                }
            }
        }
    }

    fn start_stage(&mut self, bank_work: bool, cx: &ActionContext<'_>) {
        if !bank_work {
            self.phase = Phase::Close;
        } else if bank_open(cx) && !self.request.bank.required {
            self.bank = self.request.bank.bank;
            self.phase = Phase::Deposit;
        } else {
            self.phase = Phase::Select;
        }
    }

    fn after_deposit(&self) -> Phase {
        if matches!(self.request.stage, BankStage::Authored(_)) {
            Phase::Actions
        } else {
            Phase::Replan
        }
    }

    fn action(&self) -> Option<BankAction> {
        match &self.request.stage {
            BankStage::Authored(actions) => actions.get(self.index).cloned(),
            BankStage::Planned if self.index == 0 => {
                self.withdrawals
                    .as_ref()
                    .map(|withdrawals| BankAction::WithdrawTo {
                        withdrawals: Arc::clone(withdrawals),
                    })
            }
            BankStage::Planned => None,
        }
    }

    fn replan(
        &self,
        tick: &NativeTick<'_>,
        mode: CountMode,
    ) -> Result<AcquireVerdict, ActionError> {
        plan_tick(&self.request, tick, mode)
    }

    fn refuse(&mut self, block: AcquireBlock) -> Poll<Result<AcquireOutcome, ActionError>> {
        let error = block.action_error();
        self.block = Some(Box::new(block));
        Poll::Ready(Err(error))
    }

    fn finish_walk_arrival(&mut self) {
        self.walk_retry = None;
        if let Some(state) = self.access_recovery.as_mut() {
            **state = AccessRecovery::default();
        }
    }

    fn no_alternate_bank(&mut self) {
        if let Some(state) = self.access_recovery.as_mut() {
            state.avoid = None;
        }
        if let Some(retry) = self.walk_retry.as_mut() {
            retry.alternatives_exhausted();
        }
        self.phase = Phase::Walk;
    }

    /// The pick settled: record the bank, its stand and its access, or end the
    /// run when no bank is eligible.
    fn settle_pick(&mut self, selected: bank::SelectedBank) -> Result<(), ActionError> {
        if selected.kind == PickKind::NoCandidate {
            if self
                .access_recovery
                .as_ref()
                .is_some_and(|state| state.avoid.is_some())
            {
                self.no_alternate_bank();
                return Ok(());
            }
            return Err(self.no_bank_candidate(None));
        }
        let access = selected.access.ok_or_else(|| {
            self.attach_last_access_reason(ActionError::Unavailable(Arc::from(
                "selected bank has no access stand",
            )))
        })?;
        self.bank = Some(
            *self
                .banks
                .banks()
                .get(usize::from(selected.bank_index))
                .ok_or(ActionError::Stale)?,
        );
        self.target = Some(selected.access_tile);
        self.pick_kind = Some(selected.kind);
        self.access = Some(access);
        if let Some(state) = self.access_recovery.as_mut() {
            state.alternative_selected |= state.avoid.take().is_some();
        }
        self.phase = Phase::Walk;
        Ok(())
    }

    /// No bank is eligible. Optional return checks and access recovery keep the
    /// typed refusal detail. Other owners retain their stable terminal outcome.
    fn no_bank_candidate(&mut self, detail: Option<Arc<str>>) -> ActionError {
        self.pick_kind = Some(PickKind::NoCandidate);
        let Some(state) = self.access_recovery.as_ref() else {
            return ActionError::Unavailable(
                if matches!(self.bank_return_to, BankReturnTarget::NotRequired) {
                    Arc::from("no eligible bank")
                } else {
                    detail.unwrap_or_else(|| Arc::from("no eligible bank"))
                },
            );
        };
        let mut message =
            detail.map_or_else(|| String::from("no eligible bank"), |d| d.to_string());
        if let Some(reason) = state.last_reason.as_deref() {
            message.push_str("; last reason: ");
            message.push_str(reason);
        }
        ActionError::Blocked(Arc::from(message))
    }

    /// Only a settled, typed bank-pick refusal permits an optional owner to
    /// continue without a bank. Other acquisition errors remain failures.
    pub(crate) fn bank_unavailable(&self) -> bool {
        self.pick_kind == Some(PickKind::NoCandidate)
    }

    /// The last access-walk failure's reason, kept by the owner across a
    /// session change that cancels this run.
    pub(crate) fn last_access_reason(&self) -> Option<Arc<str>> {
        self.access_recovery
            .as_ref()
            .and_then(|state| state.last_reason.clone())
    }

    fn attach_last_access_reason(&self, error: ActionError) -> ActionError {
        let Some(detail) = self
            .access_recovery
            .as_ref()
            .and_then(|state| state.last_reason.as_ref())
        else {
            return error;
        };
        match error {
            ActionError::Blocked(message) => {
                ActionError::Blocked(Arc::from(format!("{message}; last access walk: {detail}")))
            }
            ActionError::Failed(message) => {
                ActionError::Failed(Arc::from(format!("{message}; last access walk: {detail}")))
            }
            ActionError::Unavailable(message) => ActionError::Unavailable(Arc::from(format!(
                "{message}; last access walk: {detail}"
            ))),
            other => other,
        }
    }
}

fn take_purchases(plan: &AcquirePlan) -> Option<Arc<[Purchase]>> {
    if plan.purchase_count == 0 {
        return None;
    }
    Some(
        (0..plan.purchase_count)
            .map(|index| plan.purchases[index].expect("counted purchase"))
            .collect(),
    )
}

/// Match an authored bank approach tile to its catalog bank: exact tile first,
/// else the unique nearest bank on the same level within the same bank room.
pub(super) fn resolve_catalog_bank_name(
    banks: &NamedBankFacts,
    wanted: WorldTile,
) -> Option<Arc<str>> {
    const ROOM_RADIUS: i32 = 8;
    if let Some(exact) = banks.banks().iter().find(|bank| bank.tile == wanted) {
        return Some(Arc::from(exact.name));
    }
    let mut best: Option<(i32, &str)> = None;
    let mut tied = false;
    for bank in banks.banks() {
        if bank.tile.level != wanted.level {
            continue;
        }
        let dist = (bank.tile.x - wanted.x)
            .abs()
            .max((bank.tile.z - wanted.z).abs());
        if dist > ROOM_RADIUS {
            continue;
        }
        match best {
            None => best = Some((dist, bank.name)),
            Some((best_dist, _)) if dist < best_dist => {
                best = Some((dist, bank.name));
                tied = false;
            }
            Some((best_dist, _)) if dist == best_dist => tied = true,
            Some(_) => {}
        }
    }
    if tied {
        return None;
    }
    best.map(|(_, name)| Arc::from(name))
}
