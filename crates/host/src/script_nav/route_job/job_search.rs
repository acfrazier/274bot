use super::*;
use nav_planner::router::CompactFallbackRoute;
use nav_planner::router::CompactRoute;
use nav_planner::router::MissingRequirements;
use nav_planner::router::RouteError;
use nav_planner::router::SearchOutcome;
use nav_planner::router::ZoneCause;

impl RouteJob {
    pub(super) fn finish_strict_searches(&mut self) {
        self.target_index = self.target_index.saturating_add(1);
        if self.target_index >= self.targets.len() {
            self.begin_diagnostics();
        } else {
            self.schedule_search(RouteSearchPurpose::Strict);
        }
    }

    pub(super) fn schedule_search(&mut self, purpose: RouteSearchPurpose) {
        self.search_cursor = None;
        self.search_avoid.clear();
        self.search_avoid_index = 0;
        self.search_avoid_started = false;
        self.search_purpose = purpose;
        self.stage = RouteJobStage::Search;
    }

    pub(super) fn record_budget_stop(&mut self, settled: usize) {
        self.budget_settled = Some(
            self.budget_settled
                .unwrap_or_default()
                .saturating_add(settled),
        );
    }

    pub(super) fn begin_diagnostics(&mut self) {
        self.outcome = Some(RouteJobOutcome::NoPath);
        self.diagnostics_started = true;
        self.stage = RouteJobStage::BeginDiagnostics;
        self.native_failure = Some(if self.budget_settled.is_some() {
            script::native::WalkEnd::Refused
        } else {
            script::native::WalkEnd::NoPath
        });
    }

    pub(super) fn diagnostic_budget(&self) -> usize {
        #[cfg(test)]
        {
            self.diagnostic_budget
        }
        #[cfg(not(test))]
        {
            DIAGNOSTIC_BUDGET
        }
    }

    pub(super) fn finish_diagnostics_at_budget(&mut self) {
        if let Some(cursor) = self.search_cursor.take() {
            self.diagnostic_settled = self
                .diagnostic_settled
                .saturating_add(cursor.forward_settled());
        }
        let reason = diagnostic_cutoff_detail(self.diagnostic_settled, self.diagnostic_checked);
        self.detail = Some(match self.detail.take() {
            Some(detail) => format!("{detail}; {reason}"),
            None => reason,
        });
        self.stage = RouteJobStage::Diagnostics;
    }

    pub(super) fn first_search_stopped_on_budget(
        preferred: &Result<CompactRoute, RouteError>,
        fallback: &Option<CompactFallbackRoute>,
    ) -> bool {
        matches!(preferred, Err(RouteError::BudgetExhausted))
            || matches!(
                fallback,
                Some(CompactFallbackRoute::Failed(RouteError::BudgetExhausted))
            )
    }

    pub(super) fn handle_strict_first_search(
        &mut self,
        preferred: Result<CompactRoute, RouteError>,
        fallback: Option<CompactFallbackRoute>,
        settled: usize,
    ) -> Result<(), RouteJobError> {
        if Self::first_search_stopped_on_budget(&preferred, &fallback) {
            self.record_budget_stop(settled);
        }
        if let Ok(route) = preferred {
            self.outcome = Some(RouteJobOutcome::Route(Box::new(route)));
            self.stage = RouteJobStage::Assess;
            return Ok(());
        }
        if let Some(CompactFallbackRoute::Routed(route)) = fallback {
            self.strict_fallback = Some(*route);
        }
        if self
            .request
            .candidate_goals
            .as_ref()
            .is_some_and(|goals| !goals.fallback().is_empty())
        {
            return self.prepare_goal_copy(
                RouteGoalCopy::CandidateFallback,
                RouteSearchPurpose::CandidateFallback,
            );
        }
        self.begin_fetchable_first()
    }

    pub(super) fn schedule_carry_diagnostics(&mut self) -> Result<(), RouteJobError> {
        if self.budget_settled.is_some() {
            self.prepare_goal_copy(RouteGoalCopy::Diagnostics, RouteSearchPurpose::Entrance)
        } else {
            self.schedule_search(RouteSearchPurpose::MissingCarry);
            Ok(())
        }
    }

    pub(super) fn handle_search(
        &mut self,
        search: SearchOutcome,
        settled: usize,
    ) -> Result<(), RouteJobError> {
        let cut_zone_search = matches!(
            &search,
            SearchOutcome::BlockingZones(Some(ZoneCause::Witness(_)))
        );
        if self.diagnostics_started && settled < self.search_settle_cap && !cut_zone_search {
            self.diagnostic_checked.record(self.search_purpose);
            if self.search_purpose == RouteSearchPurpose::Unresolved
                && self.preflights.actionable.is_none()
            {
                self.diagnostic_checked
                    .record(RouteSearchPurpose::Actionable);
            }
        }
        match self.search_purpose {
            RouteSearchPurpose::Strict
            | RouteSearchPurpose::StrictFirst
            | RouteSearchPurpose::CandidateFallback
            | RouteSearchPurpose::FetchableFirst
            | RouteSearchPurpose::UnknownGates => self.handle_route_search(search, settled),
            RouteSearchPurpose::MissingTarget
            | RouteSearchPurpose::MissingTargets
            | RouteSearchPurpose::MissingRoute
            | RouteSearchPurpose::MissingCarry => self.handle_missing_search(search),
            RouteSearchPurpose::BankAccess | RouteSearchPurpose::PostBank => {
                self.handle_bank_search(search)
            }
            RouteSearchPurpose::Blocking
            | RouteSearchPurpose::Actionable
            | RouteSearchPurpose::Unresolved
            | RouteSearchPurpose::Entrance => self.handle_diagnostic_search(search),
        }
    }

    /// Results of the searches that pick the route to take.
    fn handle_route_search(
        &mut self,
        search: SearchOutcome,
        settled: usize,
    ) -> Result<(), RouteJobError> {
        match (self.search_purpose, search) {
            (RouteSearchPurpose::Strict, SearchOutcome::Single { route }) => {
                self.handle_strict_single(route, settled);
                Ok(())
            }
            (RouteSearchPurpose::StrictFirst, SearchOutcome::First { search }) => {
                let (preferred, fallback) = search.into_routes();
                self.handle_strict_first_search(preferred, fallback, settled)
            }
            (RouteSearchPurpose::CandidateFallback, SearchOutcome::First { search }) => {
                let (preferred, fallback) = search.into_routes();
                if preferred.is_err() && Self::first_search_stopped_on_budget(&preferred, &fallback)
                {
                    self.record_budget_stop(settled);
                }
                self.strict_fallback = preferred.ok().or_else(|| match fallback {
                    Some(CompactFallbackRoute::Routed(route)) => Some(*route),
                    _ => None,
                });
                self.begin_fetchable_first()
            }
            (RouteSearchPurpose::FetchableFirst, SearchOutcome::First { search }) => {
                let (preferred, fallback) = search.into_routes();
                self.handle_fetchable_first_search(preferred, fallback)
            }
            (RouteSearchPurpose::UnknownGates, SearchOutcome::First { search }) => {
                let (preferred, _) = search.into_routes();
                self.handle_unknown_gate_route(preferred);
                Ok(())
            }
            _ => Err(RouteJobError::ResultShape),
        }
    }

    fn handle_strict_single(&mut self, route: Result<CompactRoute, RouteError>, settled: usize) {
        match route {
            Ok(route) => {
                self.outcome = Some(RouteJobOutcome::Route(Box::new(route)));
                self.stage = RouteJobStage::Assess;
            }
            Err(RouteError::BudgetExhausted) => {
                self.record_budget_stop(settled);
                if self.request.opts.allow_bank_fetch {
                    self.schedule_search(RouteSearchPurpose::MissingTarget);
                } else {
                    self.finish_strict_searches();
                }
            }
            Err(RouteError::NoPath) if self.request.opts.allow_bank_fetch => {
                self.schedule_search(RouteSearchPurpose::MissingTarget);
            }
            Err(RouteError::NoPath) => self.finish_strict_searches(),
        }
    }

    fn handle_fetchable_first_search(
        &mut self,
        preferred: Result<CompactRoute, RouteError>,
        fallback: Option<CompactFallbackRoute>,
    ) -> Result<(), RouteJobError> {
        if let Ok(route) = preferred {
            self.selected_target = Some(route.destination());
            self.selected_route = Some(route);
            self.start_restore_fetchable(RouteRestoreNext::MissingRoute)?;
        } else if let Some(CompactFallbackRoute::Routed(route)) = fallback {
            self.selected_target = Some(route.destination());
            self.selected_route = Some(*route);
            self.start_restore_fetchable(RouteRestoreNext::MissingRoute)?;
        } else if let Some(route) = self.strict_fallback.take() {
            self.outcome = Some(RouteJobOutcome::Route(Box::new(route)));
            self.start_restore_fetchable(RouteRestoreNext::AssessRoute)?;
        } else {
            self.start_restore_fetchable(RouteRestoreNext::Diagnostics)?;
        }
        Ok(())
    }

    /// Results of the searches that find missing items for the route.
    fn handle_missing_search(&mut self, search: SearchOutcome) -> Result<(), RouteJobError> {
        match (self.search_purpose, search) {
            (RouteSearchPurpose::MissingTarget, SearchOutcome::MissingItemReqs(missing)) => {
                if let Some(missing) = missing.filter(|missing| !missing.is_empty()) {
                    self.missing_requirements = Some(missing);
                    self.selected_target = self.targets.get(self.target_index).copied();
                    self.begin_bank_planning()?;
                } else {
                    self.advance_target_after_bank_failure();
                }
                Ok(())
            }
            (RouteSearchPurpose::MissingTargets, SearchOutcome::MissingItemReqs(missing)) => {
                if let Some(missing) = missing {
                    self.missing_requirements = Some(missing);
                    self.begin_planning_rows()?;
                } else {
                    self.fetchable_rows_planned = false;
                    self.start_fetchable_overlay()?;
                }
                Ok(())
            }
            (
                RouteSearchPurpose::MissingRoute,
                SearchOutcome::MissingItemReqsForRoute { route, missing },
            ) => self.handle_missing_route_search(route, missing),
            (RouteSearchPurpose::MissingCarry, SearchOutcome::MissingItemReqs(missing)) => {
                self.missing_requirements = missing;
                self.missing_diag_index = 0;
                if self
                    .missing_requirements
                    .as_ref()
                    .is_some_and(|requirements| !requirements.is_empty())
                {
                    self.stage = RouteJobStage::Diagnostics;
                    Ok(())
                } else {
                    self.prepare_goal_copy(RouteGoalCopy::Diagnostics, RouteSearchPurpose::Entrance)
                }
            }
            _ => Err(RouteJobError::ResultShape),
        }
    }

    fn handle_missing_route_search(
        &mut self,
        route: CompactRoute,
        missing: MissingRequirements,
    ) -> Result<(), RouteJobError> {
        self.selected_route = Some(route);
        self.missing_requirements = Some(missing);
        match self.missing_requirements.as_ref() {
            Some(missing) if missing.is_empty() => {
                let route = self
                    .selected_route
                    .take()
                    .ok_or(RouteJobError::ResultShape)?;
                self.outcome = Some(RouteJobOutcome::Route(Box::new(route)));
                self.stage = RouteJobStage::Assess;
            }
            Some(_) => {
                self.selected_route = None;
                self.begin_bank_planning()?;
            }
            None => self.advance_target_after_bank_failure(),
        }
        Ok(())
    }

    /// Results of the searches that plan a bank fetch.
    fn handle_bank_search(&mut self, search: SearchOutcome) -> Result<(), RouteJobError> {
        match (self.search_purpose, search) {
            (RouteSearchPurpose::BankAccess, SearchOutcome::First { search }) => {
                let (route, _) = search.into_routes();
                if let Ok(route) = route {
                    self.apply_bank_access_route(route)
                } else {
                    self.advance_target_after_bank_failure();
                    Ok(())
                }
            }
            (RouteSearchPurpose::PostBank, SearchOutcome::Single { route }) => {
                if let Ok(final_route) = route {
                    self.finish_bank_plan(final_route)
                } else {
                    self.advance_target_after_bank_failure();
                    Ok(())
                }
            }
            _ => Err(RouteJobError::ResultShape),
        }
    }

    fn apply_bank_access_route(&mut self, route: CompactRoute) -> Result<(), RouteJobError> {
        let cursor = self
            .bank_cursor
            .as_mut()
            .ok_or(RouteJobError::ResultShape)?;
        if !cursor.select_access(route.destination()) {
            return Err(RouteJobError::ResultShape);
        }
        let plan = self
            .bank_cursor
            .take()
            .and_then(|mut cursor| cursor.take_plan())
            .ok_or(RouteJobError::ResultShape)?;
        self.bank_plan = Some(plan);
        self.bank_plan_capture_step = 0;
        self.bank_access_route = Some(route);
        self.bank_plan_apply_step = 0;
        self.stage = RouteJobStage::ApplyBankPlan;
        Ok(())
    }

    /// Moves a planned bank fetch into its outcome, then copies its avoid set.
    fn finish_bank_plan(&mut self, final_route: CompactRoute) -> Result<(), RouteJobError> {
        let plan = self.bank_plan.take().ok_or(RouteJobError::ResultShape)?;
        let route = self.bank_access_route.take();
        let steps = plan.into_steps().into();
        self.bank_undo = Vec::new();
        self.bank_undo_reserved = false;
        self.bank_apply_reserved = false;
        self.bank_plan_capture_step = 0;
        self.planned_rows = None;
        self.fetchable_rows = None;
        self.outcome = Some(RouteJobOutcome::Bank(Box::new(BankRouteOutcome {
            steps,
            route,
            final_route,
        })));
        self.prepare_bank_avoid_copy()
    }

    /// Results of the searches that diagnose why a route failed.
    fn handle_diagnostic_search(&mut self, search: SearchOutcome) -> Result<(), RouteJobError> {
        match self.search_purpose {
            RouteSearchPurpose::Blocking | RouteSearchPurpose::Actionable => {
                self.handle_gate_diagnosis(search)
            }
            RouteSearchPurpose::Unresolved | RouteSearchPurpose::Entrance => {
                self.handle_unresolved_diagnosis(search)
            }
            _ => Err(RouteJobError::ResultShape),
        }
    }

    /// Blocking zones end the diagnosis; actionable gates start the missing-carry
    /// search, or move to the unresolved-gate search when none remain.
    fn handle_gate_diagnosis(&mut self, search: SearchOutcome) -> Result<(), RouteJobError> {
        match (self.search_purpose, search) {
            (RouteSearchPurpose::Blocking, SearchOutcome::BlockingZones(cause)) => {
                self.handle_blocking_result(cause)
            }
            (RouteSearchPurpose::Actionable, SearchOutcome::ActionableQuestGates(result)) => {
                match result {
                    Some(gates) if !gates.is_empty() => {
                        self.native_failure =
                            Some(script::native::WalkEnd::NeedsStep(Arc::from(gates)));
                        self.schedule_search(RouteSearchPurpose::MissingCarry);
                    }
                    _ => {
                        self.prepare_goal_copy(
                            RouteGoalCopy::Diagnostics,
                            RouteSearchPurpose::Unresolved,
                        )?;
                    }
                }
                Ok(())
            }
            _ => Err(RouteJobError::ResultShape),
        }
    }

    /// Unresolved gates start the fallback search that admits them, keeping
    /// their evidence as the walk's end if it finds no route; an entrance
    /// requirement blocks it, and none sends diagnosis to the blocking search.
    fn handle_unresolved_diagnosis(&mut self, search: SearchOutcome) -> Result<(), RouteJobError> {
        match (self.search_purpose, search) {
            (RouteSearchPurpose::Unresolved, SearchOutcome::UnresolvedQuestGates(result)) => {
                match result {
                    Some(gates) if !gates.is_empty() => {
                        self.native_failure =
                            Some(script::native::WalkEnd::NeedsEvidence(Arc::from(gates)));
                        self.admit_unknown_quest_gates()?;
                        return self.prepare_goal_copy(
                            RouteGoalCopy::Diagnostics,
                            RouteSearchPurpose::UnknownGates,
                        );
                    }
                    _ if self.budget_settled.is_some() => {
                        self.native_failure = Some(script::native::WalkEnd::Refused);
                    }
                    _ => self.native_failure = Some(script::native::WalkEnd::NoPath),
                }
                self.stage = RouteJobStage::Diagnostics;
                Ok(())
            }
            (RouteSearchPurpose::Entrance, SearchOutcome::EntranceRequirements(requirement)) => {
                if let Some(requirement) = requirement {
                    self.native_failure = Some(script::native::WalkEnd::Blocked);
                    self.detail = Some(requirement.to_string());
                    self.stage = RouteJobStage::Diagnostics;
                    Ok(())
                } else {
                    self.prepare_goal_copy(RouteGoalCopy::Diagnostics, RouteSearchPurpose::Blocking)
                }
            }
            _ => Err(RouteJobError::ResultShape),
        }
    }

    /// Switches the job's state to the fallback that crosses `Unknown` quest
    /// gates. The search leaves diagnosis, so it spends the full node budget
    /// of a route search rather than the diagnosis allowance left over.
    fn admit_unknown_quest_gates(&mut self) -> Result<(), RouteJobError> {
        if let Some(state) = Arc::get_mut(&mut self.state) {
            state.admit_unknown_quest_gates = true;
        } else {
            let mut state = crate::script_runtime::try_clone_world_state(&self.state)
                .map_err(|_| RouteJobError::Allocation)?;
            state.admit_unknown_quest_gates = true;
            self.state = Arc::new(state);
        }
        self.diagnostics_started = false;
        Ok(())
    }

    /// A route through `Unknown` gates is the walk; none keeps the gates'
    /// evidence as the walk's end.
    fn handle_unknown_gate_route(&mut self, route: Result<CompactRoute, RouteError>) {
        if let Ok(route) = route {
            self.native_failure = None;
            self.outcome = Some(RouteJobOutcome::Route(Box::new(route)));
            self.stage = RouteJobStage::Assess;
        } else {
            self.stage = RouteJobStage::Diagnostics;
        }
    }

    fn handle_blocking_result(&mut self, cause: Option<ZoneCause>) -> Result<(), RouteJobError> {
        match cause {
            Some(ZoneCause::Proven(keys)) if !keys.is_empty() => self.blocked = keys,
            Some(ZoneCause::Witness(keys)) => self.zone_hint = keys,
            _ => {}
        }
        if self.kind.as_ref().is_some_and(|kind| match kind {
            RouteDemandKind::Walk { authority } => {
                authority.is_some() || self.request.request_id != 0
            }
            RouteDemandKind::Advisory { .. } => false,
        }) {
            if self.blocked.is_empty() {
                let next = if self.preflights.actionable.is_some() {
                    RouteSearchPurpose::Actionable
                } else {
                    RouteSearchPurpose::Unresolved
                };
                self.prepare_goal_copy(RouteGoalCopy::Diagnostics, next)?;
            } else {
                self.native_failure = Some(script::native::WalkEnd::Refused);
                self.stage = RouteJobStage::Diagnostics;
            }
        } else {
            self.stage = RouteJobStage::Diagnostics;
        }
        Ok(())
    }
}
