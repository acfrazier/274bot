//! Bounded recipe-DAG execution inside `AcquireRun`.
//!
//! Re-evaluates live inventory before every step, bounds chance-step re-entry
//! to [`MAX_CHANCE_PASSES`], and banks intermediate outputs across multi-trip
//! plans without growing `AcquireRun` past one `Option<Box<DagExecutor>>`.

use std::sync::Arc;
use std::task::Poll;

use api::named_banks::NamedBankFacts;
use api::recipes::Recipe;

use super::steps::Flow;
use crate::acquire::dag::{DagNodeOp, DagStep, Process};
use crate::acquire::{plan, AcquireRequest, CloseBank, OpenGate, PlannedDag};
use crate::acquire_dag_steps::{
    demand, BatchBankKind, DagBankStep, DagCraftStep, DagGatherStep, DagShopStep, StepOutcome,
};
use crate::gatherer::{DropBatch, DropBatchArgs, MAX_PROTECTED};
use crate::native::{ActionError, ActionHandle, NativeActions, NativeTick};

pub(super) const MAX_CHANCE_PASSES: u8 = 6;
const MAX_INTRA_TICK_SPINS: u16 = 64;

pub(super) struct DagReceipt {
    pub bought: u32,
    pub deposited: u32,
    pub withdrew_any: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExecMode {
    Steps,
    DepositTrip,
    FinalWithdraw,
}

pub(super) struct DagExecutor {
    planned: Arc<PlannedDag>,
    banks: Arc<NamedBankFacts>,
    root_item: i32,
    root_target: i32,
    step_idx: usize,
    banked_root: i32,
    trip_root_start: i32,
    trip_root_goal: i32,
    chance_passes: u8,
    rewind_used: bool,
    bought: u32,
    deposited: u32,
    withdrew_any: bool,
    mode: ExecMode,
    drop_junk: Option<ActionHandle<DropBatch>>,
    shop: Option<DagShopStep>,
    gather: Option<DagGatherStep>,
    craft: Option<DagCraftStep>,
    bank: Option<DagBankStep>,
}

impl DagExecutor {
    pub(super) fn new(
        request: &AcquireRequest,
        planned: Arc<PlannedDag>,
        banks: &Arc<NamedBankFacts>,
    ) -> Self {
        let (root_item, root_target) = request
            .needs
            .first()
            .map_or((0, 0), |need| (need.item, need.target));
        Self {
            planned,
            banks: Arc::clone(banks),
            root_item,
            root_target,
            step_idx: 0,
            banked_root: 0,
            trip_root_start: 0,
            trip_root_goal: 0,
            chance_passes: 0,
            rewind_used: false,
            bought: 0,
            deposited: 0,
            withdrew_any: false,
            mode: ExecMode::Steps,
            drop_junk: None,
            shop: None,
            gather: None,
            craft: None,
            bank: None,
        }
    }

    pub(super) fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(handle) = self.drop_junk.take() {
            actions.cancel(handle);
        }
        if let Some(mut shop) = self.shop.take() {
            shop.cancel(actions);
        }
        if let Some(mut gather) = self.gather.take() {
            gather.cancel(actions);
        }
        if let Some(mut craft) = self.craft.take() {
            craft.cancel(actions);
        }
        if let Some(mut bank) = self.bank.take() {
            bank.cancel(actions);
        }
    }

    pub(super) fn transfer_in_flight(&self) -> bool {
        self.bank
            .as_ref()
            .is_some_and(DagBankStep::transfer_in_flight)
    }

    pub(super) fn interrupt_transfer(&mut self, actions: &mut NativeActions) -> bool {
        self.bank
            .as_mut()
            .is_some_and(|bank| bank.interrupt_transfer(actions))
    }

    pub(super) fn poll(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Poll<Result<DagReceipt, ActionError>> {
        let mut spins: u16 = 0;
        loop {
            if spins >= MAX_INTRA_TICK_SPINS {
                return Poll::Pending;
            }
            spins += 1;
            if self.poll_junk_drop(tick)? {
                return Poll::Pending;
            }
            let flow = match self.mode {
                ExecMode::Steps => self.poll_steps(request, tick, gate)?,
                ExecMode::DepositTrip => self.poll_trip_bank(request, tick, gate, true)?,
                ExecMode::FinalWithdraw => self.poll_trip_bank(request, tick, gate, false)?,
            };
            if let Some(done) = self.check_terminal(request, tick) {
                return Poll::Ready(Ok(done));
            }
            match flow {
                Flow::Again => {}
                Flow::Fall => return Poll::Pending,
                Flow::Done(_) => unreachable!("DAG executor returns DagReceipt directly"),
            }
            if self.waiting_on_child()
                || (self.has_active_child() && !tick.cx.may_continue_this_tick())
            {
                return Poll::Pending;
            }
        }
    }

    fn has_active_child(&self) -> bool {
        self.drop_junk.is_some()
            || self.shop.is_some()
            || self.gather.is_some()
            || self.craft.is_some()
            || self.bank.is_some()
    }

    fn waiting_on_child(&self) -> bool {
        self.drop_junk.is_some()
            || self.shop.as_ref().is_some_and(DagShopStep::waiting)
            || self.gather.as_ref().is_some_and(DagGatherStep::waiting)
            || self.craft.as_ref().is_some_and(DagCraftStep::waiting)
            || self.bank.as_ref().is_some_and(DagBankStep::waiting)
    }

    fn check_terminal(
        &mut self,
        request: &AcquireRequest,
        tick: &NativeTick<'_>,
    ) -> Option<DagReceipt> {
        if self.mode != ExecMode::Steps || self.has_active_child() {
            return None;
        }
        let held_root = tick.cx.snapshot().stock().held(self.root_item).unwrap_or(0);
        let total = held_root.saturating_add(self.banked_root);
        if total < self.root_target {
            return None;
        }
        if self.banked_root > 0 && held_root < self.root_target {
            self.mode = ExecMode::FinalWithdraw;
            return None;
        }
        let _ = request;
        Some(DagReceipt {
            bought: self.bought,
            deposited: self.deposited,
            withdrew_any: self.withdrew_any,
        })
    }

    fn poll_junk_drop(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        let Some(handle) = self.drop_junk.take() else {
            return Ok(false);
        };
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.drop_junk = Some(handle);
                Ok(true)
            }
            Poll::Ready(Err(err)) => Err(err),
            Poll::Ready(Ok(_)) => Ok(false),
        }
    }

    fn ensure_trip_goal(&mut self, tick: &NativeTick<'_>) {
        if self.trip_root_goal > 0 {
            return;
        }
        let held_now = tick.cx.snapshot().stock().held(self.root_item).unwrap_or(0);
        let remaining = self
            .root_target
            .saturating_sub(held_now.saturating_add(self.banked_root))
            .max(0);
        let batch_cap = demand::root_batch_cap(&self.planned.plan, self.root_item, remaining);
        self.trip_root_start = held_now;
        self.trip_root_goal = held_now.saturating_add(remaining.min(batch_cap));
    }

    fn poll_steps(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
    ) -> Result<Flow, ActionError> {
        self.ensure_trip_goal(tick);
        let stock = tick.cx.snapshot().stock();
        let held_root = stock.held(self.root_item).unwrap_or(0);
        if held_root >= self.trip_root_goal || self.step_idx >= self.planned.plan.steps.len() {
            return self.finish_trip(tick);
        }
        let step = self.planned.plan.steps[self.step_idx].clone();
        if matches!(step.op, DagNodeOp::InPack | DagNodeOp::InBank) {
            self.step_idx += 1;
            return Ok(Flow::Again);
        }
        let desired = demand::desired_held_for_step(
            &self.planned,
            &stock,
            self.step_idx,
            self.root_item,
            self.trip_root_goal,
        );
        if demand::satisfied(&stock, &step, desired) {
            self.clear_step_children(tick.actions);
            self.step_idx += 1;
            return Ok(Flow::Again);
        }
        self.drive_step(request, tick, gate, &step, desired)
    }

    fn finish_trip(&mut self, tick: &mut NativeTick<'_>) -> Result<Flow, ActionError> {
        self.clear_step_children(tick.actions);
        let held_root = tick.cx.snapshot().stock().held(self.root_item).unwrap_or(0);
        let total = held_root.saturating_add(self.banked_root);
        if total < self.root_target {
            if held_root <= self.trip_root_start {
                return Err(ActionError::Failed(Arc::from(
                    "DAG trip ended without producing root progress",
                )));
            }
            self.mode = ExecMode::DepositTrip;
            return Ok(Flow::Again);
        }
        if self.banked_root > 0 && held_root < self.root_target {
            self.mode = ExecMode::FinalWithdraw;
            return Ok(Flow::Again);
        }
        Ok(Flow::Fall)
    }

    fn clear_step_children(&mut self, actions: &mut NativeActions) {
        if let Some(mut s) = self.shop.take() {
            s.cancel(actions);
        }
        if let Some(mut g) = self.gather.take() {
            g.cancel(actions);
        }
        if let Some(mut c) = self.craft.take() {
            c.cancel(actions);
        }
    }

    fn drive_step(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
        step: &DagStep,
        desired: i32,
    ) -> Result<Flow, ActionError> {
        let outcome = match &step.op {
            DagNodeOp::InPack | DagNodeOp::InBank => StepOutcome::Done,
            DagNodeOp::ShopBuy { .. } => {
                self.drive_shop(request, tick, gate, step.item_id, desired)?
            }
            DagNodeOp::GroundTake => self.drive_ground(request, tick, step.item_id, desired)?,
            DagNodeOp::GatherNode { harvest } => {
                self.drive_gather(request, tick, step.item_id, desired, harvest)?
            }
            DagNodeOp::Smelt(proc)
            | DagNodeOp::Smith(proc)
            | DagNodeOp::SpinWheel(proc)
            | DagNodeOp::CraftUseOn(proc)
            | DagNodeOp::Cook(proc) => self.drive_craft(request, tick, step, desired, proc)?,
        };
        self.settle_step_outcome(request, tick, step, outcome)
    }

    fn settle_step_outcome(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        step: &DagStep,
        outcome: StepOutcome,
    ) -> Result<Flow, ActionError> {
        match outcome {
            StepOutcome::Pending => Ok(Flow::Fall),
            StepOutcome::Done => {
                self.clear_step_children(tick.actions);
                self.step_idx += 1;
                Ok(Flow::Again)
            }
            StepOutcome::Shortfall => self.handle_shortfall(request, tick, step),
            StepOutcome::CoinsShort { needed } => {
                let stock = tick.cx.snapshot().stock();
                let held = i64::from(stock.held(plan::COINS_ITEM_ID).unwrap_or(0).max(0));
                let banked = i64::from(stock.banked(plan::COINS_ITEM_ID).unwrap_or(0).max(0));
                Err(ActionError::Blocked(Arc::from(format!(
                    "too-few-coins: need {needed} gp, held {held}, banked {banked}"
                ))))
            }
        }
    }

    fn handle_shortfall(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        step: &DagStep,
    ) -> Result<Flow, ActionError> {
        self.clear_step_children(tick.actions);
        let may_fail = self.step_recipe(step).is_some_and(Recipe::may_fail);
        if may_fail {
            if self.chance_passes >= MAX_CHANCE_PASSES {
                return Err(ActionError::Failed(Arc::from(format!(
                    "chance production exhausted {MAX_CHANCE_PASSES} passes without reaching target"
                ))));
            }
            self.chance_passes += 1;
            let _ = self.try_begin_burnt_drop(request, step, tick)?;
            self.step_idx = 0;
            return Ok(Flow::Again);
        }
        if !self.rewind_used && self.step_idx > 0 {
            self.rewind_used = true;
            self.step_idx = 0;
            return Ok(Flow::Again);
        }
        Err(ActionError::Failed(Arc::from(
            "recipe inputs depleted before target quantity was reached",
        )))
    }

    fn step_recipe<'a>(&'a self, step: &DagStep) -> Option<&'a Recipe> {
        let proc = match &step.op {
            DagNodeOp::Smelt(p)
            | DagNodeOp::Smith(p)
            | DagNodeOp::SpinWheel(p)
            | DagNodeOp::CraftUseOn(p)
            | DagNodeOp::Cook(p) => p,
            _ => return None,
        };
        demand::lookup_recipe(&self.planned.recipes, &proc.recipe)
    }

    fn try_begin_burnt_drop(
        &mut self,
        request: &AcquireRequest,
        step: &DagStep,
        tick: &mut NativeTick<'_>,
    ) -> Result<bool, ActionError> {
        let Some(burnt_id) = self.step_recipe(step).and_then(|r| r.burnt_output) else {
            return Ok(false);
        };
        if request.needs.iter().any(|n| n.item == burnt_id) {
            return Ok(false);
        }
        if tick.cx.snapshot().stock().held(burnt_id).unwrap_or(0) <= 0 {
            return Ok(false);
        }
        let args = DropBatchArgs {
            products: Arc::from([burnt_id]),
            include_products: true,
            empty_vial: None,
            protected: [0; MAX_PROTECTED],
            protected_len: 0,
        };
        self.drop_junk = Some(tick.actions.begin::<DropBatch>(args, &mut tick.cx)?);
        Ok(true)
    }

    fn drive_shop(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
        item_id: i32,
        desired: i32,
    ) -> Result<StepOutcome, ActionError> {
        let data = demand::selected_data(&self.planned, tick.frame.compiled.selected)?;
        let shop = match self.shop.as_mut() {
            Some(existing) => existing,
            None => self
                .shop
                .insert(DagShopStep::new(request, data, item_id, desired, &tick.cx)?),
        };
        let (outcome, bought_delta) =
            shop.poll(request, data, &self.planned.recipes, tick, gate)?;
        self.bought = self.bought.saturating_add(bought_delta);
        Ok(outcome)
    }

    fn drive_ground(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        item_id: i32,
        desired: i32,
    ) -> Result<StepOutcome, ActionError> {
        let data = demand::selected_data(&self.planned, tick.frame.compiled.selected)?;
        let gather = self
            .gather
            .get_or_insert_with(|| DagGatherStep::ground(item_id, desired));
        gather.poll(request, data, &self.planned, tick)
    }

    fn drive_gather(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        item_id: i32,
        desired: i32,
        harvest: &crate::acquire::dag::HarvestOp,
    ) -> Result<StepOutcome, ActionError> {
        let data = demand::selected_data(&self.planned, tick.frame.compiled.selected)?;
        let gather = self
            .gather
            .get_or_insert_with(|| DagGatherStep::harvest(item_id, desired, harvest.clone()));
        gather.poll(request, data, &self.planned, tick)
    }

    fn drive_craft(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        step: &DagStep,
        desired: i32,
        proc: &Process,
    ) -> Result<StepOutcome, ActionError> {
        let data = demand::selected_data(&self.planned, tick.frame.compiled.selected)?;
        let recipe =
            demand::lookup_recipe(&self.planned.recipes, &proc.recipe).ok_or_else(|| {
                ActionError::Unavailable(Arc::from(format!("missing recipe {}", proc.recipe)))
            })?;
        let craft = self
            .craft
            .get_or_insert_with(|| DagCraftStep::new(step.item_id, desired));
        craft.poll(request, data, &self.planned.recipes, recipe, tick)
    }

    fn poll_trip_bank(
        &mut self,
        request: &AcquireRequest,
        tick: &mut NativeTick<'_>,
        gate: OpenGate,
        deposit_trip: bool,
    ) -> Result<Flow, ActionError> {
        let kind = if deposit_trip {
            BatchBankKind::DepositTrip {
                item_id: self.root_item,
            }
        } else {
            BatchBankKind::FinalWithdraw {
                item_id: self.root_item,
                target: self.root_target,
                leave_open: request.close == CloseBank::LeaveOpen,
            }
        };
        let step = self
            .bank
            .get_or_insert_with(|| DagBankStep::new(kind, Arc::clone(&self.banks)));
        match step.poll(request, &self.planned, tick, gate)? {
            None => Ok(Flow::Fall),
            Some(receipt) => {
                self.bank = None;
                self.deposited = self.deposited.saturating_add(receipt.deposited);
                self.withdrew_any |= receipt.withdrew_any;
                if deposit_trip {
                    self.banked_root = self.banked_root.saturating_add(receipt.deposited_root);
                    self.step_idx = 0;
                    self.trip_root_start = 0;
                    self.trip_root_goal = 0;
                    self.chance_passes = 0;
                    self.rewind_used = false;
                } else {
                    self.banked_root = 0;
                }
                self.mode = ExecMode::Steps;
                Ok(Flow::Again)
            }
        }
    }
}
