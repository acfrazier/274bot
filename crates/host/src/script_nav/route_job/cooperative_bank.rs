use super::*;
use super::{failed, spend_unit, RouteStepContext, RouteStepOutcome};
use nav_planner::bank_fetch::BankStep;

/// Item a bank plan step touches, when the step changes inventory or worn state.
fn bank_step_item_id(step: &BankStep) -> Option<i32> {
    match step {
        BankStep::Withdraw { id, .. }
        | BankStep::WithdrawXAmount { id, .. }
        | BankStep::Wear { id } => Some(*id),
        _ => None,
    }
}

/// Puts one captured item back to its pre-plan inventory and worn state.
fn restore_bank_undo(state: &mut WorldState, undo: RouteBankUndo) {
    if let Some(count) = undo.inventory {
        state.inv.insert(undo.id, count);
    } else {
        state.inv.remove(&undo.id);
    }
    if undo.worn {
        state.worn.insert(undo.id);
    } else {
        state.worn.remove(&undo.id);
    }
}

impl RouteJob {
    pub(super) fn step_bank_stage(
        &mut self,
        ctx: &mut RouteStepContext<'_>,
    ) -> Option<RouteStepOutcome> {
        match self.stage {
            RouteJobStage::ApplyBankPlan => self.step_apply_bank_plan(ctx),
            RouteJobStage::RollbackBankState => self.step_rollback_bank_state(ctx),
            _ => self.step_copy_bank_avoid(ctx),
        }
    }

    fn step_apply_bank_plan(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        match self.apply_bank_plan_unit() {
            Ok(()) => spend_unit(ctx),
            Err(error) => failed(error),
        }
    }

    /// One unit of the apply stage: capture the next undo entry, or else
    /// apply the next plan step.
    fn apply_bank_plan_unit(&mut self) -> Result<(), RouteJobError> {
        self.reserve_bank_undo()?;
        let Some(plan) = self.bank_plan.as_ref() else {
            return Err(RouteJobError::ResultShape);
        };
        if let Some(step) = plan.steps().get(self.bank_plan_capture_step) {
            if let Some(id) = bank_step_item_id(step) {
                self.bank_undo.push(RouteBankUndo {
                    id,
                    inventory: self.state.inv.get(&id).copied(),
                    worn: self.state.worn.contains(&id),
                });
            }
            self.bank_plan_capture_step += 1;
            return Ok(());
        }
        self.reserve_bank_apply()?;
        let Some(state) = Arc::get_mut(&mut self.state) else {
            return Err(RouteJobError::ResultShape);
        };
        let Some(plan) = self.bank_plan.as_mut() else {
            return Err(RouteJobError::ResultShape);
        };
        if plan.apply_next(state) {
            self.schedule_search(RouteSearchPurpose::PostBank);
        }
        Ok(())
    }

    /// Reserves the undo log once per plan, before any capture step runs.
    fn reserve_bank_undo(&mut self) -> Result<(), RouteJobError> {
        if !self.bank_undo_reserved {
            let missing_capacity = self.submission.plan_item_rows;
            let Some(capacity) = missing_capacity.checked_mul(2) else {
                return Err(RouteJobError::Budget);
            };
            if self.bank_undo.try_reserve_exact(capacity).is_err() {
                return Err(RouteJobError::Allocation);
            }
            self.bank_undo_reserved = true;
        }
        Ok(())
    }

    /// Reserves the inventory and worn sets once, before the apply steps run.
    fn reserve_bank_apply(&mut self) -> Result<(), RouteJobError> {
        if !self.bank_apply_reserved {
            let missing_capacity = self.submission.plan_item_rows;
            let Some(state) = Arc::get_mut(&mut self.state) else {
                return Err(RouteJobError::ResultShape);
            };
            if state.inv.try_reserve(missing_capacity).is_err()
                || state.worn.try_reserve(missing_capacity).is_err()
            {
                return Err(RouteJobError::Allocation);
            }
            self.bank_apply_reserved = true;
        }
        Ok(())
    }

    fn step_rollback_bank_state(
        &mut self,
        ctx: &mut RouteStepContext<'_>,
    ) -> Option<RouteStepOutcome> {
        if self.bank_rollback_index == 0 {
            self.bank_undo.clear();
            self.bank_plan = None;
            self.bank_apply_reserved = false;
            self.bank_undo_reserved = false;
            self.bank_plan_capture_step = 0;
            self.bank_plan_apply_step = 0;
            self.finish_bank_failure();
            return None;
        }
        self.bank_rollback_index -= 1;
        let undo = self.bank_undo[self.bank_rollback_index];
        let Some(state) = Arc::get_mut(&mut self.state) else {
            return failed(RouteJobError::ResultShape);
        };
        restore_bank_undo(state, undo);
        spend_unit(ctx)
    }

    fn step_copy_bank_avoid(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        if let Some(&avoid) = self.request.avoid().get(self.bank_avoid_index) {
            self.bank_avoid_copy.push(avoid);
            self.bank_avoid_index += 1;
        } else {
            self.stage = RouteJobStage::Assess;
            return None;
        }
        spend_unit(ctx)
    }
}
