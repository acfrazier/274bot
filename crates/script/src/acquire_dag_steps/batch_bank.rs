//! Inter-trip deposit and final-output withdrawal for multi-batch DAG plans.

use std::sync::Arc;
use std::task::Poll;

use api::named_banks::{NamedBank, NamedBankFacts};
use api::snapshot::WorldTile;

use crate::acquire::run::bank_open;
use crate::acquire::{AcquireRequest, OpenGate, PlannedDag};
use crate::bank::{self, BankStandAccess, PickKind};
use crate::native::{ActionError, ActionHandle, NativeActions, NativeTick, WalkEnd, WalkRequest};
use crate::native_bank::{BankAction, BankMachine, BankRequest, Withdrawal};
use crate::prereq::reach::PrereqSelect;
use crate::prereq::walk::PrereqWalk;

#[derive(Clone, Copy)]
pub(crate) enum BatchBankKind {
    DepositTrip {
        item_id: i32,
    },
    FinalWithdraw {
        item_id: i32,
        target: i32,
        leave_open: bool,
    },
}

pub(crate) struct BatchBankReceipt {
    pub deposited: u32,
    pub deposited_root: i32,
    pub withdrew_any: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BankPhase {
    Select,
    Walk,
    Open,
    Transfer,
    Close,
    Done,
}

pub(crate) struct DagBankStep {
    kind: BatchBankKind,
    banks: Arc<NamedBankFacts>,
    phase: BankPhase,
    bank: Option<NamedBank>,
    access: Option<Arc<BankStandAccess>>,
    access_tile: Option<WorldTile>,
    select: Option<PrereqSelect>,
    walk: Option<PrereqWalk>,
    open: Option<ActionHandle<bank::Open>>,
    deposit: Option<ActionHandle<bank::Deposit>>,
    machine: Option<ActionHandle<BankMachine>>,
    close: Option<ActionHandle<bank::Close>>,
    root_before: i32,
    deposited: u32,
    deposited_root: i32,
    withdrew_any: bool,
    transfer_done: bool,
}

impl DagBankStep {
    pub(crate) fn new(kind: BatchBankKind, banks: Arc<NamedBankFacts>) -> Self {
        Self {
            kind,
            banks,
            phase: BankPhase::Select,
            bank: None,
            access: None,
            access_tile: None,
            select: None,
            walk: None,
            open: None,
            deposit: None,
            machine: None,
            close: None,
            root_before: 0,
            deposited: 0,
            deposited_root: 0,
            withdrew_any: false,
            transfer_done: false,
        }
    }

    pub(crate) fn waiting(&self) -> bool {
        self.select.is_some()
            || self.walk.is_some()
            || self.open.is_some()
            || self.deposit.is_some()
            || self.machine.is_some()
            || self.close.is_some()
    }

    pub(crate) fn transfer_in_flight(&self) -> bool {
        let deposit_live = match &self.deposit {
            Some(h) => h
                .inspect(bank::Deposit::transfer_in_flight)
                .unwrap_or(false),
            None => false,
        };
        let machine_live = match &self.machine {
            Some(h) => h.inspect(BankMachine::transfer_in_flight).unwrap_or(false),
            None => false,
        };
        deposit_live || machine_live
    }

    pub(crate) fn interrupt_transfer(&mut self, actions: &mut NativeActions) -> bool {
        if let Some(handle) = &self.deposit {
            actions.interrupt(handle);
            return true;
        }
        if let Some(handle) = &self.machine {
            actions.interrupt(handle);
            return true;
        }
        false
    }

    pub(crate) fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(mut s) = self.select.take() {
            s.cancel();
        }
        if let Some(mut w) = self.walk.take() {
            w.cancel();
        }
        if let Some(h) = self.open.take() {
            actions.cancel(h);
        }
        if let Some(h) = self.deposit.take() {
            actions.cancel(h);
        }
        if let Some(h) = self.machine.take() {
            actions.cancel(h);
        }
        if let Some(h) = self.close.take() {
            actions.cancel(h);
        }
    }

    pub(crate) fn poll(
        &mut self,
        request: &AcquireRequest,
        planned: &PlannedDag,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<Option<BatchBankReceipt>, ActionError> {
        loop {
            if self.poll_active(tick, gate)? {
                return Ok(None);
            }
            if self.phase == BankPhase::Done {
                return Ok(Some(self.receipt()));
            }
            if !tick.cx.may_continue_this_tick() {
                return Ok(None);
            }
            self.advance_phase(request, planned, tick, gate)?;
            if self.phase == BankPhase::Done && !self.waiting() {
                return Ok(Some(self.receipt()));
            }
            if !self.bank_handle_live() || !tick.cx.may_continue_this_tick() {
                return Ok(None);
            }
        }
    }

    fn receipt(&self) -> BatchBankReceipt {
        BatchBankReceipt {
            deposited: self.deposited,
            deposited_root: self.deposited_root,
            withdrew_any: self.withdrew_any,
        }
    }

    fn bank_handle_live(&self) -> bool {
        self.open.is_some()
            || self.deposit.is_some()
            || self.machine.is_some()
            || self.close.is_some()
    }

    fn poll_active(
        &mut self,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<bool, ActionError> {
        if let Some(mut select) = self.select.take() {
            match select.poll(tick.actions, &mut tick.cx, tick.state) {
                Poll::Pending => {
                    self.select = Some(select);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Ready(Ok(picked)) => self.settle_select(picked)?,
            }
        }
        if let Some(mut walk) = self.walk.take() {
            match walk.poll(tick.actions, &mut tick.cx, tick.state) {
                Poll::Pending => {
                    self.walk = Some(walk);
                    return Ok(true);
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Ready(Ok(receipt)) => {
                    if receipt.end != WalkEnd::Arrived {
                        return Err(ActionError::Failed(Arc::from("batch bank walk failed")));
                    }
                    self.phase = BankPhase::Open;
                }
            }
        }
        self.poll_bank_handles(tick, gate)
    }

    fn poll_bank_handles(
        &mut self,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<bool, ActionError> {
        if self.poll_open_handle(tick, gate)?
            || self.poll_deposit_handle(tick)?
            || self.poll_machine_handle(tick)?
            || self.poll_close_handle(tick)?
        {
            return Ok(true);
        }
        Ok(false)
    }

    fn poll_open_handle(
        &mut self,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<bool, ActionError> {
        let Some(handle) = self.open.take() else {
            return Ok(false);
        };
        if gate == OpenGate::Hold {
            self.open = Some(handle);
            return Ok(true);
        }
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.open = Some(handle);
                Ok(true)
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(())) => {
                self.phase = BankPhase::Transfer;
                Ok(false)
            }
        }
    }

    fn poll_deposit_handle(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        let Some(handle) = self.deposit.take() else {
            return Ok(false);
        };
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.deposit = Some(handle);
                Ok(true)
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(count)) => {
                let item_id = self.item_id();
                let after = tick.cx.snapshot().stock().held(item_id).unwrap_or(0);
                self.deposited = self.deposited.saturating_add(count);
                self.deposited_root = self
                    .deposited_root
                    .saturating_add(self.root_before.saturating_sub(after).max(0));
                self.transfer_done = true;
                self.phase = BankPhase::Close;
                Ok(false)
            }
        }
    }

    fn poll_machine_handle(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        let Some(handle) = self.machine.take() else {
            return Ok(false);
        };
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.machine = Some(handle);
                Ok(true)
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(receipt)) => {
                let item_id = self.item_id();
                let after = tick.cx.snapshot().stock().held(item_id).unwrap_or(0);
                self.deposited = self.deposited.saturating_add(receipt.deposited);
                self.withdrew_any |= after > self.root_before;
                self.transfer_done = true;
                Ok(false)
            }
        }
    }

    fn poll_close_handle(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        let Some(handle) = self.close.take() else {
            return Ok(false);
        };
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.close = Some(handle);
                Ok(true)
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(())) => {
                self.phase = BankPhase::Done;
                Ok(false)
            }
        }
    }

    fn settle_select(&mut self, picked: bank::SelectedBank) -> Result<(), ActionError> {
        if picked.kind == PickKind::NoCandidate {
            return Err(ActionError::Unavailable(Arc::from("no eligible bank")));
        }
        self.bank = self
            .banks
            .banks()
            .get(usize::from(picked.bank_index))
            .copied();
        self.access = picked.access;
        self.access_tile = Some(picked.access_tile);
        self.phase = BankPhase::Walk;
        Ok(())
    }

    fn advance_phase(
        &mut self,
        request: &AcquireRequest,
        planned: &PlannedDag,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<(), ActionError> {
        if bank_open(&tick.cx)
            && matches!(
                self.phase,
                BankPhase::Select | BankPhase::Walk | BankPhase::Open
            )
        {
            self.phase = BankPhase::Transfer;
        }
        match self.phase {
            BankPhase::Select => {
                let from = tick
                    .cx
                    .snapshot()
                    .here()
                    .ok_or_else(|| ActionError::Unavailable(Arc::from("position unavailable")))?
                    .value;
                self.select = Some(PrereqSelect::begin(
                    bank::SelectArgs {
                        facts: Arc::clone(&self.banks),
                        from,
                        preferences: tick.cx.bank_preferences,
                        options: request.walk,
                        explicit: request.bank.explicit.clone(),
                        allow_air_fallback: false,
                        return_to: None,
                    },
                    tick.actions,
                    &mut tick.cx,
                )?);
            }
            BankPhase::Walk => {
                let target = self.access_tile.ok_or(ActionError::Stale)?;
                if tick.cx.snapshot().here().is_some_and(|h| h.value == target) {
                    self.phase = BankPhase::Open;
                    return Ok(());
                }
                self.walk = Some(PrereqWalk::begin(
                    bank_walk(request, target, tick),
                    tick.actions,
                    &mut tick.cx,
                )?);
            }
            BankPhase::Open => {
                if gate == OpenGate::Hold {
                    return Ok(());
                }
                let access = self
                    .access
                    .as_ref()
                    .ok_or_else(|| ActionError::Unavailable(Arc::from("bank stand missing")))?;
                self.open = Some(tick.actions.begin::<bank::Open>(
                    bank::OpenArgs {
                        access: Arc::clone(access),
                    },
                    &mut tick.cx,
                )?);
            }
            BankPhase::Transfer => self.begin_transfer(request, planned, tick)?,
            BankPhase::Close => self.begin_close(tick)?,
            BankPhase::Done => {}
        }
        Ok(())
    }

    fn begin_transfer(
        &mut self,
        request: &AcquireRequest,
        planned: &PlannedDag,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match self.kind {
            BatchBankKind::DepositTrip { item_id } => self.begin_trip_deposit(item_id, tick),
            BatchBankKind::FinalWithdraw {
                item_id, target, ..
            } => self.begin_final_withdraw(request, planned, (item_id, target), tick),
        }
    }

    fn begin_trip_deposit(
        &mut self,
        item_id: i32,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        self.root_before = tick.cx.snapshot().stock().held(item_id).unwrap_or(0);
        if self.root_before <= 0 {
            self.phase = BankPhase::Close;
            return Ok(());
        }
        self.deposit = Some(tick.actions.begin::<bank::Deposit>(
            bank::DepositArgs {
                products: Arc::from([item_id]),
                keep: Arc::from([]),
                access: self.access.clone(),
            },
            &mut tick.cx,
        )?);
        Ok(())
    }

    fn begin_final_withdraw(
        &mut self,
        request: &AcquireRequest,
        planned: &PlannedDag,
        goal: (i32, i32),
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let (item_id, target) = goal;
        let stock = tick.cx.snapshot().stock();
        let held = stock.held(item_id).unwrap_or(0);
        if held >= target || self.transfer_done {
            self.phase = BankPhase::Close;
            return Ok(());
        }
        let free = stock.free_slots().unwrap_or(28).max(0);
        let needed_slots = withdraw_slots_needed(planned, tick, item_id, held, target);
        let action = if free < needed_slots {
            let deficit = u8::try_from((needed_slots - free).min(28)).unwrap_or(1);
            BankAction::DepositCapacity {
                keep: Arc::from([item_id]),
                extra_keep: None,
                slots: deficit,
            }
        } else {
            let name = request
                .needs
                .first()
                .map_or_else(|| Arc::from("item"), |n| Arc::clone(&n.name));
            self.root_before = held;
            BankAction::WithdrawTo {
                withdrawals: Arc::from([Withdrawal {
                    id: item_id,
                    name,
                    target,
                }]),
            }
        };
        self.machine = Some(tick.actions.begin::<BankMachine>(
            BankRequest {
                bank: self.bank,
                action,
                partial_ok: true,
                access: self.access.clone(),
            },
            &mut tick.cx,
        )?);
        Ok(())
    }

    fn begin_close(&mut self, tick: &mut NativeTick<'_>) -> Result<(), ActionError> {
        let leave_open = matches!(
            self.kind,
            BatchBankKind::FinalWithdraw {
                leave_open: true,
                ..
            }
        );
        if leave_open || !bank_open(&tick.cx) {
            self.phase = BankPhase::Done;
            return Ok(());
        }
        self.close = Some(tick.actions.begin::<bank::Close>((), &mut tick.cx)?);
        Ok(())
    }

    fn item_id(&self) -> i32 {
        match self.kind {
            BatchBankKind::DepositTrip { item_id }
            | BatchBankKind::FinalWithdraw { item_id, .. } => item_id,
        }
    }
}

fn withdraw_slots_needed(
    planned: &PlannedDag,
    tick: &NativeTick<'_>,
    item_id: i32,
    held: i32,
    target: i32,
) -> i32 {
    let stackable = super::demand::selected_data(planned, tick.frame.compiled.selected)
        .ok()
        .and_then(|d| d.item_by_id(item_id))
        .is_some_and(|i| i.stackable);
    if stackable {
        i32::from(held == 0)
    } else {
        target.saturating_sub(held)
    }
}

pub(super) fn bank_walk(
    request: &AcquireRequest,
    target: WorldTile,
    tick: &NativeTick<'_>,
) -> WalkRequest {
    WalkRequest {
        dialogue_prefer: None,
        target,
        candidate_goals: None,
        loc_id: None,
        radius: 0,
        arrival: nav_planner::contract::ArrivalKind::Reach,
        options: request.walk,
        required_after: tick.cx.evidence(),
        evidence: None,
        cross: Box::default(),
        avoid: Box::new([]),
        protect: false,
        food_guard: false,
        cure_guard: false,
        allow: Default::default(),
    }
}

#[cfg(test)]
#[path = "step_fixture.rs"]
pub(super) mod step_fixture;

#[cfg(test)]
#[path = "batch_bank_tests.rs"]
mod tests;
