use super::*;
use nav_planner::bank_fetch::verifies_by_trip;
use nav_planner::bank_fetch::BankFetchCursor;
use nav_planner::bank_fetch::FetchableEdgeCursor;
use nav_planner::bank_fetch::FetchableStateCursor;
use nav_planner::bank_fetch::PlanningRowsCursor;

impl RouteJob {
    pub(super) fn begin_fetchable_first(&mut self) -> Result<(), RouteJobError> {
        if !self.request.opts.allow_bank_fetch {
            if let Some(route) = self.strict_fallback.take() {
                self.outcome = Some(RouteJobOutcome::Route(route));
                self.stage = RouteJobStage::Assess;
            } else {
                self.begin_diagnostics();
            }
            return Ok(());
        }
        // A `Hint` or `Unknown` bank cannot refute a shortage: the goal-set
        // diagnosis plans one verifying trip over the overlaid rows.
        if verifies_by_trip(self.request.bank_origin) {
            self.prepare_goal_copy(RouteGoalCopy::Missing, RouteSearchPurpose::MissingTargets)?;
        } else {
            self.start_fetchable_overlay()?;
        }
        Ok(())
    }

    pub(super) fn plan_item_limit(&self) -> usize {
        self.preflights
            .missing
            .reservation()
            .max_plan_item_rows
            .max(
                self.preflights
                    .missing_route
                    .reservation()
                    .max_plan_item_rows,
            )
    }

    pub(super) fn begin_planning_rows(&mut self) -> Result<(), RouteJobError> {
        self.planning_cursor = Some(
            PlanningRowsCursor::with_limits(self.request.bank.len(), self.plan_item_limit())
                .ok_or(RouteJobError::Budget)?,
        );
        self.stage = RouteJobStage::PlanRows;
        Ok(())
    }

    pub(super) fn start_fetchable_overlay(&mut self) -> Result<(), RouteJobError> {
        let rows = self
            .fetchable_rows
            .take()
            .unwrap_or_else(|| std::mem::take(&mut self.request.bank));
        let edges = FetchableEdgeCursor::new(
            &self.request.world.graph,
            route_search_options(&self.request).allow_teleports,
        )
        .map_err(|_| RouteJobError::Allocation)?;
        let cursor =
            FetchableStateCursor::new(&self.state, rows, !self.request.world.banks().is_empty())
                .map_err(|_| RouteJobError::Allocation)?;
        self.fetchable_cursor = Some(cursor);
        self.fetchable_edges = Some(edges);
        self.fetchable_overlay_ready = false;
        self.stage = RouteJobStage::FetchableEdges;
        Ok(())
    }

    pub(super) fn begin_bank_planning(&mut self) -> Result<(), RouteJobError> {
        if verifies_by_trip(self.request.bank_origin) {
            self.begin_planning_rows()
        } else {
            self.start_bank_cursor()
        }
    }

    pub(super) fn start_bank_cursor(&mut self) -> Result<(), RouteJobError> {
        if self.missing_requirements.is_none() {
            self.advance_target_after_bank_failure();
            return Ok(());
        }
        let bank_rows = self
            .planned_rows
            .as_ref()
            .map_or(self.request.bank.len(), Vec::len);
        self.bank_cursor = Some(
            BankFetchCursor::with_limits(
                bank_rows,
                self.plan_item_limit(),
                self.request.world.banks().len(),
            )
            .ok_or(RouteJobError::Budget)?
            .with_preferences(self.request.opts.bank_preferences),
        );
        self.bank_plan_capture_step = 0;
        self.bank_undo_reserved = false;
        self.bank_plan_apply_step = 0;
        self.bank_apply_reserved = false;
        self.bank_undo.clear();
        self.bank_access_route = None;
        self.stage = RouteJobStage::BankPlan;
        Ok(())
    }

    pub(super) fn start_restore_fetchable(
        &mut self,
        next: RouteRestoreNext,
    ) -> Result<(), RouteJobError> {
        self.restore_next = Some(next);
        if let Some(cursor) = self.fetchable_cursor.as_mut() {
            if !cursor.begin_restore() {
                return Err(RouteJobError::ResultShape);
            }
            self.stage = RouteJobStage::RestoreFetchable;
        } else {
            self.finish_fetchable_restore()?;
        }
        Ok(())
    }

    pub(super) fn finish_fetchable_restore(&mut self) -> Result<(), RouteJobError> {
        if let Some(cursor) = self.fetchable_cursor.as_mut() {
            let rows = cursor.take_rows().ok_or(RouteJobError::ResultShape)?;
            if self.fetchable_rows_planned {
                self.fetchable_rows = Some(rows);
            } else {
                self.request.bank = rows;
            }
        }
        self.fetchable_cursor = None;
        self.fetchable_edges = None;
        self.fetchable_overlay_ready = false;
        match self.restore_next.take() {
            Some(RouteRestoreNext::MissingRoute) => {
                self.schedule_search(RouteSearchPurpose::MissingRoute);
            }
            Some(RouteRestoreNext::AssessRoute) => {
                self.stage = RouteJobStage::Assess;
            }
            Some(RouteRestoreNext::Diagnostics) | None => self.begin_diagnostics(),
        }
        Ok(())
    }

    pub(super) fn prepare_bank_avoid_copy(&mut self) -> Result<(), RouteJobError> {
        self.bank_avoid_copy
            .try_reserve_exact(self.request.avoid().len())
            .map_err(|_| RouteJobError::Allocation)?;
        self.bank_avoid_index = 0;
        self.stage = if self.request.avoid().is_empty() {
            RouteJobStage::Assess
        } else {
            RouteJobStage::CopyBankAvoid
        };
        Ok(())
    }

    pub(super) fn advance_target_after_bank_failure(&mut self) {
        if !self.bank_undo.is_empty() {
            self.bank_rollback_index = self.bank_undo.len();
            self.stage = RouteJobStage::RollbackBankState;
            return;
        }
        self.finish_bank_failure();
    }

    pub(super) fn finish_bank_failure(&mut self) {
        self.missing_requirements = None;
        self.planning_cursor = None;
        self.planned_rows = None;
        self.bank_cursor = None;
        self.bank_plan = None;
        self.bank_plan_capture_step = 0;
        self.bank_plan_apply_step = 0;
        self.bank_apply_reserved = false;
        self.bank_undo_reserved = false;
        self.bank_rollback_index = 0;
        self.bank_undo.clear();
        self.bank_access_route = None;
        self.selected_route = None;
        if self.search_mode == RouteSearchMode::InOrder {
            self.selected_target = None;
            self.target_index = self.target_index.saturating_add(1);
            if self.target_index < self.targets.len() {
                self.schedule_search(RouteSearchPurpose::Strict);
            } else {
                self.begin_diagnostics();
            }
        } else {
            if let Some(target) = self.selected_target.take() {
                self.excluded_targets.insert(target);
            }
            if let Err(error) = self.start_fetchable_overlay() {
                self.detail = Some(error.to_string());
                self.begin_diagnostics();
            }
        }
    }
}
