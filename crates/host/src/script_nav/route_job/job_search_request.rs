use super::*;
use nav_planner::contract::AvoidRect;
use nav_planner::router::BlockerDiagnosis;
use nav_planner::router::SearchCursor;
use nav_planner::router::SearchPreflight;
use nav_planner::router::SearchRequest;
use nav_planner::zones::ZoneFilterOwned;

/// Settings every search purpose shares; each purpose picks only its request shape.
struct SearchSettings {
    options: FindOptions,
    avoid: Box<[AvoidRect]>,
    max_settles: usize,
}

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
        let max_settles = self.search_cap();
        self.search_settle_cap = max_settles;
        let settings = SearchSettings {
            options: route_search_options(&self.request),
            avoid,
            max_settles,
        };
        let planned = match self.search_purpose {
            RouteSearchPurpose::MissingTarget
            | RouteSearchPurpose::MissingCarry
            | RouteSearchPurpose::MissingTargets
            | RouteSearchPurpose::Blocking
            | RouteSearchPurpose::Unresolved
            | RouteSearchPurpose::Actionable
            | RouteSearchPurpose::Entrance => self.missing_search_request(settings)?,
            _ => self.route_search_request(settings)?,
        };
        if let Some((request, preflight)) = planned {
            self.search_cursor = Some(
                SearchCursor::new_preflighted(
                    request,
                    self.lease.clone(),
                    Arc::clone(&self.state),
                    preflight,
                )
                .map_err(|_| RouteJobError::Search)?,
            );
        }
        Ok(true)
    }

    /// The request for a purpose that searches for a route to a goal.
    /// `None` means no target is left, so diagnosis has begun instead.
    fn route_search_request(
        &mut self,
        settings: SearchSettings,
    ) -> Result<Option<(SearchRequest, SearchPreflight)>, RouteJobError> {
        let SearchSettings {
            options,
            avoid,
            max_settles,
        } = settings;
        let planned = match self.search_purpose {
            RouteSearchPurpose::Strict => {
                let Some(target) = self.targets.get(self.target_index).copied() else {
                    self.begin_diagnostics();
                    return Ok(None);
                };
                (
                    SearchRequest::Single {
                        from: self.request.from,
                        to: target,
                        options,
                        avoid,
                        max_settles,
                    },
                    self.preflights.single,
                )
            }
            RouteSearchPurpose::StrictFirst
            | RouteSearchPurpose::CandidateFallback
            | RouteSearchPurpose::FetchableFirst
            | RouteSearchPurpose::UnknownGates => (
                SearchRequest::First {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    fallback: std::mem::take(&mut self.fallback_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                },
                self.preflights.first,
            ),
            RouteSearchPurpose::MissingRoute => {
                let route = self
                    .selected_route
                    .take()
                    .ok_or(RouteJobError::ResultShape)?;
                (
                    SearchRequest::MissingItemReqsForRoute { route },
                    self.preflights.missing_route,
                )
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
                (
                    SearchRequest::First {
                        from: self.request.from,
                        targets,
                        fallback: Box::default(),
                        options: strict_options,
                        avoid,
                        max_settles,
                    },
                    self.preflights.bank_access_first,
                )
            }
            RouteSearchPurpose::PostBank => {
                let target = self.selected_target.ok_or(RouteJobError::ResultShape)?;
                let mut strict_options = options;
                strict_options.allow_bank_fetch = false;
                (
                    SearchRequest::Single {
                        from: self.request.from,
                        to: target,
                        options: strict_options,
                        avoid,
                        max_settles,
                    },
                    self.preflights.post_bank_single,
                )
            }
            _ => return Err(RouteJobError::ResultShape),
        };
        Ok(Some(planned))
    }

    /// The request for a purpose that searches for missing items or
    /// diagnoses why a route failed.
    fn missing_search_request(
        &mut self,
        settings: SearchSettings,
    ) -> Result<Option<(SearchRequest, SearchPreflight)>, RouteJobError> {
        let SearchSettings {
            options,
            avoid,
            max_settles,
        } = settings;
        let planned = match self.search_purpose {
            RouteSearchPurpose::MissingTarget | RouteSearchPurpose::MissingCarry => {
                let target = if self.search_purpose == RouteSearchPurpose::MissingCarry {
                    self.request.to
                } else {
                    self.targets
                        .get(self.target_index)
                        .copied()
                        .ok_or(RouteJobError::ResultShape)?
                };
                (
                    SearchRequest::MissingItemReqs {
                        from: self.request.from,
                        targets: Box::from([target]),
                        fallback: Box::default(),
                        options,
                        avoid,
                        max_settles,
                    },
                    self.preflights.missing,
                )
            }
            RouteSearchPurpose::MissingTargets => (
                SearchRequest::MissingItemReqs {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    fallback: std::mem::take(&mut self.fallback_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                },
                self.preflights.missing,
            ),
            RouteSearchPurpose::Blocking => {
                self.blocking_search_request(options, avoid, max_settles)?
            }
            RouteSearchPurpose::Unresolved => (
                SearchRequest::UnresolvedQuestGates {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                },
                self.preflights.unresolved,
            ),
            RouteSearchPurpose::Actionable => (
                SearchRequest::ActionableQuestGates {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                    relaxation: nav_planner::router::GateRelaxation::EstablishableFalse,
                },
                self.preflights.actionable.ok_or(RouteJobError::Search)?,
            ),
            RouteSearchPurpose::Entrance => (
                SearchRequest::EntranceRequirements {
                    from: self.request.from,
                    targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                    options,
                    avoid,
                    max_settles,
                },
                self.preflights.entrance,
            ),
            _ => return Err(RouteJobError::ResultShape),
        };
        Ok(Some(planned))
    }

    /// Blocking-zone search: attributes the failure to the endpoints the
    /// diagnosis names, so zones outside them are not charged to the route.
    fn blocking_search_request(
        &mut self,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
    ) -> Result<(SearchRequest, SearchPreflight), RouteJobError> {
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
        Ok((
            SearchRequest::BlockingZones {
                from: self.request.from,
                targets: std::mem::take(&mut self.goal_copy).into_boxed_slice(),
                diagnosis,
                options,
                avoid,
                max_settles,
                zone_filter,
            },
            self.preflights.blocking,
        ))
    }
}
