use super::*;

impl RouteJob {
    pub(super) fn start_search(&mut self) -> Result<bool, RouteJobError> {
        if !self.search_avoid_started {
            self.search_avoid
                .try_reserve_exact(self.request.avoid().len())
                .map_err(|_| RouteJobError::Allocation)?;
            self.search_avoid_index = 0;
            self.search_avoid_started = true;
            if !self.request.avoid().is_empty() {
                self.stage = RouteJobStage::CopyAvoid;
                return Ok(false);
            }
        }
        let avoid = std::mem::take(&mut self.search_avoid).into_boxed_slice();
        self.search_avoid_started = false;
        let options = route_search_options(&self.request);
        let max_settles = self.search_cap();
        self.search_settle_cap = max_settles;
        let single_preflight = if self.search_purpose == RouteSearchPurpose::PostBank {
            self.preflights.post_bank_single
        } else {
            self.preflights.single
        };
        let search = match self.search_purpose {
            RouteSearchPurpose::Strict => {
                let Some(target) = self.targets.get(self.target_index).copied() else {
                    self.begin_diagnostics();
                    return Ok(true);
                };
                SearchCursor::new_preflighted(
                    SearchRequest::Single {
                        from: self.request.from,
                        to: target,
                        options,
                        avoid,
                        max_settles,
                    },
                    self.lease.clone(),
                    Arc::clone(&self.state),
                    single_preflight,
                )
                .map_err(|_| RouteJobError::Search)?
            }
            RouteSearchPurpose::StrictFirst
            | RouteSearchPurpose::CandidateFallback
            | RouteSearchPurpose::FetchableFirst => SearchCursor::new_preflighted(
                SearchRequest::First {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    fallback: std::mem::take(&mut self.fallback_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                },
                self.lease.clone(),
                Arc::clone(&self.state),
                self.preflights.first,
            )
            .map_err(|_| RouteJobError::Search)?,
            RouteSearchPurpose::MissingTarget | RouteSearchPurpose::MissingCarry => {
                let target = if self.search_purpose == RouteSearchPurpose::MissingCarry {
                    self.request.to
                } else {
                    self.targets
                        .get(self.target_index)
                        .copied()
                        .ok_or(RouteJobError::ResultShape)?
                };
                SearchCursor::new_preflighted(
                    SearchRequest::MissingItemReqs {
                        from: self.request.from,
                        targets: Box::from([target]),
                        fallback: Box::default(),
                        options,
                        avoid,
                        max_settles,
                    },
                    self.lease.clone(),
                    Arc::clone(&self.state),
                    self.preflights.missing,
                )
                .map_err(|_| RouteJobError::Search)?
            }
            RouteSearchPurpose::MissingTargets => SearchCursor::new_preflighted(
                SearchRequest::MissingItemReqs {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    fallback: std::mem::take(&mut self.fallback_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                },
                self.lease.clone(),
                Arc::clone(&self.state),
                self.preflights.missing,
            )
            .map_err(|_| RouteJobError::Search)?,
            RouteSearchPurpose::MissingRoute => {
                let route = self
                    .selected_route
                    .take()
                    .ok_or(RouteJobError::ResultShape)?;
                SearchCursor::new_preflighted(
                    SearchRequest::MissingItemReqsForRoute { route },
                    self.lease.clone(),
                    Arc::clone(&self.state),
                    self.preflights.missing_route,
                )
                .map_err(|_| RouteJobError::Search)?
            }
            RouteSearchPurpose::BankAccess => {
                let strict_options = strict_bank_access_options(options);
                let targets = self
                    .bank_cursor
                    .as_mut()
                    .ok_or(RouteJobError::ResultShape)?
                    .take_access_targets();
                if targets.is_empty() {
                    return Err(RouteJobError::ResultShape);
                }
                SearchCursor::new_preflighted(
                    SearchRequest::First {
                        from: self.request.from,
                        targets,
                        fallback: Box::default(),
                        options: strict_options,
                        avoid,
                        max_settles,
                    },
                    self.lease.clone(),
                    Arc::clone(&self.state),
                    self.preflights.bank_access_first,
                )
                .map_err(|_| RouteJobError::Search)?
            }
            RouteSearchPurpose::PostBank => {
                let target = self.selected_target.ok_or(RouteJobError::ResultShape)?;
                let mut strict_options = options;
                strict_options.allow_bank_fetch = false;
                SearchCursor::new_preflighted(
                    SearchRequest::Single {
                        from: self.request.from,
                        to: target,
                        options: strict_options,
                        avoid,
                        max_settles,
                    },
                    self.lease.clone(),
                    Arc::clone(&self.state),
                    single_preflight,
                )
                .map_err(|_| RouteJobError::Search)?
            }
            RouteSearchPurpose::Blocking => {
                let diagnosis = route_blocker_diagnosis(&self.request);
                let target_count = self.targets.len();
                let zone_count = self
                    .request
                    .world
                    .graph
                    .zones
                    .as_ref()
                    .map_or(0, |zones| zones.zones().len());
                let mut endpoints = [self.request.from, self.request.to];
                if target_count == 1 {
                    endpoints[1] = self.targets[0];
                }
                let attribution_endpoints = match diagnosis {
                    BlockerDiagnosis::SingleTarget => endpoints.as_slice(),
                    BlockerDiagnosis::FirstGoal => &endpoints[..1],
                };
                let zone_filter = ZoneFilterOwned::new(
                    zone_count,
                    self.request.admission.input.combat.map(i32::from),
                    attribution_endpoints,
                    options.zones,
                )
                .map_err(|_| RouteJobError::Allocation)?;
                SearchCursor::new_preflighted(
                    SearchRequest::BlockingZones {
                        from: self.request.from,
                        targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                        diagnosis,
                        options,
                        avoid,
                        max_settles,
                        zone_filter,
                    },
                    self.lease.clone(),
                    Arc::clone(&self.state),
                    self.preflights.blocking,
                )
                .map_err(|_| RouteJobError::Search)?
            }
            RouteSearchPurpose::Unresolved => SearchCursor::new_preflighted(
                SearchRequest::UnresolvedQuestGates {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                },
                self.lease.clone(),
                Arc::clone(&self.state),
                self.preflights.unresolved,
            )
            .map_err(|_| RouteJobError::Search)?,
            RouteSearchPurpose::Actionable => SearchCursor::new_preflighted(
                SearchRequest::ActionableQuestGates {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                    relaxation: nav_planner::router::GateRelaxation::EstablishableFalse,
                },
                self.lease.clone(),
                Arc::clone(&self.state),
                self.preflights.actionable.ok_or(RouteJobError::Search)?,
            )
            .map_err(|_| RouteJobError::Search)?,
            RouteSearchPurpose::Entrance => SearchCursor::new_preflighted(
                SearchRequest::EntranceRequirements {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                },
                self.lease.clone(),
                Arc::clone(&self.state),
                self.preflights.entrance,
            )
            .map_err(|_| RouteJobError::Search)?,
        };
        self.search_cursor = Some(search);
        Ok(true)
    }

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
        // Diagnosis cannot change the failed strict route. Share one finite
        // allowance across all post-failure searches.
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
        // Preserve any gate, evidence or carry diagnosis that already finished.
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
            self.outcome = Some(RouteJobOutcome::Route(route));
            self.stage = RouteJobStage::Assess;
            return Ok(());
        }
        if let Some(CompactFallbackRoute::Routed(route)) = fallback {
            self.strict_fallback = Some(route);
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
        match (self.search_purpose, search) {
            (RouteSearchPurpose::Strict, SearchOutcome::Single { route }) => match route {
                Ok(route) => {
                    self.outcome = Some(RouteJobOutcome::Route(route));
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
            },
            (RouteSearchPurpose::StrictFirst, SearchOutcome::First { search }) => {
                let (preferred, fallback) = search.into_routes();
                self.handle_strict_first_search(preferred, fallback, settled)?;
            }
            (RouteSearchPurpose::CandidateFallback, SearchOutcome::First { search }) => {
                let (preferred, fallback) = search.into_routes();
                if preferred.is_err() && Self::first_search_stopped_on_budget(&preferred, &fallback)
                {
                    self.record_budget_stop(settled);
                }
                self.strict_fallback = preferred.ok().or_else(|| match fallback {
                    Some(CompactFallbackRoute::Routed(route)) => Some(route),
                    _ => None,
                });
                self.begin_fetchable_first()?;
            }
            (RouteSearchPurpose::MissingTarget, SearchOutcome::MissingItemReqs(missing)) => {
                if let Some(missing) = missing.filter(|missing| !missing.is_empty()) {
                    self.missing_requirements = Some(missing);
                    self.selected_target = self.targets.get(self.target_index).copied();
                    self.begin_bank_planning()?;
                } else {
                    self.advance_target_after_bank_failure();
                }
            }
            (RouteSearchPurpose::MissingTargets, SearchOutcome::MissingItemReqs(missing)) => {
                if let Some(missing) = missing {
                    self.missing_requirements = Some(missing);
                    self.begin_planning_rows()?;
                } else {
                    self.fetchable_rows_planned = false;
                    self.start_fetchable_overlay()?;
                }
            }
            (
                RouteSearchPurpose::MissingRoute,
                SearchOutcome::MissingItemReqsForRoute { route, missing },
            ) => {
                self.selected_route = Some(route);
                self.missing_requirements = Some(missing);
                match self.missing_requirements.as_ref() {
                    Some(missing) if missing.is_empty() => {
                        let route = self
                            .selected_route
                            .take()
                            .ok_or(RouteJobError::ResultShape)?;
                        self.outcome = Some(RouteJobOutcome::Route(route));
                        self.stage = RouteJobStage::Assess;
                    }
                    Some(_) => {
                        self.selected_route = None;
                        self.begin_bank_planning()?;
                    }
                    None => self.advance_target_after_bank_failure(),
                }
            }
            (RouteSearchPurpose::BankAccess, SearchOutcome::First { search }) => {
                let (route, _) = search.into_routes();
                if let Ok(route) = route {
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
                } else {
                    self.advance_target_after_bank_failure();
                }
            }
            (RouteSearchPurpose::PostBank, SearchOutcome::Single { route }) => {
                if let Ok(final_route) = route {
                    let plan = self.bank_plan.take().ok_or(RouteJobError::ResultShape)?;
                    let route = self.bank_access_route.take();
                    let steps = plan.into_steps().into();
                    self.bank_undo = Vec::new();
                    self.bank_undo_reserved = false;
                    self.bank_apply_reserved = false;
                    self.bank_plan_capture_step = 0;
                    self.planned_rows = None;
                    self.fetchable_rows = None;
                    self.outcome = Some(RouteJobOutcome::Bank {
                        steps,
                        route,
                        final_route,
                    });
                    self.prepare_bank_avoid_copy()?;
                } else {
                    self.advance_target_after_bank_failure();
                }
            }
            (RouteSearchPurpose::FetchableFirst, SearchOutcome::First { search }) => {
                let (preferred, fallback) = search.into_routes();
                if let Ok(route) = preferred {
                    self.selected_target = Some(route.destination());
                    self.selected_route = Some(route);
                    self.start_restore_fetchable(RouteRestoreNext::MissingRoute)?;
                } else if let Some(CompactFallbackRoute::Routed(route)) = fallback {
                    self.selected_target = Some(route.destination());
                    self.selected_route = Some(route);
                    self.start_restore_fetchable(RouteRestoreNext::MissingRoute)?;
                } else if let Some(route) = self.strict_fallback.take() {
                    self.outcome = Some(RouteJobOutcome::Route(route));
                    self.start_restore_fetchable(RouteRestoreNext::AssessRoute)?;
                } else {
                    self.start_restore_fetchable(RouteRestoreNext::Diagnostics)?;
                }
            }
            (RouteSearchPurpose::Blocking, SearchOutcome::BlockingZones(cause)) => {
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
            }
            (RouteSearchPurpose::Unresolved, SearchOutcome::UnresolvedQuestGates(result)) => {
                self.native_failure = Some(match result {
                    Some(gates) if !gates.is_empty() => {
                        script::native::WalkEnd::NeedsEvidence(Arc::from(gates))
                    }
                    _ if self.budget_settled.is_some() => script::native::WalkEnd::Refused,
                    _ => script::native::WalkEnd::NoPath,
                });
                self.stage = RouteJobStage::Diagnostics;
            }
            (RouteSearchPurpose::MissingCarry, SearchOutcome::MissingItemReqs(missing)) => {
                self.missing_requirements = missing;
                self.missing_diag_index = 0;
                if self
                    .missing_requirements
                    .as_ref()
                    .is_some_and(|requirements| !requirements.is_empty())
                {
                    // A concrete item shortfall is actionable by both the user
                    // and compat recovery. Broader searches add no useful cause.
                    self.stage = RouteJobStage::Diagnostics;
                } else {
                    self.prepare_goal_copy(
                        RouteGoalCopy::Diagnostics,
                        RouteSearchPurpose::Entrance,
                    )?;
                }
            }
            (RouteSearchPurpose::Entrance, SearchOutcome::EntranceRequirements(requirement)) => {
                if let Some(requirement) = requirement {
                    self.native_failure = Some(script::native::WalkEnd::Blocked);
                    self.detail = Some(requirement.to_string());
                    self.stage = RouteJobStage::Diagnostics;
                } else {
                    self.prepare_goal_copy(
                        RouteGoalCopy::Diagnostics,
                        RouteSearchPurpose::Blocking,
                    )?;
                }
            }
            _ => return Err(RouteJobError::ResultShape),
        }
        Ok(())
    }
}
