use super::*;

#[derive(Debug, thiserror::Error)]
pub(crate) enum RouteJobError {
    #[error("route request cannot fit the checked WorkAdmission bounds")]
    Budget,
    #[error("route search cursor failed")]
    Search,
    #[error("route job input or output allocation failed")]
    Allocation,
    #[error("route result shape did not match its bounded request")]
    ResultShape,
}

type RouteArrivalFuture = Pin<Box<dyn Future<Output = Vec<WorldTile>> + Send + 'static>>;
type RouteAssessmentFuture = Pin<
    Box<
        dyn Future<
                Output = Result<
                    (
                        RouteJobOutcome,
                        Option<Arc<script::combat::risk::RouteAssessment>>,
                        bool,
                    ),
                    RouteJobError,
                >,
            > + Send
            + 'static,
    >,
>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteJobStage {
    Targets,
    Arrival,
    CopyTargets,
    Search,
    CopyAvoid,
    PlanRows,
    BankPlan,
    FetchableState,
    FetchableEdges,
    RestoreFetchable,
    ApplyBankPlan,
    RollbackBankState,
    CopyBankAvoid,
    BeginDiagnostics,
    Diagnostics,
    Assess,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteSearchPurpose {
    Strict,
    StrictFirst,
    CandidateFallback,
    MissingTarget,
    MissingTargets,
    MissingRoute,
    BankAccess,
    PostBank,
    FetchableFirst,
    Blocking,
    Unresolved,
    Actionable,
    MissingCarry,
    Entrance,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteGoalCopy {
    None,
    First,
    CandidateFallback,
    Missing,
    Fetchable,
    Diagnostics,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteRestoreNext {
    MissingRoute,
    AssessRoute,
    Diagnostics,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteSearchMode {
    InOrder,
    First,
}

pub(crate) struct RouteJob {
    pub(super) request: Box<ScriptRouteRequest>,
    pub(super) thread_name: String,
    pub(super) kind: Option<RouteDemandKind>,
    // Minted under the service lock that also covers submission.
    pub(super) identity: Option<WorkIdentity>,
    pub(super) revision: InputRevision,
    pub(super) admission_capacity: Option<PublishSequence>,
    lease: NavLease,
    state: Arc<WorldState>,
    basis_avoid: Arc<[AvoidRect]>,
    submission: RouteSubmission,
    preflights: RoutePreflights,
    bank_rows_limit: usize,
    pub(super) gap_custody: Option<OwnerResultReservation>,
    pub(super) boundary_ready: bool,
    stage: RouteJobStage,
    target_cursor: Option<RouteTargetCursor>,
    target_sort_started: bool,
    target_priority: Option<RouteTargetPriority>,
    arrival_future: Option<RouteArrivalFuture>,
    pub(super) targets: Vec<WorldTile>,
    first_preferred: Vec<WorldTile>,
    first_fallback_enabled: bool,
    goal_copy: Vec<WorldTile>,
    fallback_copy: Vec<WorldTile>,
    goal_copy_index: usize,
    fallback_copy_index: usize,
    goal_copy_kind: RouteGoalCopy,
    pub(super) search_cursor: Option<SearchCursor>,
    search_purpose: RouteSearchPurpose,
    search_avoid: Vec<AvoidRect>,
    search_avoid_index: usize,
    search_avoid_started: bool,
    search_mode: RouteSearchMode,
    target_index: usize,
    excluded_targets: std::collections::HashSet<WorldTile>,
    strict_fallback: Option<CompactRoute>,
    selected_route: Option<CompactRoute>,
    selected_target: Option<WorldTile>,
    missing_requirements: Option<MissingRequirements>,
    planning_cursor: Option<PlanningRowsCursor>,
    planned_rows: Option<Vec<(i32, i32)>>,
    bank_cursor: Option<BankFetchCursor>,
    bank_plan: Option<BankFetchPlan>,
    bank_plan_capture_step: usize,
    bank_apply_reserved: bool,
    bank_undo_reserved: bool,
    bank_plan_apply_step: usize,
    bank_undo: Vec<RouteBankUndo>,
    bank_rollback_index: usize,
    bank_access_route: Option<CompactRoute>,
    fetchable_cursor: Option<FetchableStateCursor>,
    fetchable_edges: Option<FetchableEdgeCursor>,
    fetchable_rows: Option<Vec<(i32, i32)>>,
    fetchable_overlay_ready: bool,
    fetchable_rows_planned: bool,
    restore_next: Option<RouteRestoreNext>,
    bank_avoid_copy: Vec<AvoidRect>,
    bank_avoid_index: usize,
    diagnostics_started: bool,
    diagnostic_checked: DiagnosisChecks,
    search_settle_cap: usize,
    diagnostic_settled: usize,
    #[cfg(test)]
    pub(super) diagnostic_budget: usize,
    budget_settled: Option<usize>,
    outcome: Option<RouteJobOutcome>,
    assessment_future: Option<RouteAssessmentFuture>,
    assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    refusal: Option<script::native::WalkRefusal>,
    blocked: Box<[ZoneKey]>,
    /// A route that ignores these zones crosses them, but strict failure was
    /// not proved; this is message text only.
    zone_hint: Box<[ZoneKey]>,
    native_failure: Option<script::native::WalkEnd>,
    detail: Option<String>,
    missing: Vec<MissingCarry>,
    missing_diag_index: usize,
}

#[derive(Clone, Copy)]
pub(super) struct RouteBankUndo {
    id: i32,
    inventory: Option<i32>,
    worn: bool,
}

impl RouteJob {
    pub(super) fn prepare(
        name: &str,
        mut request: Box<ScriptRouteRequest>,
        kind: RouteDemandKind,
    ) -> Result<Self, RouteJobError> {
        let state = request
            .state
            .take()
            .unwrap_or_else(|| Arc::new(WorldState::empty()));
        let state = if request.opts.allow_bank_fetch || request.prereq_catalog.is_some() {
            let mut private = match Arc::try_unwrap(state) {
                Ok(state) => state,
                Err(shared) => crate::script_runtime::try_clone_world_state(&shared)
                    .map_err(|_| RouteJobError::Allocation)?,
            };
            if let Some(catalog) = request.prereq_catalog.as_ref() {
                private.establishable = Some(catalog.establishable_windows());
            }
            Arc::new(private)
        } else {
            state
        };
        let basis_avoid: Arc<[AvoidRect]> = Arc::from(copy_boxed_slice(request.avoid())?);
        let lease = nav_lease(&request.world).map_err(|_| RouteJobError::Budget)?;
        let bank_rows_limit = request.bank.capacity();
        let mut thread_name = String::with_capacity("nav-find-".len() + name.len());
        thread_name.push_str("nav-find-");
        thread_name.push_str(name);
        let (submission, preflights) = RouteSubmission::prepare(
            &request,
            &state,
            &lease,
            bank_rows_limit,
            0,
            thread_name.capacity(),
        )?;
        let missing = Vec::new();
        let target_cursor = RouteTargetCursor::new(&request)?;
        let targets = Vec::new();
        let search_mode = if request.candidate_goals.is_some()
            || (request.radius > 0
                && (request.arrival == ArrivalKind::Area
                    || request.live_geometry.is_some()
                    || (request.loc_id.is_none()
                        && !request.world.collision.standable(request.to))))
        {
            RouteSearchMode::First
        } else {
            RouteSearchMode::InOrder
        };
        let mut excluded_targets = std::collections::HashSet::new();
        // Only a failed first-goal bank plan can exclude a destination.
        // Other requests never enter that transition and need no table.
        if request.opts.allow_bank_fetch && search_mode == RouteSearchMode::First {
            excluded_targets
                .try_reserve(RouteTargetCursor::capacity(&request)?)
                .map_err(|_| RouteJobError::Allocation)?;
        }
        let first_preferred = Vec::new();
        let first_fallback_enabled = request.radius > 0
            && request.loc_id.is_none()
            && request.arrival != ArrivalKind::Area
            && request.live_geometry.is_none()
            && !request.world.collision.standable(request.to);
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
            targets,
            first_preferred,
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
            missing,
        };
        job.add_owned_input_to_submission()?;
        Ok(job)
    }

    pub(super) fn submission(&self) -> &RouteSubmission {
        &self.submission
    }

    fn record_missing_carry(&mut self, row: MissingCarry) -> Result<(), RouteJobError> {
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

    fn extra_retained_bytes(&self) -> Option<usize> {
        let mut bytes = route_excluded_target_bytes(self.excluded_targets.capacity())?;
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
            bytes =
                bytes
                    .checked_add(std::mem::size_of_val(gates.as_ref()).checked_add(
                        std::mem::size_of::<[std::sync::atomic::AtomicUsize; 2]>(),
                    )?)?;
        }
        if let Some(script::native::WalkEnd::NeedsStep(gates)) = &self.native_failure {
            bytes =
                bytes
                    .checked_add(std::mem::size_of_val(gates.as_ref()).checked_add(
                        std::mem::size_of::<[std::sync::atomic::AtomicUsize; 2]>(),
                    )?)?;
        }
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

    pub(super) fn owned_retained_bytes(&self) -> Option<usize> {
        route_capture_bytes(&self.request, &self.state, self.thread_name.capacity())?
            .checked_add(self.extra_retained_bytes()?)
    }

    fn add_owned_input_to_submission(&mut self) -> Result<(), RouteJobError> {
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

    pub(super) fn prepare_continuation(&mut self) -> Result<(), RouteJobError> {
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

    pub(super) fn generation(&self) -> u64 {
        self.request.generation
    }

    pub(super) fn request_id(&self) -> u64 {
        self.request.request_id
    }

    fn advance_targets(&mut self) -> bool {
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

    fn start_arrival_filter(&mut self) -> Result<(), RouteJobError> {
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

    fn prepare_search_targets(&mut self) -> Result<(), RouteJobError> {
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

    fn goal_copy_sources(&self, kind: RouteGoalCopy) -> (&[WorldTile], &[WorldTile]) {
        if let Some(goals) = &self.request.candidate_goals {
            return match kind {
                // A safe wider goal must not suppress the preferred tier's
                // own-zone completion. Run candidate tiers separately.
                RouteGoalCopy::First => (goals.preferred(), &[]),
                RouteGoalCopy::Missing | RouteGoalCopy::Fetchable => (
                    goals.preferred(),
                    if self.strict_fallback.is_none() {
                        goals.fallback()
                    } else {
                        &[]
                    },
                ),
                RouteGoalCopy::CandidateFallback => (goals.fallback(), &[]),
                RouteGoalCopy::Diagnostics => (&self.targets, &[]),
                RouteGoalCopy::None => (&[], &[]),
            };
        }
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

    fn prepare_goal_copy(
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

    fn advance_goal_copy(&mut self) -> bool {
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
    fn search_cap(&self) -> usize {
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
    fn start_search(&mut self) -> Result<bool, RouteJobError> {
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

    fn finish_strict_searches(&mut self) {
        self.target_index = self.target_index.saturating_add(1);
        if self.target_index >= self.targets.len() {
            self.begin_diagnostics();
        } else {
            self.schedule_search(RouteSearchPurpose::Strict);
        }
    }

    fn schedule_search(&mut self, purpose: RouteSearchPurpose) {
        self.search_cursor = None;
        self.search_avoid.clear();
        self.search_avoid_index = 0;
        self.search_avoid_started = false;
        self.search_purpose = purpose;
        self.stage = RouteJobStage::Search;
    }

    fn record_budget_stop(&mut self, settled: usize) {
        self.budget_settled = Some(
            self.budget_settled
                .unwrap_or_default()
                .saturating_add(settled),
        );
    }

    fn begin_diagnostics(&mut self) {
        self.outcome = Some(RouteJobOutcome::NoPath);
        self.diagnostics_started = true;
        self.stage = RouteJobStage::BeginDiagnostics;
        self.native_failure = Some(if self.budget_settled.is_some() {
            script::native::WalkEnd::Refused
        } else {
            script::native::WalkEnd::NoPath
        });
    }

    fn diagnostic_budget(&self) -> usize {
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

    fn finish_diagnostics_at_budget(&mut self) {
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

    fn first_search_stopped_on_budget(
        preferred: &Result<CompactRoute, RouteError>,
        fallback: &Option<CompactFallbackRoute>,
    ) -> bool {
        matches!(preferred, Err(RouteError::BudgetExhausted))
            || matches!(
                fallback,
                Some(CompactFallbackRoute::Failed(RouteError::BudgetExhausted))
            )
    }

    fn handle_strict_first_search(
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

    fn schedule_carry_diagnostics(&mut self) -> Result<(), RouteJobError> {
        if self.budget_settled.is_some() {
            self.prepare_goal_copy(RouteGoalCopy::Diagnostics, RouteSearchPurpose::Entrance)
        } else {
            self.schedule_search(RouteSearchPurpose::MissingCarry);
            Ok(())
        }
    }

    fn handle_search(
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

    fn begin_fetchable_first(&mut self) -> Result<(), RouteJobError> {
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

    fn plan_item_limit(&self) -> usize {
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

    fn begin_planning_rows(&mut self) -> Result<(), RouteJobError> {
        self.planning_cursor = Some(
            PlanningRowsCursor::with_limits(self.request.bank.len(), self.plan_item_limit())
                .ok_or(RouteJobError::Budget)?,
        );
        self.stage = RouteJobStage::PlanRows;
        Ok(())
    }

    fn start_fetchable_overlay(&mut self) -> Result<(), RouteJobError> {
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

    fn begin_bank_planning(&mut self) -> Result<(), RouteJobError> {
        if verifies_by_trip(self.request.bank_origin) {
            self.begin_planning_rows()
        } else {
            self.start_bank_cursor()
        }
    }

    fn start_bank_cursor(&mut self) -> Result<(), RouteJobError> {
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

    fn start_restore_fetchable(&mut self, next: RouteRestoreNext) -> Result<(), RouteJobError> {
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

    fn finish_fetchable_restore(&mut self) -> Result<(), RouteJobError> {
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

    fn prepare_bank_avoid_copy(&mut self) -> Result<(), RouteJobError> {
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

    fn advance_target_after_bank_failure(&mut self) {
        if !self.bank_undo.is_empty() {
            self.bank_rollback_index = self.bank_undo.len();
            self.stage = RouteJobStage::RollbackBankState;
            return;
        }
        self.finish_bank_failure();
    }

    fn finish_bank_failure(&mut self) {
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

    fn start_assessment(&mut self) -> Result<(), RouteJobError> {
        let outcome = self.outcome.take().unwrap_or(RouteJobOutcome::NoPath);
        let future = assess_route_outcome_cooperative(
            Arc::clone(&self.request.world),
            self.lease.clone(),
            self.request.admission,
            outcome,
        );
        if std::mem::size_of_val(&future) != self.submission.assessment_future_bytes {
            return Err(RouteJobError::ResultShape);
        }
        self.assessment_future = Some(Box::pin(future));
        Ok(())
    }

    /// Whether the relaxed route needs a carried row or a worn alternative.
    /// The navigator reports a worn alternative only when none is worn.
    fn has_supply_shortfall(&self) -> bool {
        !self.missing.is_empty()
            || self.missing_requirements.as_ref().is_some_and(|missing| {
                (0..missing.len()).any(|index| {
                    matches!(
                        missing.requirement_at(index),
                        Some(MissingReqView::WearAny { .. })
                    )
                })
            })
    }

    fn search_result_kind(&self) -> RouteSearchResultKind {
        if let Some(settled) = self.budget_settled {
            RouteSearchResultKind::BudgetExhausted {
                settled: Some(settled),
            }
        } else if !self.blocked.is_empty()
            || matches!(
                self.native_failure.as_ref(),
                Some(script::native::WalkEnd::Blocked)
            )
        {
            RouteSearchResultKind::Danger
        } else if self.has_supply_shortfall() {
            RouteSearchResultKind::Supply
        } else if self.refusal.is_some()
            || matches!(
                self.native_failure.as_ref(),
                Some(script::native::WalkEnd::Refused | script::native::WalkEnd::NeedsEvidence(_))
            )
        {
            RouteSearchResultKind::Refusal
        } else {
            RouteSearchResultKind::NoPath
        }
    }

    fn prereq_content_for_route(&self, route: &CompactRoute) -> Option<Arc<RoutePrereqContent>> {
        let catalog = self.request.prereq_catalog.as_ref()?;
        let run = self.state.quest_evidence.as_ref()?.required_after().run;
        let route = nav_planner::producer::compact_route_view(&self.lease, route).ok()?;
        let gates = nav_planner::router::route_establishable_quest_gates(route, &self.state)?;
        route_prereq_content(catalog, run, gates)
    }

    fn finish(&mut self) -> RouteJobOutput {
        let outcome = self.outcome.take().unwrap_or(RouteJobOutcome::NoPath);
        if let Some(settled) = self.budget_settled {
            if matches!(&outcome, RouteJobOutcome::NoPath)
                && matches!(
                    self.refusal.as_ref(),
                    None | Some(script::native::WalkRefusal::NoRouteWithinBounds { .. })
                )
            {
                self.refusal = Some(script::native::WalkRefusal::SearchIncomplete {
                    nodes_settled: Some(settled),
                });
            }
        }
        // A relaxed missing-item search can run after a strict budget stop.
        // Its requirements do not prove that a supply-gated route exists.
        if self.budget_settled.is_some() {
            self.missing.clear();
        }
        let search_result =
            matches!(&outcome, RouteJobOutcome::NoPath).then(|| self.search_result_kind());
        let (prereq_content, final_prereq_content) = match &outcome {
            RouteJobOutcome::Route(route) => (self.prereq_content_for_route(route), None),
            RouteJobOutcome::Bank {
                route, final_route, ..
            } => {
                let final_content = self.prereq_content_for_route(final_route);
                let current_content = route
                    .as_ref()
                    .map(|route| self.prereq_content_for_route(route))
                    .unwrap_or_else(|| final_content.clone());
                (current_content, final_content)
            }
            RouteJobOutcome::NoPath => (None, None),
        };
        let mut detail = self.detail.take();
        if let Some(search_result) = search_result {
            let search_detail = format!("search_result={search_result}");
            detail = Some(match detail {
                Some(detail) => format!("{search_detail}; {detail}"),
                None => search_detail,
            });
        }
        let final_goal = match &outcome {
            RouteJobOutcome::Route(route)
            | RouteJobOutcome::Bank {
                final_route: route, ..
            } => Some(route.destination()),
            RouteJobOutcome::NoPath => None,
        };
        if let (Some(goals), Some(goal)) = (&self.request.candidate_goals, final_goal) {
            let tier = if goals.preferred().contains(&goal) {
                "preferred"
            } else {
                "fallback"
            };
            detail = Some(format!("candidate_goal_tier={tier}"));
        }
        if matches!(&outcome, RouteJobOutcome::NoPath) {
            let mut route_detail = if !self.blocked.is_empty() {
                self.request.world.graph.zones.as_ref().map(|table| {
                    format!(
                        "{}; {SCRIPT_DANGER_HINT}",
                        blocked_zone_detail(table, &self.blocked)
                    )
                })
            } else if !self.zone_hint.is_empty() {
                self.request.world.graph.zones.as_ref().map(|table| {
                    format!(
                        "{}; {SCRIPT_DANGER_HINT}",
                        zone_hint_detail(table, &self.zone_hint)
                    )
                })
            } else {
                self.request
                    .world
                    .graph
                    .zones
                    .is_none()
                    .then(|| crate::walk_map::LEGACY_ZONES_DETAIL.to_owned())
            };
            if self.refusal.is_some() {
                route_detail = self
                    .assessment
                    .as_ref()
                    .map(|assessment| assessment.reason.to_string())
                    .or(route_detail);
            }
            if self
                .kind
                .as_ref()
                .is_some_and(|kind| matches!(kind, RouteDemandKind::Walk { authority: Some(_) }))
            {
                let context = format!(
                    "native walk route failed: {:?} arrival from ({}, {}, {}) to ({}, {}, {}) within radius {}",
                    self.request.arrival,
                    self.request.from.x,
                    self.request.from.z,
                    self.request.from.level,
                    self.request.to.x,
                    self.request.to.z,
                    self.request.to.level,
                    self.request.radius
                );
                route_detail = Some(match route_detail {
                    Some(detail) => format!("{detail}; {context}"),
                    None => context,
                });
            }
            if self.budget_settled.is_none() && self.has_supply_shortfall() {
                let worn = self.missing_requirements.iter().flat_map(|missing| {
                    (0..missing.len()).filter_map(|index| match missing.requirement_at(index) {
                        Some(MissingReqView::WearAny { ids }) => {
                            Some(if missing.carried_also_satisfies(index) {
                                crate::walk_map::RouteSupplyNeed::CarryOrWearAny { ids }
                            } else {
                                crate::walk_map::RouteSupplyNeed::WearAny { ids }
                            })
                        }
                        _ => None,
                    })
                });
                let carried =
                    self.missing
                        .iter()
                        .map(|row| crate::walk_map::RouteSupplyNeed::Carry {
                            id: row.id,
                            count: row.count,
                        });
                if let Some(shortfall) = crate::walk_map::route_supply_shortfall_detail(
                    &self.request.world,
                    &self.state,
                    carried.chain(worn),
                ) {
                    let shortfall =
                        crate::walk_map::ActionError::InsufficientItems { detail: shortfall }
                            .to_string();
                    route_detail = Some(match route_detail {
                        Some(nav_detail) => format!("{shortfall}; {nav_detail}"),
                        None => shortfall,
                    });
                }
            }
            if let Some(route_detail) = route_detail {
                detail = Some(match detail {
                    Some(detail) => format!("{detail}; {route_detail}"),
                    None => route_detail,
                });
            }
        }
        if matches!(&outcome, RouteJobOutcome::NoPath) && detail.is_none() {
            detail = Some(format!(
                "no route found from ({}, {}, {}) to ({}, {}, {}) within radius {}",
                self.request.from.x,
                self.request.from.z,
                self.request.from.level,
                self.request.to.x,
                self.request.to.z,
                self.request.to.level,
                self.request.radius
            ));
        }
        let food_route = if matches!(self.kind, Some(RouteDemandKind::Advisory { .. })) {
            outcome
                .current_route()
                .and_then(|route| {
                    crate::admission::measure_food_route(
                        &self.request.world,
                        nav_planner::producer::compact_route_view(&self.lease, route).ok()?,
                        self.lease.zones()?,
                        self.request.admission.input.run_ticks,
                    )
                })
                .map(Arc::new)
        } else {
            None
        };
        RouteJobOutput {
            candidate_goals: self.request.candidate_goals.is_some(),
            kind: self.kind.take().expect("route demand kind is present"),
            completion: std::mem::take(&mut self.request.completion),
            identity: self
                .identity
                .expect("executed route has an admitted identity"),
            revision: self.revision,
            generation: self.request.generation,
            request_id: self.request.request_id,
            lease: Some(self.lease.clone()),
            basis_avoid: Arc::clone(&self.basis_avoid),
            opts: self.request.opts,
            compat_v1: self.request.admission.compat_v1,
            quest_evidence: self.state.quest_evidence.clone(),
            prereq_content,
            final_prereq_content,
            outcome,
            search_result,
            assessment: self.assessment.take(),
            food_route,
            refusal: self.refusal.take(),
            blocked: std::mem::take(&mut self.blocked),
            native_failure: self.native_failure.take(),
            detail,
            missing: std::mem::take(&mut self.missing),
            bank_avoid_copy: std::mem::take(&mut self.bank_avoid_copy),
        }
    }
}

#[path = "route_job/cooperative.rs"]
mod cooperative;
