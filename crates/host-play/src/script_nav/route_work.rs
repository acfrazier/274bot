use super::*;

// The real v17 Dusty-key diagnosis needs 679,226 settlements before it finds
// the actionable item. Two first-goal allowances retain that result while
// bounding all post-failure searches together (about 180 MB of tables).
pub(super) const DIAGNOSTIC_BUDGET: usize = 2 * FIRST_TARGET_BUDGET;
// Entrance-rule floods leave half of the remaining allowance for the following
// danger-zone check, which can otherwise be cut off by reachable ground.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DiagnosisChecks(u8);

impl DiagnosisChecks {
    const ITEMS: u8 = 1;
    const ENTRANCE: u8 = 1 << 1;
    const ZONES: u8 = 1 << 2;
    const ACTIONABLE: u8 = 1 << 3;
    const UNRESOLVED: u8 = 1 << 4;
    const NAMES: [(u8, &'static str); 4] = [
        (Self::ITEMS, "items the route needs"),
        (Self::ENTRANCE, "entrance rules"),
        (Self::ZONES, "danger zones"),
        (Self::ACTIONABLE | Self::UNRESOLVED, "quest gates"),
    ];

    fn for_purpose(purpose: RouteSearchPurpose) -> u8 {
        match purpose {
            RouteSearchPurpose::MissingCarry => Self::ITEMS,
            RouteSearchPurpose::Entrance => Self::ENTRANCE,
            RouteSearchPurpose::Blocking => Self::ZONES,
            RouteSearchPurpose::Actionable => Self::ACTIONABLE,
            RouteSearchPurpose::Unresolved => Self::UNRESOLVED,
            _ => 0,
        }
    }

    pub(super) fn record(&mut self, purpose: RouteSearchPurpose) {
        self.0 |= Self::for_purpose(purpose);
    }

    fn write_names(self, done: bool, out: &mut impl std::fmt::Write) -> std::fmt::Result {
        let mut first = true;
        for (bits, name) in Self::NAMES {
            if (self.0 & bits == bits) == done {
                if !first {
                    out.write_str(", ")?;
                }
                out.write_str(name)?;
                first = false;
            }
        }
        if first {
            out.write_str("none")?;
        }
        Ok(())
    }
}

fn write_diagnostic_cutoff_detail(
    out: &mut impl std::fmt::Write,
    settled: usize,
    checks: DiagnosisChecks,
) -> std::fmt::Result {
    write!(
        out,
        "no route found; the route check stopped after {settled} places before it found the cause (checked: "
    )?;
    checks.write_names(true, out)?;
    out.write_str("; not checked: ")?;
    checks.write_names(false, out)?;
    out.write_str(")")
}

pub(super) fn diagnostic_cutoff_detail(settled: usize, checks: DiagnosisChecks) -> String {
    let mut detail = String::new();
    write_diagnostic_cutoff_detail(&mut detail, settled, checks)
        .expect("writing to a String cannot fail");
    detail
}

#[derive(Default)]
pub(crate) struct RouteCompletion {
    #[cfg(test)]
    sender: Option<std::sync::mpsc::Sender<()>>,
}

impl RouteCompletion {
    fn signal(self) {
        drop(self);
    }
}

impl Drop for RouteCompletion {
    fn drop(&mut self) {
        #[cfg(test)]
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(());
        }
    }
}
/// The one route-family result owner retained by a slot.
pub(crate) struct RouteTicketOwner {
    pub(super) identity: WorkIdentity,
    pub(super) revision: InputRevision,
    pub(super) generation: u64,
    pub(super) request_id: u64,
    pub(super) kind: RouteDemandKind,
    pub(super) cancellation: WorkCancellation<RouteWorkSpec>,
    pub(super) active: bool,
}
impl RouteTicketOwner {
    pub(super) fn ticket(&self) -> WorkTicket<RouteWorkSpec> {
        WorkTicket::new(self.identity, self.revision)
    }

    pub(super) fn abandon(&mut self, reason: Cancellation) {
        if self.active {
            self.active = false;
            self.cancellation.abandon(reason);
        }
    }

    pub(super) fn settled(&mut self) {
        self.active = false;
    }
}
impl Drop for RouteTicketOwner {
    fn drop(&mut self) {
        self.abandon(Cancellation::ScopeInvalidated);
    }
}

pub(crate) enum RouteDemand {
    Pending {
        request: Box<ScriptRouteRequest>,
        kind: RouteDemandKind,
    },
    Preparing {
        generation: u64,
        request_id: u64,
        /// The taken demand's kind: cleanup that finds only this placeholder
        /// must still tell walk work from a live advisory.
        kind: RouteDemandKind,
    },
    Prepared(Box<RouteJob>),
}

#[derive(Clone)]
pub(crate) enum RouteDemandKind {
    Walk {
        authority: Option<script::native::HostAuthority>,
    },
    Advisory {
        authority: script::native::HostAuthority,
        evidence: EvidenceStamp,
    },
}

impl RouteDemandKind {
    pub(super) fn origin(&self) -> Option<RequestId> {
        match self {
            Self::Walk {
                authority: Some(authority),
            }
            | Self::Advisory { authority, .. } => RequestId::from_raw(authority.request_id().get()),
            Self::Walk { authority: None } => None,
        }
    }

    /// Whether cleanup of a revoked or ended walk may discard work of this
    /// kind. Walk work always belongs to the walk; advisory work belongs to its
    /// own owner, so only an already-revoked advisory is discarded silently.
    pub(super) fn walk_cleanup_discards(&self) -> bool {
        match self {
            Self::Walk { .. } => true,
            Self::Advisory { authority, .. } => !authority.live(),
        }
    }
}

impl RouteDemand {
    pub(super) fn generation(&self) -> u64 {
        match self {
            Self::Pending { request, .. } => request.generation,
            Self::Preparing { generation, .. } => *generation,
            Self::Prepared(job) => job.generation(),
        }
    }

    pub(super) fn request_id(&self) -> u64 {
        match self {
            Self::Pending { request, .. } => request.request_id,
            Self::Preparing { request_id, .. } => *request_id,
            Self::Prepared(job) => job.request_id(),
        }
    }

    pub(super) fn matches(&self, generation: u64, request_id: u64) -> bool {
        self.generation() == generation && self.request_id() == request_id
    }

    pub(super) fn signal_completion(self) {
        match self {
            Self::Pending { request, .. } => request.completion.signal(),
            Self::Prepared(job) => job.request.completion.signal(),
            Self::Preparing { .. } => {}
        }
    }
    pub(super) fn kind(&self) -> Option<RouteDemandKind> {
        match self {
            Self::Pending { kind, .. } => Some(kind.clone()),
            Self::Preparing { kind, .. } => Some(kind.clone()),
            Self::Prepared(job) => job.kind.as_ref().cloned(),
        }
    }
}

pub(super) struct RouteWorkSpec;

#[expect(
    clippy::large_enum_variant,
    reason = "A completed result retains its charged inline state without another allocation."
)]
pub(super) enum RouteStageResult {
    Continue(Box<RouteJob>),
    Complete(RouteJobOutput),
}

pub(super) struct RouteWorkJob {
    pub(super) job: Option<Box<RouteJob>>,
}

impl RouteWorkJob {
    pub(super) fn new(job: Box<RouteJob>) -> Self {
        Self { job: Some(job) }
    }

    pub(super) fn into_job(mut self) -> Box<RouteJob> {
        self.job.take().expect("unsubmitted route job is present")
    }
}

impl CooperativeJob for RouteWorkJob {
    type Output = RouteStageResult;
    type Error = RouteJobError;
    type Phase = nav_planner::contract::RoutePhase;

    fn request_thread(&self) -> Option<api::work::RequestThread<'_>> {
        self.job
            .as_ref()
            .map(|job| api::work::RequestThread::new(&job.thread_name))
    }

    fn step(
        &mut self,
        context: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        let job = self.job.as_mut().expect("active route job is present");
        job.gap_custody = None;
        match job.step(context) {
            StepOutcome::Yielded if job.boundary_ready => {
                job.boundary_ready = false;
                StepOutcome::Completed(RouteStageResult::Continue(
                    self.job.take().expect("continuation moves once"),
                ))
            }
            StepOutcome::Yielded => StepOutcome::Yielded,
            StepOutcome::Completed(output) => {
                StepOutcome::Completed(RouteStageResult::Complete(output))
            }
            StepOutcome::Failed(error) => StepOutcome::Failed(error),
        }
    }

    fn retained(&self) -> RetainedState {
        self.job
            .as_ref()
            .map_or_else(|| RetainedState::clean(0), |job| job.retained())
    }
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    let _ = assert_send_sync::<WorkCancellation<RouteWorkSpec>>;
};

#[derive(Clone, Copy)]
pub(super) struct RouteSubmission {
    pub(super) revision: InputRevision,
    pub(super) input_bytes: usize,
    pub(super) scratch_bytes: usize,
    result_bytes: usize,
    pub(super) assessment_future_bytes: usize,
    pub(super) plan_item_rows: usize,
}

pub(super) struct RoutePreflights {
    pub(super) single: SearchPreflight,
    pub(super) post_bank_single: SearchPreflight,
    pub(super) first: SearchPreflight,
    pub(super) bank_access_first: SearchPreflight,
    pub(super) missing: SearchPreflight,
    pub(super) missing_route: SearchPreflight,
    pub(super) blocking: SearchPreflight,
    pub(super) unresolved: SearchPreflight,
    pub(super) actionable: Option<SearchPreflight>,
    pub(super) entrance: SearchPreflight,
}

pub(super) fn route_search_options(request: &ScriptRouteRequest) -> FindOptions {
    if request.admission.decision.policy == crate::admission::RiskPolicy::Proceed {
        FindOptions {
            zones: ZoneExempt::all(),
            ..request.opts
        }
    } else {
        request.opts
    }
}

pub(super) fn strict_bank_access_options(mut options: FindOptions) -> FindOptions {
    options.allow_bank_fetch = false;
    options.prefer_target_order = true;
    options
}

pub(super) fn route_blocker_diagnosis(request: &ScriptRouteRequest) -> BlockerDiagnosis {
    if request.radius <= 0 && request.candidate_goals.is_none() {
        BlockerDiagnosis::SingleTarget
    } else {
        BlockerDiagnosis::FirstGoal
    }
}

pub(super) fn copy_boxed_slice<T: Copy>(values: &[T]) -> Result<Box<[T]>, RouteJobError> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(values.len())
        .map_err(|_| RouteJobError::Allocation)?;
    copy.extend_from_slice(values);
    Ok(copy.into_boxed_slice())
}

impl RouteSubmission {
    pub(super) fn prepare(
        request: &ScriptRouteRequest,
        state: &Arc<WorldState>,
        lease: &NavLease,
        bank_rows: usize,
        required_plan_rows: usize,
        thread_name_bytes: usize,
    ) -> Result<(Self, RoutePreflights), RouteJobError> {
        let candidate_capacity = RouteTargetCursor::capacity(request)?;
        let avoid_capacity = request
            .exclusions
            .as_ref()
            .map_or(0, |exclusions| exclusions.avoid.len());
        let options = route_search_options(request);
        let stand_rows = request.world.banks().len();
        let bank_access_target_capacity = stand_rows.checked_mul(4).ok_or(RouteJobError::Budget)?;
        let bank_access_options = strict_bank_access_options(options);
        let diagnosis = route_blocker_diagnosis(request);
        let mut post_bank_options = options;
        post_bank_options.allow_bank_fetch = false;
        let max_settles = NODE_BUDGET;
        let maximum_goals = candidate_capacity.max(4);
        let zone_count = request
            .world
            .graph
            .zones
            .as_ref()
            .map_or(0, |zones| zones.zones().len());
        let zone_filter_bytes =
            ZoneFilterOwned::worst_case_bytes(zone_count).ok_or(RouteJobError::Budget)?;
        let route_bytes =
            CompactRoute::storage_upper_bound(max_settles).ok_or(RouteJobError::Budget)?;
        let edge_capacity = request
            .world
            .graph
            .edges
            .len()
            .checked_add(request.world.graph.teleports.len())
            .ok_or(RouteJobError::Budget)?;
        let route_pack = lease.identity().pack();
        let preflight =
            |shape| SearchCursor::preflight(shape, lease, state).ok_or(RouteJobError::Budget);
        let single = preflight(SearchRequestShape::Single {
            options,
            avoid_capacity,
            max_settles,
        })?;
        let post_bank_single = preflight(SearchRequestShape::Single {
            options: post_bank_options,
            avoid_capacity,
            max_settles,
        })?;
        let bank_access_first = preflight(SearchRequestShape::First {
            target_capacity: bank_access_target_capacity,
            fallback_capacity: 0,
            options: bank_access_options,
            avoid_capacity,
            max_settles,
        })?;
        let first = preflight(SearchRequestShape::First {
            target_capacity: maximum_goals,
            fallback_capacity: candidate_capacity,
            options,
            avoid_capacity,
            max_settles,
        })?;
        let missing = preflight(SearchRequestShape::MissingItemReqs {
            target_capacity: maximum_goals,
            fallback_capacity: candidate_capacity,
            options,
            avoid_capacity,
            max_settles,
        })?;
        let missing_route = preflight(SearchRequestShape::MissingItemReqsForRoute {
            route_bytes,
            edge_capacity,
            route_pack,
        })?;
        let blocking = preflight(SearchRequestShape::BlockingZones {
            target_capacity: candidate_capacity,
            diagnosis,
            options,
            avoid_capacity,
            zone_filter_bytes,
            max_settles,
        })?;
        let unresolved = preflight(SearchRequestShape::UnresolvedQuestGates {
            target_capacity: candidate_capacity,
            options,
            avoid_capacity,
            max_settles,
        })?;
        let actionable = state
            .establishable
            .as_ref()
            .is_some_and(|windows| !windows.is_empty())
            .then(|| {
                preflight(SearchRequestShape::ActionableQuestGates {
                    target_capacity: candidate_capacity,
                    options,
                    avoid_capacity,
                    max_settles,
                    relaxation: nav_planner::router::GateRelaxation::EstablishableFalse,
                })
            })
            .transpose()?;
        let entrance = preflight(SearchRequestShape::EntranceRequirements {
            target_capacity: candidate_capacity,
            options,
            avoid_capacity,
            max_settles,
        })?;
        let preflights = RoutePreflights {
            single,
            post_bank_single,
            first,
            bank_access_first,
            missing,
            missing_route,
            blocking,
            unresolved,
            actionable,
            entrance,
        };

        // New diagnoses end the current search job before either row cursor can
        // advance; retain the largest admitted one, since Hint overlay rows can
        // survive a later, smaller diagnosis.
        let plan_item_rows = required_plan_rows.min(
            preflights
                .missing
                .reservation()
                .max_plan_item_rows
                .max(preflights.missing_route.reservation().max_plan_item_rows),
        );
        let carry_capacity = preflights
            .missing
            .reservation()
            .max_missing_carry_ids
            .max(preflights.missing_route.reservation().max_missing_carry_ids);
        let missing_result_bytes = preflights
            .missing
            .reservation()
            .result_bytes
            .max(preflights.missing_route.reservation().result_bytes);
        // These owners exist only after the bank-fetch transitions in
        // `handle_search` or `begin_fetchable_first`; diagnostic searches stay
        // reachable with bank fetch disabled and are charged below.
        let (
            bank_plan_bytes,
            planner_bytes,
            planned_rows_bytes,
            bank_direct_bytes,
            bank_planned_bytes,
            fetchable_state_bytes,
            fetchable_edge_bytes,
            post_bank_state_bytes,
            bank_undo_bytes,
        ) = if options.allow_bank_fetch {
            let bank_plan_bytes =
                BankFetchPlan::heap_bound(plan_item_rows).ok_or(RouteJobError::Budget)?;
            let planner_bytes = PlanningRowsCursor::heap_bound(bank_rows, plan_item_rows)
                .ok_or(RouteJobError::Budget)?;
            let planned_rows_bytes = PlanningRowsCursor::rows_heap_bound(bank_rows, plan_item_rows)
                .ok_or(RouteJobError::Budget)?;
            let planned_rows = bank_rows
                .checked_add(plan_item_rows)
                .ok_or(RouteJobError::Budget)?;
            let bank_direct_bytes =
                BankFetchCursor::heap_bound(bank_rows, plan_item_rows, stand_rows)
                    .ok_or(RouteJobError::Budget)?;
            let bank_planned_bytes =
                BankFetchCursor::heap_bound(planned_rows, plan_item_rows, stand_rows)
                    .ok_or(RouteJobError::Budget)?;
            let fetchable_state_bytes = FetchableStateCursor::heap_bound(
                state,
                planned_rows,
                !request.world.banks().is_empty(),
            )
            .ok_or(RouteJobError::Budget)?;
            let fetchable_edge_bytes =
                FetchableEdgeCursor::heap_bound(&request.world.graph, options.allow_teleports)
                    .ok_or(RouteJobError::Budget)?;
            let state_growth = state
                .growth_bound(plan_item_rows, plan_item_rows)
                .ok_or(RouteJobError::Budget)?;
            let post_bank_state_bytes = state_growth
                .inventory_new_bytes
                .checked_add(state_growth.worn_new_bytes)
                .ok_or(RouteJobError::Budget)?;
            let bank_undo_bytes = plan_item_rows
                .checked_mul(2)
                .and_then(|rows| rows.checked_mul(std::mem::size_of::<RouteBankUndo>()))
                .ok_or(RouteJobError::Budget)?;
            (
                bank_plan_bytes,
                planner_bytes,
                planned_rows_bytes,
                bank_direct_bytes,
                bank_planned_bytes,
                fetchable_state_bytes,
                fetchable_edge_bytes,
                post_bank_state_bytes,
                bank_undo_bytes,
            )
        } else {
            (0, 0, 0, 0, 0, 0, 0, 0, 0)
        };
        let risk = script::combat::risk::assessment_heap_bounds().ok_or(RouteJobError::Budget)?;
        let risk_admission_bytes =
            script::combat::risk::admission_peak_heap_bytes().ok_or(RouteJobError::Budget)?;
        let assessment_future_bytes =
            route_assessment_future_layout_bytes(&request.world, lease, request.admission)
                .ok_or(RouteJobError::Budget)?;
        let risk_tables_bytes =
            risk_tables_build_peak_bytes(&request.world).ok_or(RouteJobError::Budget)?;
        let candidate_bytes = candidate_capacity
            .checked_mul(std::mem::size_of::<WorldTile>())
            .ok_or(RouteJobError::Budget)?;
        let (arrival_heap_bytes, arrival_future_bytes) =
            arrival_filter_charge(request, candidate_capacity)?;
        let basis_avoid_bytes =
            arc_slice_heap_bytes::<AvoidRect>(avoid_capacity).ok_or(RouteJobError::Budget)?;

        // Candidate storage is retained across stages. Reserve it once as
        // input rather than again beside each search's scratch.
        let input_bytes = route_capture_bytes(request, state, thread_name_bytes)
            .and_then(|bytes| bytes.checked_add(candidate_bytes))
            .ok_or(RouteJobError::Budget)?;

        let mut result_bytes = std::mem::size_of::<RouteJobOutput>()
            .checked_add(route_bytes.checked_mul(2).ok_or(RouteJobError::Budget)?)
            .and_then(|bytes| bytes.checked_add(bank_plan_bytes))
            .and_then(|bytes| bytes.checked_add(risk.retained_bytes))
            .and_then(|bytes| {
                carry_capacity
                    .checked_mul(std::mem::size_of::<MissingCarry>())
                    .and_then(|missing| bytes.checked_add(missing))
            })
            .and_then(|bytes| {
                preflights
                    .blocking
                    .reservation()
                    .result_bytes
                    .checked_add(bytes)
            })
            .and_then(|bytes| {
                route_output_detail_bound(request, carry_capacity)
                    .and_then(|detail| bytes.checked_add(detail))
            })
            .and_then(|bytes| {
                basis_avoid_bytes
                    .checked_mul(2)
                    .and_then(|avoid| bytes.checked_add(avoid))
            })
            .ok_or(RouteJobError::Budget)?;
        result_bytes = result_bytes.max(preflights.unresolved.reservation().result_bytes);
        if let Some(actionable) = &preflights.actionable {
            result_bytes = result_bytes.max(actionable.reservation().result_bytes);
        }
        result_bytes = result_bytes.max(preflights.entrance.reservation().result_bytes);
        result_bytes = result_bytes
            .checked_add(state.quest_evidence.as_ref().map_or(
                0,
                nav_planner::quest_gates::QuestEvidence::owned_provider_bytes,
            ))
            .ok_or(RouteJobError::Budget)?;

        let mut peak = input_bytes
            .checked_add(result_bytes)
            .ok_or(RouteJobError::Budget)?;
        let mut include_peak = |extra: usize| -> Result<(), RouteJobError> {
            let total = input_bytes
                .checked_add(extra)
                .ok_or(RouteJobError::Budget)?;
            peak = peak.max(total);
            Ok(())
        };
        let search_working_bytes = bank_plan_bytes
            .checked_add(planned_rows_bytes)
            .and_then(|bytes| bytes.checked_add(fetchable_state_bytes))
            .and_then(|bytes| bytes.checked_add(fetchable_edge_bytes))
            .and_then(|bytes| bytes.checked_add(post_bank_state_bytes))
            .and_then(|bytes| bytes.checked_add(bank_undo_bytes))
            .ok_or(RouteJobError::Budget)?;
        include_peak(
            arrival_heap_bytes
                .checked_add(arrival_future_bytes)
                .ok_or(RouteJobError::Budget)?,
        )?;
        for search in [
            Some(&preflights.single),
            options
                .allow_bank_fetch
                .then_some(&preflights.post_bank_single),
            Some(&preflights.first),
            Some(&preflights.missing),
            Some(&preflights.missing_route),
            Some(&preflights.blocking),
            Some(&preflights.unresolved),
            Some(&preflights.entrance),
        ]
        .into_iter()
        .flatten()
        .chain(preflights.actionable.as_ref())
        {
            include_peak(
                search
                    .input_bytes()
                    .checked_add(search.reservation().peak_bytes)
                    .and_then(|bytes| bytes.checked_add(search.reservation().future_layout_bytes))
                    .and_then(|bytes| bytes.checked_add(search_working_bytes))
                    .ok_or(RouteJobError::Budget)?,
            )?;
        }
        if options.allow_bank_fetch {
            include_peak(
                preflights
                    .bank_access_first
                    .input_bytes()
                    .checked_add(preflights.bank_access_first.reservation().peak_bytes)
                    .and_then(|bytes| {
                        bytes.checked_add(
                            preflights
                                .bank_access_first
                                .reservation()
                                .future_layout_bytes,
                        )
                    })
                    .and_then(|bytes| bytes.checked_add(search_working_bytes))
                    .and_then(|bytes| bytes.checked_add(bank_direct_bytes.max(bank_planned_bytes)))
                    .ok_or(RouteJobError::Budget)?,
            )?;
            include_peak(
                missing_result_bytes
                    .checked_add(planner_bytes)
                    .ok_or(RouteJobError::Budget)?,
            )?;
            include_peak(
                missing_result_bytes
                    .checked_add(planned_rows_bytes)
                    .and_then(|bytes| bytes.checked_add(bank_planned_bytes))
                    .ok_or(RouteJobError::Budget)?,
            )?;
            include_peak(
                missing_result_bytes
                    .checked_add(bank_direct_bytes)
                    .ok_or(RouteJobError::Budget)?,
            )?;
            include_peak(
                planned_rows_bytes
                    .checked_add(fetchable_state_bytes)
                    .and_then(|bytes| bytes.checked_add(fetchable_edge_bytes))
                    .ok_or(RouteJobError::Budget)?,
            )?;
            include_peak(
                planned_rows_bytes
                    .checked_add(fetchable_state_bytes)
                    .and_then(|bytes| {
                        preflights
                            .first
                            .input_bytes()
                            .checked_add(preflights.first.reservation().peak_bytes)
                            .and_then(|bytes| {
                                bytes
                                    .checked_add(preflights.first.reservation().future_layout_bytes)
                            })
                            .and_then(|search| bytes.checked_add(search))
                    })
                    .ok_or(RouteJobError::Budget)?,
            )?;
            include_peak(
                bank_plan_bytes
                    .checked_add(post_bank_state_bytes)
                    .and_then(|bytes| bytes.checked_add(bank_undo_bytes))
                    .and_then(|bytes| {
                        preflights
                            .post_bank_single
                            .input_bytes()
                            .checked_add(preflights.post_bank_single.reservation().peak_bytes)
                            .and_then(|bytes| {
                                bytes.checked_add(
                                    preflights
                                        .post_bank_single
                                        .reservation()
                                        .future_layout_bytes,
                                )
                            })
                            .and_then(|search| bytes.checked_add(search))
                    })
                    .ok_or(RouteJobError::Budget)?,
            )?;
        }
        include_peak(
            route_bytes
                .checked_add(bank_plan_bytes)
                .and_then(|bytes| {
                    risk_tables_bytes
                        .checked_add(risk.peak_bytes)
                        .and_then(|risk| risk.checked_add(assessment_future_bytes))
                        .and_then(|risk| bytes.checked_add(risk))
                })
                .ok_or(RouteJobError::Budget)?,
        )?;
        include_peak(
            route_bytes
                .checked_add(bank_plan_bytes)
                .and_then(|bytes| {
                    risk_tables_bytes
                        .checked_add(risk_admission_bytes)
                        .and_then(|risk| risk.checked_add(assessment_future_bytes))
                        .and_then(|risk| bytes.checked_add(risk))
                })
                .ok_or(RouteJobError::Budget)?,
        )?;
        let available = peak.checked_sub(input_bytes).ok_or(RouteJobError::Budget)?;
        if peak > ROUTE_WORK_LIMIT_BYTES || result_bytes > available {
            return Err(RouteJobError::Budget);
        }
        let scratch_bytes = peak
            .checked_sub(input_bytes)
            .and_then(|bytes| bytes.checked_sub(result_bytes))
            .ok_or(RouteJobError::Budget)?;
        Ok((
            Self {
                revision: InputRevision::FIRST,
                input_bytes,
                scratch_bytes,
                result_bytes,
                assessment_future_bytes,
                plan_item_rows,
            },
            preflights,
        ))
    }
}

pub(super) fn route_vec_bytes<T>(values: &Vec<T>) -> Option<usize> {
    values.capacity().checked_mul(std::mem::size_of::<T>())
}

pub(super) fn route_capture_bytes(
    request: &ScriptRouteRequest,
    state: &WorldState,
    thread_name_bytes: usize,
) -> Option<usize> {
    let mut bytes = std::mem::size_of::<RouteJob>()
        .checked_add(std::mem::size_of::<RouteWorkJob>())?
        .checked_add(std::mem::size_of::<ScriptRouteRequest>())?
        .checked_add(thread_name_bytes)?
        .checked_add(state.try_shared_retained_bytes()?)?
        .checked_add(route_vec_bytes(&request.bank)?)?
        .checked_add(arc_slice_heap_bytes::<AvoidRect>(request.avoid().len())?)?;
    if let Some(goals) = &request.candidate_goals {
        bytes = bytes.checked_add(goals.retained_bytes()?)?;
    }
    if let Some(geometry) = &request.live_geometry {
        bytes = bytes.checked_add(route_vec_bytes(&geometry.flags)?)?;
    }
    if let Some(exclusions) = request.exclusions.as_deref() {
        bytes = bytes.checked_add(route_exclusions_heap_bytes(exclusions)?)?;
    }
    Some(bytes)
}

pub(super) fn route_excluded_target_bytes(capacity: usize) -> Option<usize> {
    if capacity == 0 {
        return Some(0);
    }
    // The same RawTable layout used by WorldState::growth_bound: one
    // control byte per bucket and one trailing 16-byte SIMD group.
    let buckets = if capacity < 4 {
        4
    } else if capacity < 8 {
        8
    } else if capacity < 15 {
        16
    } else {
        capacity
            .checked_mul(8)?
            .checked_div(7)?
            .checked_next_power_of_two()?
    };
    buckets
        .checked_mul(std::mem::size_of::<WorldTile>())?
        .checked_add(buckets)?
        .checked_add(16)
}

pub(super) const ROUTE_WORK_LIMIT_BYTES: usize = 192 * 1024 * 1024;

pub(super) fn arc_slice_heap_bytes<T>(length: usize) -> Option<usize> {
    let payload = std::alloc::Layout::array::<T>(length).ok()?;
    let (layout, _) = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(payload)
        .ok()?;
    Some(layout.pad_to_align().size())
}

fn route_exclusions_heap_bytes(exclusions: &ScriptRouteExclusions) -> Option<usize> {
    let payload = std::alloc::Layout::new::<ScriptRouteExclusions>();
    let (layout, _) = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(payload)
        .ok()?;
    let mut bytes = layout.pad_to_align().size();
    for allocation in [
        exclusions
            .avoid
            .capacity()
            .checked_mul(std::mem::size_of::<AvoidRect>())?,
        exclusions
            .avoid_wire
            .capacity()
            .checked_mul(std::mem::size_of::<script::interact::InspectAvoidWire>())?,
        exclusions
            .cross
            .capacity()
            .checked_mul(std::mem::size_of::<Arc<str>>())?,
    ] {
        bytes = bytes.checked_add(allocation)?;
    }
    for value in &exclusions.cross {
        bytes = bytes.checked_add(arc_slice_heap_bytes::<u8>(value.len())?)?;
    }
    Some(bytes)
}

fn risk_tables_build_peak_bytes(world: &NavWorld) -> Option<usize> {
    let Some(combat) = crate::admission::combat_tables_for_estimate(world) else {
        return Some(0);
    };
    let rows = combat
        .selected()
        .npc_names()
        .map_or(0, |names| names.rows.len());
    let backing_bytes =
        rows.checked_mul(std::mem::size_of::<(i32, script::combat::risk::KindRisk)>())?;
    let mut checkpoint: crate::admission::RouteYieldCallback = crate::admission::route_yield_unit;
    let future = script::combat::risk::RiskTables::build_cooperative(&combat, &mut checkpoint);
    let future_bytes = std::mem::size_of_val(&future);
    std::mem::drop(future);
    std::mem::size_of::<script::combat::risk::RiskTables>()
        .checked_add(backing_bytes.checked_mul(2)?)?
        .checked_add(future_bytes)
}

struct TextByteCounter(usize);

impl std::fmt::Write for TextByteCounter {
    fn write_str(&mut self, value: &str) -> std::fmt::Result {
        self.0 = self.0.checked_add(value.len()).ok_or(std::fmt::Error)?;
        Ok(())
    }
}

fn route_output_detail_bound(
    request: &ScriptRouteRequest,
    missing_capacity: usize,
) -> Option<usize> {
    use std::fmt::Write as _;

    let mut context = TextByteCounter(0);
    write!(
        &mut context,
        "native walk route failed: {:?} arrival from ({}, {}, {}) to ({}, {}, {}) within radius {}",
        request.arrival,
        request.from.x,
        request.from.z,
        request.from.level,
        request.to.x,
        request.to.z,
        request.to.level,
        request.radius
    )
    .ok()?;
    let hint_extra = ZONE_HINT_PREFIX
        .len()
        .saturating_sub(BLOCKED_ZONES_PREFIX.len());
    let blocked = if let Some(table) = request.world.graph.zones.as_ref() {
        table
            .blocking_detail_bytes_bound()
            .checked_add(hint_extra)?
            .checked_add(SCRIPT_DANGER_HINT.len())?
            .checked_add(2)?
    } else {
        crate::walk_map::LEGACY_ZONES_DETAIL.len()
    };
    let blocked_with_context = blocked.checked_add(2)?.checked_add(context.0)?;
    let item_name_bytes = request
        .world
        .transport_item_name_bytes_bound()
        .max("item #".len() + 11);
    let supply_row_bytes = 58usize.checked_add(item_name_bytes)?;
    let supply_bytes = missing_capacity
        .checked_mul(supply_row_bytes)?
        .checked_add(missing_capacity.saturating_sub(1).checked_mul(2)?)?;
    let mut diagnostic_limit = TextByteCounter(0);
    write_diagnostic_cutoff_detail(
        &mut diagnostic_limit,
        usize::MAX,
        DiagnosisChecks::default(),
    )
    .ok()?;
    let mut all_checked = TextByteCounter(0);
    write_diagnostic_cutoff_detail(&mut all_checked, usize::MAX, DiagnosisChecks(u8::MAX)).ok()?;
    diagnostic_limit.0 = diagnostic_limit.0.max(all_checked.0);
    let detail_len = blocked_with_context
        .checked_add(2)?
        .checked_add(diagnostic_limit.0)?
        .checked_add(if supply_bytes == 0 {
            0
        } else {
            supply_bytes.checked_add(2)?
        })?;
    let search_result_bytes = "search_result="
        .len()
        .checked_add("BudgetExhausted nodes_settled=".len())?
        .checked_add(usize::MAX.ilog10() as usize + 1)?
        .checked_add(" (incomplete search)".len())?;
    let detail_len = detail_len
        .max("candidate_goal_tier=preferred".len())
        .checked_add(search_result_bytes.checked_add(2)?)?;
    detail_len.checked_add(arc_slice_heap_bytes::<u8>(detail_len)?)
}

pub(super) fn arrival_filter_needed(request: &ScriptRouteRequest) -> bool {
    request.radius > 0
        && request.loc_id.is_none()
        && request.arrival != ArrivalKind::Area
        && request.live_geometry.is_none()
}

fn arrival_collision_flags(
    collision: &nav_planner::collision::WorldCollision,
    tile: WorldTile,
) -> Option<i32> {
    crate::walk_permissions::packed_arrival_flags(collision, tile)
}

pub(super) async fn route_arrival_filter_future(
    world: Arc<NavWorld>,
    mut candidates: Vec<WorldTile>,
    destination: WorldTile,
    radius: i32,
    bounds: api::query::ArrivalCollisionBounds,
    checkpoint: crate::admission::RouteYieldCallback,
) -> Vec<WorldTile> {
    let mut checkpoint = || checkpoint();
    api::query::retain_arrival_candidates_cooperative(
        &mut candidates,
        destination,
        radius,
        bounds,
        move |tile| arrival_collision_flags(&world.collision, tile),
        &mut checkpoint,
    )
    .await;
    candidates
}

fn arrival_filter_charge(
    request: &ScriptRouteRequest,
    candidate_capacity: usize,
) -> Result<(usize, usize), RouteJobError> {
    if !arrival_filter_needed(request) {
        return Ok((0, 0));
    }
    let collision = &request.world.collision;
    let bounds = api::query::ArrivalCollisionBounds::new(
        collision.origin.x,
        collision.origin.z,
        collision.width,
        collision.height,
    )
    .ok_or(RouteJobError::Budget)?;
    let heap_bytes =
        api::query::arrival_candidates_heap_bound(request.radius, candidate_capacity, bounds)
            .ok_or(RouteJobError::Budget)?;
    let future = route_arrival_filter_future(
        Arc::clone(&request.world),
        Vec::new(),
        request.to,
        request.radius,
        bounds,
        crate::admission::route_yield_unit,
    );
    Ok((heap_bytes, std::mem::size_of_val(&future)))
}

impl api::work::WorkFamilySpec for RouteWorkSpec {
    const FAMILY: api::work::WorkFamily = api::work::WorkFamily::Route;
    type Input = RouteSubmission;
    type Output = RouteStageResult;
    type Error = RouteJobError;
    type Phase = nav_planner::contract::RoutePhase;

    fn revision(input: &Self::Input) -> InputRevision {
        input.revision
    }

    fn charge(input: &Self::Input) -> api::work::WorkCharge {
        api::work::WorkCharge::new(
            input.input_bytes,
            input.scratch_bytes,
            input.result_bytes,
            0,
        )
    }

    fn map_cancellation(reason: Cancellation) -> Cancellation {
        reason
    }
}
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RouteWorkSpec>();
};
