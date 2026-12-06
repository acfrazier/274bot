use super::*;
use nav_planner::bank_fetch::BankStep;
use nav_planner::producer::lease as nav_lease;
use nav_planner::producer::OwnerResultReservation;
use nav_planner::router::AvoidRect;
use nav_planner::router::MissingRequirements;
use nav_planner::router::NODE_BUDGET;

impl RouteJob {
    pub(in super::super) fn prepare(
        name: &str,
        mut request: Box<ScriptRouteRequest>,
        kind: RouteDemandKind,
    ) -> Result<Self, RouteJobError> {
        let state = Self::prepared_state(&mut request)?;
        let basis_avoid: Arc<[AvoidRect]> = Arc::from(copy_boxed_slice(request.avoid())?);
        let lease = nav_lease(&request.world).map_err(|_| RouteJobError::Budget)?;
        let bank_rows_limit = request.bank.capacity();
        let thread_name = Self::route_thread_name(name);
        let (submission, preflights) = RouteSubmission::prepare(
            &request,
            &state,
            &lease,
            bank_rows_limit,
            0,
            thread_name.capacity(),
        )?;
        let target_cursor = RouteTargetCursor::new(&request)?;
        let search_mode = Self::route_search_mode(&request);
        let excluded_targets = Self::excluded_target_table(&request, search_mode)?;
        let first_fallback_enabled = Self::first_fallback_enabled(&request);
        let mut job = Self {
            revision: submission.revision,
            request,
            thread_name,
            kind: Some(kind),
            identity: None,
            admission_capacity: None,
            lease,
            basis_avoid,
            state,
            submission,
            preflights,
            bank_rows_limit,
            gap_custody: None,
            boundary_ready: false,
            stage: RouteJobStage::Targets,
            target_cursor: Some(target_cursor),
            target_sort_started: false,
            target_priority: None,
            arrival_future: None,
            targets: Vec::new(),
            first_preferred: Vec::new(),
            first_fallback_enabled,
            goal_copy: Vec::new(),
            fallback_copy: Vec::new(),
            goal_copy_index: 0,
            fallback_copy_index: 0,
            goal_copy_kind: RouteGoalCopy::None,
            search_cursor: None,
            search_purpose: if search_mode == RouteSearchMode::First {
                RouteSearchPurpose::StrictFirst
            } else {
                RouteSearchPurpose::Strict
            },
            search_avoid: Vec::new(),
            search_avoid_index: 0,
            search_avoid_started: false,
            search_mode,
            target_index: 0,
            excluded_targets,
            strict_fallback: None,
            selected_route: None,
            selected_target: None,
            missing_requirements: None,
            planning_cursor: None,
            planned_rows: None,
            bank_cursor: None,
            bank_plan: None,
            bank_plan_capture_step: 0,
            bank_apply_reserved: false,
            bank_plan_apply_step: 0,
            bank_undo_reserved: false,
            bank_undo: Vec::new(),
            bank_rollback_index: 0,
            bank_access_route: None,
            fetchable_cursor: None,
            fetchable_edges: None,
            fetchable_rows: None,
            fetchable_rows_planned: false,
            restore_next: None,
            fetchable_overlay_ready: false,
            bank_avoid_copy: Vec::new(),
            bank_avoid_index: 0,
            diagnostics_started: false,
            diagnostic_checked: DiagnosisChecks::default(),
            search_settle_cap: 0,
            diagnostic_settled: 0,
            #[cfg(test)]
            diagnostic_budget: DIAGNOSTIC_BUDGET,
            budget_settled: None,
            outcome: None,
            assessment_future: None,
            assessment: None,
            refusal: None,
            blocked: Box::default(),
            zone_hint: Box::default(),
            native_failure: None,
            detail: None,
            missing_diag_index: 0,
            missing: Vec::new(),
        };
        job.add_owned_input_to_submission()?;
        Ok(job)
    }

    /// The state the job reads: a private copy when it must carry a bank or
    /// prerequisite overlay, otherwise the shared snapshot.
    fn prepared_state(request: &mut ScriptRouteRequest) -> Result<Arc<WorldState>, RouteJobError> {
        let state = request
            .state
            .take()
            .unwrap_or_else(|| Arc::new(WorldState::empty()));
        if !(request.opts.allow_bank_fetch || request.prereq_catalog.is_some()) {
            return Ok(state);
        }
        let mut private = match Arc::try_unwrap(state) {
            Ok(state) => state,
            Err(shared) => crate::script_runtime::try_clone_world_state(&shared)
                .map_err(|_| RouteJobError::Allocation)?,
        };
        if let Some(catalog) = request.prereq_catalog.as_ref() {
            private.establishable = Some(catalog.establishable_windows());
        }
        Ok(Arc::new(private))
    }

    fn route_thread_name(name: &str) -> String {
        let mut thread_name = String::with_capacity("nav-find-".len() + name.len());
        thread_name.push_str("nav-find-");
        thread_name.push_str(name);
        thread_name
    }

    fn route_search_mode(request: &ScriptRouteRequest) -> RouteSearchMode {
        if request.candidate_goals.is_some()
            || (request.radius > 0
                && (request.arrival == ArrivalKind::Area
                    || request.live_geometry.is_some()
                    || (request.loc_id.is_none()
                        && !request.world.collision.standable(request.to))))
        {
            RouteSearchMode::First
        } else {
            RouteSearchMode::InOrder
        }
    }

    fn excluded_target_table(
        request: &ScriptRouteRequest,
        search_mode: RouteSearchMode,
    ) -> Result<std::collections::HashSet<WorldTile>, RouteJobError> {
        let mut excluded_targets = std::collections::HashSet::new();
        // Only a failed first-goal bank plan can exclude a destination.
        // Other requests never enter that transition and need no table.
        if request.opts.allow_bank_fetch && search_mode == RouteSearchMode::First {
            excluded_targets
                .try_reserve(RouteTargetCursor::capacity(request)?)
                .map_err(|_| RouteJobError::Allocation)?;
        }
        Ok(excluded_targets)
    }

    fn first_fallback_enabled(request: &ScriptRouteRequest) -> bool {
        request.radius > 0
            && request.loc_id.is_none()
            && request.arrival != ArrivalKind::Area
            && request.live_geometry.is_none()
            && !request.world.collision.standable(request.to)
    }

    pub(in super::super) fn submission(&self) -> &RouteSubmission {
        &self.submission
    }

    pub(super) fn record_missing_carry(&mut self, row: MissingCarry) -> Result<(), RouteJobError> {
        if row.count <= 0 {
            return Ok(());
        }
        let limit = self
            .preflights
            .missing
            .reservation()
            .max_missing_carry_ids
            .max(
                self.preflights
                    .missing_route
                    .reservation()
                    .max_missing_carry_ids,
            );
        if self.missing.len() >= limit {
            return Err(RouteJobError::ResultShape);
        }
        if self.missing.len() == self.missing.capacity() {
            // Successful searches need no supply-result allocation. Grow
            // only for real diagnosed rows, within the admitted result bound.
            let capacity = self.missing.capacity().saturating_mul(2).max(4).min(limit);
            self.missing
                .try_reserve_exact(capacity - self.missing.len())
                .map_err(|_| RouteJobError::Allocation)?;
        }
        self.missing.push(row);
        Ok(())
    }

    pub(super) fn extra_retained_bytes(&self) -> Option<usize> {
        route_excluded_target_bytes(self.excluded_targets.capacity())?
            .checked_add(self.collection_retained_bytes()?)?
            .checked_add(self.route_plan_retained_bytes()?)?
            .checked_add(self.fetchable_failure_retained_bytes()?)?
            .checked_add(self.outcome_retained_bytes()?)
    }

    fn collection_retained_bytes(&self) -> Option<usize> {
        let mut bytes: usize = 0;
        for allocation in [
            route_vec_bytes(&self.targets)?,
            route_vec_bytes(&self.first_preferred)?,
            route_vec_bytes(&self.goal_copy)?,
            route_vec_bytes(&self.fallback_copy)?,
            route_vec_bytes(&self.search_avoid)?,
            route_vec_bytes(&self.bank_avoid_copy)?,
            route_vec_bytes(&self.bank_undo)?,
            route_vec_bytes(&self.missing)?,
            self.blocked
                .len()
                .checked_mul(std::mem::size_of::<ZoneKey>())?,
            self.zone_hint
                .len()
                .checked_mul(std::mem::size_of::<ZoneKey>())?,
        ] {
            bytes = bytes.checked_add(allocation)?;
        }
        if let Some(cursor) = &self.target_cursor {
            bytes = bytes.checked_add(route_vec_bytes(&cursor.targets)?)?;
        }
        Some(bytes)
    }

    fn route_plan_retained_bytes(&self) -> Option<usize> {
        let mut bytes: usize = 0;
        for route in [
            self.strict_fallback.as_ref(),
            self.selected_route.as_ref(),
            self.bank_access_route.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            bytes = bytes.checked_add(route.try_retained_bytes()?)?;
        }
        if let Some(missing) = &self.missing_requirements {
            bytes = bytes.checked_add(missing.try_retained_bytes()?)?;
        }
        for rows in [self.planned_rows.as_ref(), self.fetchable_rows.as_ref()]
            .into_iter()
            .flatten()
        {
            bytes = bytes.checked_add(route_vec_bytes(rows)?)?;
        }
        if let Some(cursor) = &self.planning_cursor {
            bytes = bytes.checked_add(cursor.retained_bytes())?;
        }
        if let Some(cursor) = &self.bank_cursor {
            bytes = bytes.checked_add(cursor.retained_bytes())?;
        }
        if let Some(plan) = &self.bank_plan {
            bytes = bytes.checked_add(plan.retained_bytes())?;
        }
        Some(bytes)
    }

    fn fetchable_failure_retained_bytes(&self) -> Option<usize> {
        let mut bytes: usize = 0;
        if let Some(cursor) = &self.fetchable_cursor {
            bytes = bytes.checked_add(cursor.retained_bytes()?)?;
        }
        if let Some(edges) = &self.fetchable_edges {
            bytes = bytes.checked_add(edges.retained_bytes())?;
        }
        if let Some(detail) = &self.detail {
            bytes = bytes.checked_add(detail.capacity())?;
        }
        if let Some(script::native::WalkEnd::NeedsEvidence(gates)) = &self.native_failure {
            bytes = bytes.checked_add(Self::walk_gate_list_bytes(gates.as_ref())?)?;
        }
        if let Some(script::native::WalkEnd::NeedsStep(gates)) = &self.native_failure {
            bytes = bytes.checked_add(Self::walk_gate_list_bytes(gates.as_ref())?)?;
        }
        Some(bytes)
    }

    fn outcome_retained_bytes(&self) -> Option<usize> {
        let mut bytes: usize = 0;
        match &self.outcome {
            Some(RouteJobOutcome::Route(route)) => {
                bytes = bytes.checked_add(route.try_retained_bytes()?)?;
            }
            Some(RouteJobOutcome::Bank {
                steps,
                route,
                final_route,
            }) => {
                if let Some(route) = route {
                    bytes = bytes.checked_add(route.try_retained_bytes()?)?;
                }
                bytes = bytes.checked_add(final_route.try_retained_bytes()?)?;
                bytes = bytes.checked_add(
                    steps
                        .capacity()
                        .checked_mul(std::mem::size_of::<BankStep>())?,
                )?;
            }
            Some(RouteJobOutcome::NoPath) | None => {}
        }
        Some(bytes)
    }

    /// Bytes of a walk-end gate list: the list itself plus the two atomic
    /// counters it carries beside it.
    fn walk_gate_list_bytes<T: ?Sized>(gates: &T) -> Option<usize> {
        std::mem::size_of_val(gates)
            .checked_add(std::mem::size_of::<[std::sync::atomic::AtomicUsize; 2]>())
    }

    pub(in super::super) fn owned_retained_bytes(&self) -> Option<usize> {
        route_capture_bytes(&self.request, &self.state, self.thread_name.capacity())?
            .checked_add(self.extra_retained_bytes()?)
    }

    pub(super) fn add_owned_input_to_submission(&mut self) -> Result<(), RouteJobError> {
        let candidate_bytes = RouteTargetCursor::capacity(&self.request)?
            .checked_mul(std::mem::size_of::<WorldTile>())
            .ok_or(RouteJobError::Budget)?;
        let target_bytes = route_vec_bytes(&self.targets).ok_or(RouteJobError::Budget)?;
        let cursor_bytes = self
            .target_cursor
            .as_ref()
            .map_or(Some(0), |cursor| route_vec_bytes(&cursor.targets))
            .ok_or(RouteJobError::Budget)?;
        let reserved_candidates = target_bytes
            .checked_add(cursor_bytes)
            .ok_or(RouteJobError::Budget)?
            .min(candidate_bytes);
        // Actual target storage consumes the candidate input reservation.
        // Any storage beyond that reservation remains additional input.
        let extra = self
            .extra_retained_bytes()
            .and_then(|bytes| bytes.checked_sub(reserved_candidates))
            .and_then(|bytes| bytes.checked_add(OwnerResultReservation::storage_bytes()))
            .ok_or(RouteJobError::Budget)?;
        self.submission.input_bytes = self
            .submission
            .input_bytes
            .checked_add(extra)
            .ok_or(RouteJobError::Budget)?;
        let charge = <RouteWorkSpec as api::work::WorkFamilySpec>::charge(&self.submission);
        if charge.total_bytes().ok_or(RouteJobError::Budget)? > ROUTE_WORK_LIMIT_BYTES {
            return Err(RouteJobError::Budget);
        }
        Ok(())
    }

    pub(in super::super) fn prepare_continuation(&mut self) -> Result<(), RouteJobError> {
        let revision = self.revision.next().ok_or(RouteJobError::Budget)?;
        let (mut submission, preflights) = RouteSubmission::prepare(
            &self.request,
            &self.state,
            &self.lease,
            self.bank_rows_limit,
            self.submission.plan_item_rows.max(
                self.missing_requirements
                    .as_ref()
                    .map_or(0, MissingRequirements::len),
            ),
            self.thread_name.capacity(),
        )?;
        submission.revision = revision;
        self.revision = revision;
        self.submission = submission;
        self.preflights = preflights;
        self.add_owned_input_to_submission()
    }

    pub(in super::super) fn generation(&self) -> u64 {
        self.request.generation
    }

    pub(in super::super) fn request_id(&self) -> u64 {
        self.request.request_id
    }

    pub(super) fn advance_targets(&mut self) -> bool {
        let Some(mut cursor) = self.target_cursor.take() else {
            return true;
        };
        let finished = if let Some(priority) = self.target_priority.as_mut() {
            priority.advance(&mut cursor.targets)
        } else if cursor.advance(&self.request) {
            if !self.target_sort_started {
                cursor.start_sort();
                self.target_sort_started = true;
                false
            } else if let Some(priority) = RouteTargetPriority::new(&self.request) {
                self.target_priority = Some(priority);
                false
            } else {
                true
            }
        } else {
            false
        };
        if finished {
            self.target_priority = None;
            self.targets = std::mem::take(&mut cursor.targets);
        } else {
            self.target_cursor = Some(cursor);
        }
        finished
    }

    pub(super) fn start_arrival_filter(&mut self) -> Result<(), RouteJobError> {
        if !arrival_filter_needed(&self.request) {
            return self.prepare_search_targets();
        }
        let collision = &self.request.world.collision;
        let bounds = api::query::ArrivalCollisionBounds::new(
            collision.origin.x,
            collision.origin.z,
            collision.width,
            collision.height,
        )
        .ok_or(RouteJobError::Budget)?;
        let future = route_arrival_filter_future(
            Arc::clone(&self.request.world),
            std::mem::take(&mut self.targets),
            self.request.to,
            self.request.radius,
            bounds,
            crate::admission::route_yield_unit,
        );
        self.arrival_future = Some(Box::pin(future));
        self.stage = RouteJobStage::Arrival;
        Ok(())
    }

    pub(super) fn prepare_search_targets(&mut self) -> Result<(), RouteJobError> {
        if self.search_mode == RouteSearchMode::First {
            if self.first_fallback_enabled {
                self.first_preferred
                    .try_reserve_exact(4)
                    .map_err(|_| RouteJobError::Allocation)?;
                for stand in api::query::arrival_stands(
                    self.request.to,
                    |stand| self.request.world.collision.standable(stand),
                    |stand| {
                        Some(self.request.world.collision.walkable_word(
                            stand.x,
                            stand.z,
                            stand.level,
                        ) as i32)
                    },
                ) {
                    self.first_preferred.push(stand);
                }
            }
            self.prepare_goal_copy(RouteGoalCopy::First, RouteSearchPurpose::StrictFirst)
        } else {
            self.search_purpose = RouteSearchPurpose::Strict;
            self.stage = RouteJobStage::Search;
            Ok(())
        }
    }

    pub(super) fn goal_copy_sources(&self, kind: RouteGoalCopy) -> (&[WorldTile], &[WorldTile]) {
        if let Some(goals) = &self.request.candidate_goals {
            return Self::candidate_goal_copy_sources(
                &self.targets,
                self.strict_fallback.is_some(),
                goals,
                kind,
            );
        }
        self.request_goal_copy_sources(kind)
    }

    /// Goal tiers for a request that names candidate goals.
    fn candidate_goal_copy_sources<'a>(
        targets: &'a [WorldTile],
        has_strict_fallback: bool,
        goals: &'a script::native::WalkGoals,
        kind: RouteGoalCopy,
    ) -> (&'a [WorldTile], &'a [WorldTile]) {
        match kind {
            // A safe wider goal must not suppress the preferred tier's
            // own-zone completion. Run candidate tiers separately.
            RouteGoalCopy::First => (goals.preferred(), &[]),
            RouteGoalCopy::Missing | RouteGoalCopy::Fetchable => (
                goals.preferred(),
                if has_strict_fallback {
                    &[]
                } else {
                    goals.fallback()
                },
            ),
            RouteGoalCopy::CandidateFallback => (goals.fallback(), &[]),
            RouteGoalCopy::Diagnostics => (targets, &[]),
            RouteGoalCopy::None => (&[], &[]),
        }
    }

    /// Goal tiers for a request without candidate goals: the first-goal
    /// fallback tier, or the plain target list.
    fn request_goal_copy_sources(&self, kind: RouteGoalCopy) -> (&[WorldTile], &[WorldTile]) {
        match kind {
            RouteGoalCopy::None => (&[], &[]),
            RouteGoalCopy::CandidateFallback => unreachable!("candidate request required"),
            RouteGoalCopy::Diagnostics => (&self.targets, &[]),
            RouteGoalCopy::First | RouteGoalCopy::Missing | RouteGoalCopy::Fetchable => {
                let primary = if self.first_fallback_enabled {
                    self.first_preferred.as_slice()
                } else {
                    self.targets.as_slice()
                };
                let fallback = if self.first_fallback_enabled
                    && (kind == RouteGoalCopy::First || self.strict_fallback.is_none())
                {
                    self.targets.as_slice()
                } else {
                    &[]
                };
                (primary, fallback)
            }
        }
    }

    pub(super) fn prepare_goal_copy(
        &mut self,
        kind: RouteGoalCopy,
        purpose: RouteSearchPurpose,
    ) -> Result<(), RouteJobError> {
        let (primary, fallback) = self.goal_copy_sources(kind);
        let (primary_capacity, fallback_capacity) = (primary.len(), fallback.len());
        self.goal_copy.clear();
        self.goal_copy
            .try_reserve_exact(primary_capacity)
            .map_err(|_| RouteJobError::Allocation)?;
        self.fallback_copy.clear();
        self.fallback_copy
            .try_reserve_exact(fallback_capacity)
            .map_err(|_| RouteJobError::Allocation)?;
        self.goal_copy_index = 0;
        self.fallback_copy_index = 0;
        self.goal_copy_kind = kind;
        self.search_purpose = purpose;
        self.stage = RouteJobStage::CopyTargets;
        Ok(())
    }

    pub(super) fn advance_goal_copy(&mut self) -> bool {
        if self.goal_copy_kind == RouteGoalCopy::None {
            return true;
        }
        let (primary, fallback) = self.goal_copy_sources(self.goal_copy_kind);
        let primary_target = primary.get(self.goal_copy_index).copied();
        let fallback_target = fallback.get(self.fallback_copy_index).copied();
        let filter_excluded = self.goal_copy_kind == RouteGoalCopy::Fetchable;
        let accepted = |target| {
            (self.request.candidate_goals.is_none()
                || self.request.world.collision.standable(target))
                && (!filter_excluded || !self.excluded_targets.contains(&target))
        };
        if let Some(target) = primary_target {
            let accepted = accepted(target);
            self.goal_copy_index += 1;
            if accepted {
                self.goal_copy.push(target);
            }
            return false;
        }
        if let Some(target) = fallback_target {
            let accepted = accepted(target);
            self.fallback_copy_index += 1;
            if accepted {
                self.fallback_copy.push(target);
            }
            return false;
        }
        self.stage = RouteJobStage::Search;
        true
    }

    /// Settles the next search may spend. Before diagnosis that is the full
    /// node budget. After it, the searches share the allowance left over.
    pub(super) fn search_cap(&self) -> usize {
        if !self.diagnostics_started {
            return NODE_BUDGET;
        }
        let remaining = self
            .diagnostic_budget()
            .saturating_sub(self.diagnostic_settled)
            .min(NODE_BUDGET);
        if self.search_purpose == RouteSearchPurpose::Entrance {
            remaining / 2
        } else {
            remaining
        }
    }
}
