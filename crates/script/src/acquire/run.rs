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

mod steps;
use steps::Flow;
mod counts;
mod settle;
use counts::LiveCounts;

pub(crate) const MAX_OPEN_ATTEMPTS: u8 = 3;
pub(crate) const MAX_CLOSE_ATTEMPTS: u8 = 3;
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
    // Planned and post-purchase steps share one queue, bounded by 2 * MAX_MEMO.
    wears: Option<Box<[WearStep]>>,
    purchases: Option<Arc<[Purchase]>>,
    // One purchase per need, bounded by MAX_MEMO (64).
    purchase_index: u8,
    shop: Option<Box<super::shop_run::ShopRun>>,
    bought: u32,
    short_of_target: u8,
    child: Option<u8>,
    index: usize,
    wear_index: u8,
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
            None if request.bank.required => banks
                .banks()
                .iter()
                .find(|bank| Some(bank.tile) == wanted_tile)
                .map(|bank| Arc::from(bank.name)),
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
            bought: 0,
            short_of_target: 0,
            child: None,
            index: 0,
            wear_index: 0,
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
            Phase::Close | Phase::Shop | Phase::Wear | Phase::Child | Phase::Done => {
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
        if let Some(shop) = &mut self.shop {
            shop.cancel(actions);
        }
        self.shop = None;
        self.phase = Phase::Done;
        self.cancelled = true;
        self.interrupted = false;
    }

    pub fn transfer_in_flight(&self) -> bool {
        match &self.active {
            Active::Deposit(handle) => handle
                .inspect(|machine| machine.transfer_in_flight())
                .unwrap_or(false),
            Active::Machine(handle) => handle
                .inspect(|machine| machine.transfer_in_flight())
                .unwrap_or(false),
            _ => false,
        }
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
            _ => return,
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
        self.purchases = if plan.purchase_count > 0 {
            Some(
                (0..plan.purchase_count)
                    .map(|index| plan.purchases[index].expect("counted purchase"))
                    .collect(),
            )
        } else {
            None
        };
        self.purchase_index = 0;
        self.shop = None;
        self.short_of_target = plan.looked.short_of_target;
        self.child = plan.child;
        self.index = 0;
        self.wear_index = 0;
        plan.authored
            || plan.scan
            || self.withdrawals.is_some()
            || (self.request.deposit.is_some() && !self.deposit_done)
    }

    fn clear_work(&mut self) {
        self.withdrawals = None;
        self.wears = None;
        self.purchases = None;
        self.purchase_index = 0;
        self.shop = None;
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

    fn replan(&self, tick: &NativeTick<'_>, live: bool) -> Result<AcquireVerdict, ActionError> {
        plan_frame(&self.request, &tick.cx, live)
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

/// An open bank is fresher than remembered rows when a consumer chains requests.
pub(crate) fn plan_current(
    request: &AcquireRequest,
    cx: &ActionContext<'_>,
) -> Result<AcquireVerdict, ActionError> {
    plan_frame(request, cx, bank_open(cx))
}

/// Plan from the pack and the bank memory alone, whatever the bank modal
/// shows: for the first acquisition after a session change, whose open page
/// (if any) belongs to the old session.
pub(crate) fn plan_fresh(
    request: &AcquireRequest,
    cx: &ActionContext<'_>,
) -> Result<AcquireVerdict, ActionError> {
    plan_frame(request, cx, false)
}

/// A parked consumer reads only observed inventory and session bank memory.
/// This query neither loads content nor creates another plan.
pub(crate) fn resolved_current(
    block: &AcquireBlock,
    request: &AcquireRequest,
    cx: &ActionContext<'_>,
) -> bool {
    plan::resolved(
        block,
        request,
        &cx.snapshot().stock(),
        WorldFacts::default(),
        cx.evidence().tick,
    )
}

fn plan_frame(
    request: &AcquireRequest,
    cx: &ActionContext<'_>,
    live: bool,
) -> Result<AcquireVerdict, ActionError> {
    let snapshot = cx.snapshot();
    let data = api::game_data::for_revision(cx.revision())
        .map_err(|error| ActionError::Unavailable(Arc::from(error.to_string())))?;
    let world = WorldFacts {
        data: Some(&data),
        members: snapshot.world().is_some_and(|world| world.value.members),
    };
    let stock = snapshot.stock();
    if live {
        let rows = snapshot
            .bank()
            .ok_or_else(|| ActionError::Unavailable(Arc::from("bank item table unavailable")))?;
        plan::plan(
            request,
            &LiveCounts {
                stock,
                rows: rows.value,
            },
            world,
        )
    } else {
        plan::plan(request, &stock, world)
    }
}

pub(crate) fn bank_open(cx: &ActionContext<'_>) -> bool {
    cx.snapshot()
        .bank_session()
        .is_some_and(|session| session.value.open)
}

fn withdrawn_count(action: &BankAction, stock: &Stock<'_>) -> i64 {
    match action {
        BankAction::Withdraw { item, .. } => i64::from(stock.held(item.id).unwrap_or(0)),
        BankAction::WithdrawAny { items, .. } => items
            .iter()
            .map(|item| i64::from(stock.held(item.id).unwrap_or(0)))
            .sum(),
        BankAction::WithdrawTo { withdrawals } => withdrawals
            .iter()
            .map(|item| i64::from(stock.held(item.id).unwrap_or(0)))
            .sum(),
        _ => 0,
    }
}
