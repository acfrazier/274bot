use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use super::route_inspect;
use api::bank_memory::Origin;
use api::identity::{Cancellation, PublishSequence, RequestId, Scope, Settlement, WorkIdentity};
use api::process_condition::ProcessConditions;
use api::quest_progress::EvidenceStamp;
use api::snapshot::{GameSnapshot, SnapshotView, WorldTile};
use api::work::{
    Checkpoint, CooperativeJob, InputRevision, RetainedState, StepContext, StepOutcome,
    SubmissionRefusal, WorkAdmission, WorkTicket,
};
use nav_executor::Traveller;
use nav_planner::arrival::ArrivalKind;
use nav_planner::bank_fetch::{
    verifies_by_trip, BankFetchCursor, BankFetchPlan, BankRows, BankStep, FetchableEdgeCursor,
    FetchableStateCursor, PlanningRowsCursor,
};
use nav_planner::contract::{NavLease, RoutePlanLease};
use nav_planner::producer::{lease as nav_lease, OwnerResultLedger, OwnerResultReservation};
use nav_planner::router::{
    AvoidRect, BlockerDiagnosis, CompactFallbackRoute, CompactRoute, CursorStep, FindOptions,
    MissingReqView, MissingRequirements, Route, RouteError, SearchCursor, SearchOutcome,
    SearchPreflight, SearchRequest, SearchRequestShape, ZoneCause, FIRST_TARGET_BUDGET,
    NODE_BUDGET,
};
use nav_planner::world::NavWorld;
use nav_planner::zones::{ZoneExempt, ZoneFilterOwned, ZoneKey};
use nav_planner::WorldState;
use script::work_admission::{cancellation::WorkCancellation, WorkService};

use crate::walk_permissions::DangerDecision;
use crate::walk_plan::{PendingBankFetch, RouteOutcome, RoutePath, RouteSearchResultKind};

// The real v17 Dusty-key diagnosis needs 679,226 settlements before it
// finds the actionable item. Two first-goal allowances retain that result
// while bounding all post-failure searches together (about 180 MB of tables).
const DIAGNOSTIC_BUDGET: usize = 2 * FIRST_TARGET_BUDGET;
// Entrance-rule floods leave half of the remaining allowance for the following
// danger-zone check, which can otherwise be cut off by reachable ground.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct DiagnosisChecks(u8);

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

    fn record(&mut self, purpose: RouteSearchPurpose) {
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

fn diagnostic_cutoff_detail(settled: usize, checks: DiagnosisChecks) -> String {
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
    identity: WorkIdentity,
    revision: InputRevision,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    cancellation: WorkCancellation<RouteWorkSpec>,
    active: bool,
}
impl RouteTicketOwner {
    fn ticket(&self) -> WorkTicket<RouteWorkSpec> {
        WorkTicket::new(self.identity, self.revision)
    }

    fn abandon(&mut self, reason: Cancellation) {
        if self.active {
            self.active = false;
            self.cancellation.abandon(reason);
        }
    }

    fn settled(&mut self) {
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
    fn origin(&self) -> Option<RequestId> {
        match self {
            Self::Walk {
                authority: Some(authority),
            }
            | Self::Advisory { authority, .. } => RequestId::from_raw(authority.request_id().get()),
            Self::Walk { authority: None } => None,
        }
    }

    /// Whether the cleanup of a revoked or ended walk may discard work of this
    /// kind. Walk work always belongs to the walk. Advisory work has its own
    /// owner (its `HostAuthority`): only an advisory whose owner is already
    /// revoked is discarded, silently, because nobody awaits it.
    fn walk_cleanup_discards(&self) -> bool {
        match self {
            Self::Walk { .. } => true,
            Self::Advisory { authority, .. } => !authority.live(),
        }
    }
}

impl RouteDemand {
    fn generation(&self) -> u64 {
        match self {
            Self::Pending { request, .. } => request.generation,
            Self::Preparing { generation, .. } => *generation,
            Self::Prepared(job) => job.generation(),
        }
    }

    fn request_id(&self) -> u64 {
        match self {
            Self::Pending { request, .. } => request.request_id,
            Self::Preparing { request_id, .. } => *request_id,
            Self::Prepared(job) => job.request_id(),
        }
    }

    fn matches(&self, generation: u64, request_id: u64) -> bool {
        self.generation() == generation && self.request_id() == request_id
    }

    fn signal_completion(self) {
        match self {
            Self::Pending { request, .. } => request.completion.signal(),
            Self::Prepared(job) => job.request.completion.signal(),
            Self::Preparing { .. } => {}
        }
    }
    fn kind(&self) -> Option<RouteDemandKind> {
        match self {
            Self::Pending { kind, .. } => Some(kind.clone()),
            Self::Preparing { kind, .. } => Some(kind.clone()),
            Self::Prepared(job) => job.kind.as_ref().cloned(),
        }
    }
}

struct RouteWorkSpec;

#[expect(
    clippy::large_enum_variant,
    reason = "A completed result retains its charged inline state without another allocation."
)]
enum RouteStageResult {
    Continue(Box<RouteJob>),
    Complete(RouteJobOutput),
}

struct RouteWorkJob {
    job: Option<Box<RouteJob>>,
}

impl RouteWorkJob {
    fn new(job: Box<RouteJob>) -> Self {
        Self { job: Some(job) }
    }

    fn into_job(mut self) -> Box<RouteJob> {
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
struct RouteSubmission {
    revision: InputRevision,
    input_bytes: usize,
    scratch_bytes: usize,
    result_bytes: usize,
    assessment_future_bytes: usize,
    plan_item_rows: usize,
}

struct RoutePreflights {
    single: SearchPreflight,
    post_bank_single: SearchPreflight,
    first: SearchPreflight,
    bank_access_first: SearchPreflight,
    missing: SearchPreflight,
    missing_route: SearchPreflight,
    blocking: SearchPreflight,
    unresolved: SearchPreflight,
    actionable: Option<SearchPreflight>,
    entrance: SearchPreflight,
}

fn route_search_options(request: &ScriptRouteRequest) -> FindOptions {
    if request.admission.decision.policy == crate::admission::RiskPolicy::Proceed {
        FindOptions {
            zones: ZoneExempt::all(),
            ..request.opts
        }
    } else {
        request.opts
    }
}

fn strict_bank_access_options(mut options: FindOptions) -> FindOptions {
    options.allow_bank_fetch = false;
    options.prefer_target_order = true;
    options
}

fn route_blocker_diagnosis(request: &ScriptRouteRequest) -> BlockerDiagnosis {
    if request.radius <= 0 && request.candidate_goals.is_none() {
        BlockerDiagnosis::SingleTarget
    } else {
        BlockerDiagnosis::FirstGoal
    }
}

fn copy_boxed_slice<T: Copy>(values: &[T]) -> Result<Box<[T]>, RouteJobError> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(values.len())
        .map_err(|_| RouteJobError::Allocation)?;
    copy.extend_from_slice(values);
    Ok(copy.into_boxed_slice())
}

impl RouteSubmission {
    fn prepare(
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

        // New diagnoses end the current search job before either row cursor
        // can advance. Retain the largest admitted diagnosis because Hint
        // overlay rows can survive a later, smaller diagnosis.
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
        // `handle_search` or `begin_fetchable_first`. Diagnostic searches
        // remain reachable with bank fetch disabled and stay charged below.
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

fn route_vec_bytes<T>(values: &Vec<T>) -> Option<usize> {
    values.capacity().checked_mul(std::mem::size_of::<T>())
}

fn route_capture_bytes(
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

fn route_excluded_target_bytes(capacity: usize) -> Option<usize> {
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

const ROUTE_WORK_LIMIT_BYTES: usize = 192 * 1024 * 1024;

fn arc_slice_heap_bytes<T>(length: usize) -> Option<usize> {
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

fn arrival_filter_needed(request: &ScriptRouteRequest) -> bool {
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

async fn route_arrival_filter_future(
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
enum RouteJobStage {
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
enum RouteSearchPurpose {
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
enum RouteGoalCopy {
    None,
    First,
    CandidateFallback,
    Missing,
    Fetchable,
    Diagnostics,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteRestoreNext {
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
    request: Box<ScriptRouteRequest>,
    thread_name: String,
    kind: Option<RouteDemandKind>,
    // Minted under the service lock that also covers submission.
    identity: Option<WorkIdentity>,
    revision: InputRevision,
    admission_capacity: Option<PublishSequence>,
    lease: NavLease,
    state: Arc<WorldState>,
    basis_avoid: Arc<[AvoidRect]>,
    submission: RouteSubmission,
    preflights: RoutePreflights,
    bank_rows_limit: usize,
    gap_custody: Option<OwnerResultReservation>,
    boundary_ready: bool,
    stage: RouteJobStage,
    target_cursor: Option<RouteTargetCursor>,
    target_sort_started: bool,
    target_priority: Option<RouteTargetPriority>,
    arrival_future: Option<RouteArrivalFuture>,
    targets: Vec<WorldTile>,
    first_preferred: Vec<WorldTile>,
    first_fallback_enabled: bool,
    goal_copy: Vec<WorldTile>,
    fallback_copy: Vec<WorldTile>,
    goal_copy_index: usize,
    fallback_copy_index: usize,
    goal_copy_kind: RouteGoalCopy,
    search_cursor: Option<SearchCursor>,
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
    diagnostic_budget: usize,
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
struct RouteBankUndo {
    id: i32,
    inventory: Option<i32>,
    worn: bool,
}

impl RouteJob {
    fn prepare(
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
                Err(shared) => {
                    super::try_clone_world_state(&shared).map_err(|_| RouteJobError::Allocation)?
                }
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

    fn submission(&self) -> &RouteSubmission {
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

    fn owned_retained_bytes(&self) -> Option<usize> {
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

    fn prepare_continuation(&mut self) -> Result<(), RouteJobError> {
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

    fn generation(&self) -> u64 {
        self.request.generation
    }

    fn request_id(&self) -> u64 {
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

impl CooperativeJob for RouteJob {
    type Output = RouteJobOutput;
    type Error = RouteJobError;
    type Phase = nav_planner::contract::RoutePhase;

    fn step(
        &mut self,
        ctx: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        match ctx.checkpoint() {
            Checkpoint::Continue => {}
            Checkpoint::Yield | Checkpoint::Cancel(_) => return StepOutcome::Yielded,
        }
        loop {
            match ctx.checkpoint() {
                Checkpoint::Continue => {}
                Checkpoint::Yield | Checkpoint::Cancel(_) => return StepOutcome::Yielded,
            }
            match self.stage {
                RouteJobStage::Targets => {
                    let finished = self.advance_targets();
                    if finished {
                        if let Err(error) = self.start_arrival_filter() {
                            return StepOutcome::Failed(error);
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::Arrival => {
                    let Some(future) = self.arrival_future.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let mut poll_context = Context::from_waker(Waker::noop());
                    match future.as_mut().poll(&mut poll_context) {
                        Poll::Ready(targets) => {
                            self.targets = targets;
                            self.arrival_future = None;
                            if let Err(error) = self.prepare_search_targets() {
                                return StepOutcome::Failed(error);
                            }
                        }
                        Poll::Pending => match ctx.consume_unit() {
                            Checkpoint::Continue => {}
                            Checkpoint::Yield | Checkpoint::Cancel(_) => {
                                return StepOutcome::Yielded;
                            }
                        },
                    }
                }
                RouteJobStage::CopyTargets => {
                    if self.advance_goal_copy() {
                        continue;
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::CopyAvoid => {
                    if let Some(&avoid) = self.request.avoid().get(self.search_avoid_index) {
                        self.search_avoid.push(avoid);
                        self.search_avoid_index += 1;
                    } else {
                        self.stage = RouteJobStage::Search;
                        continue;
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::PlanRows => {
                    let done = {
                        let Some(cursor) = self.planning_cursor.as_mut() else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        let Some(missing) = self.missing_requirements.as_ref() else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        cursor.advance(&self.request.bank, missing)
                    };
                    if done {
                        let Some(rows) = self
                            .planning_cursor
                            .take()
                            .and_then(|mut cursor| cursor.take_rows())
                        else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        if self.search_purpose == RouteSearchPurpose::MissingTargets {
                            self.fetchable_rows = Some(rows);
                            self.fetchable_rows_planned = true;
                            if let Err(error) = self.start_fetchable_overlay() {
                                return StepOutcome::Failed(error);
                            }
                        } else {
                            self.planned_rows = Some(rows);
                            if let Err(error) = self.start_bank_cursor() {
                                return StepOutcome::Failed(error);
                            }
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::BankPlan => {
                    let done = {
                        let Some(cursor) = self.bank_cursor.as_mut() else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        let bank = self
                            .planned_rows
                            .as_deref()
                            .unwrap_or(self.request.bank.as_slice());
                        let Some(missing) = self.missing_requirements.as_ref() else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        cursor.advance(
                            missing,
                            &self.state,
                            bank,
                            self.request.world.banks(),
                            self.request.from,
                            &self.request.world.collision,
                        )
                    };
                    if done {
                        let has_access = self
                            .bank_cursor
                            .as_ref()
                            .and_then(BankFetchCursor::planned_access)
                            .is_some();
                        if has_access {
                            self.schedule_search(RouteSearchPurpose::BankAccess);
                        } else if let Some(plan) = self
                            .bank_cursor
                            .take()
                            .and_then(|mut cursor| cursor.take_plan())
                        {
                            self.bank_plan = Some(plan);
                            self.bank_plan_capture_step = 0;
                            self.stage = RouteJobStage::ApplyBankPlan;
                        } else {
                            self.bank_cursor = None;
                            self.advance_target_after_bank_failure();
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::FetchableEdges => {
                    if !self.fetchable_overlay_ready {
                        let captured = {
                            let Some(edges) = self.fetchable_edges.as_mut() else {
                                return StepOutcome::Failed(RouteJobError::ResultShape);
                            };
                            edges.capture_strict(&self.request.world.graph, &self.state)
                        };
                        if captured {
                            self.stage = RouteJobStage::FetchableState;
                        }
                    } else {
                        let opened = {
                            let Some(edges) = self.fetchable_edges.as_mut() else {
                                return StepOutcome::Failed(RouteJobError::ResultShape);
                            };
                            edges.opens_next(&self.request.world.graph, &self.state)
                        };
                        match opened {
                            Some(true) => {
                                if let Err(error) = self.prepare_goal_copy(
                                    RouteGoalCopy::Fetchable,
                                    RouteSearchPurpose::FetchableFirst,
                                ) {
                                    return StepOutcome::Failed(error);
                                }
                            }
                            Some(false) => {
                                let next = if let Some(route) = self.strict_fallback.take() {
                                    self.outcome = Some(RouteJobOutcome::Route(route));
                                    RouteRestoreNext::AssessRoute
                                } else {
                                    RouteRestoreNext::Diagnostics
                                };
                                if let Err(error) = self.start_restore_fetchable(next) {
                                    return StepOutcome::Failed(error);
                                }
                            }
                            None => {}
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::FetchableState => {
                    let Some(cursor) = self.fetchable_cursor.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let Some(state) = Arc::get_mut(&mut self.state) else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    match cursor.advance(state) {
                        Ok(true) => {
                            self.fetchable_overlay_ready = true;
                            self.stage = RouteJobStage::FetchableEdges;
                        }
                        Ok(false) => {}
                        Err(_) => return StepOutcome::Failed(RouteJobError::Allocation),
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::RestoreFetchable => {
                    let Some(cursor) = self.fetchable_cursor.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let Some(state) = Arc::get_mut(&mut self.state) else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let restored = cursor.restore_next(state);
                    if restored {
                        if let Err(error) = self.finish_fetchable_restore() {
                            return StepOutcome::Failed(error);
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::ApplyBankPlan => {
                    if !self.bank_undo_reserved {
                        let missing_capacity = self.submission.plan_item_rows;
                        let Some(capacity) = missing_capacity.checked_mul(2) else {
                            return StepOutcome::Failed(RouteJobError::Budget);
                        };
                        if self.bank_undo.try_reserve_exact(capacity).is_err() {
                            return StepOutcome::Failed(RouteJobError::Allocation);
                        }
                        self.bank_undo_reserved = true;
                    }
                    let Some(plan) = self.bank_plan.as_ref() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    if let Some(step) = plan.steps().get(self.bank_plan_capture_step) {
                        let id = match step {
                            BankStep::Withdraw { id, .. }
                            | BankStep::WithdrawXAmount { id, .. }
                            | BankStep::Wear { id } => Some(*id),
                            _ => None,
                        };
                        if let Some(id) = id {
                            self.bank_undo.push(RouteBankUndo {
                                id,
                                inventory: self.state.inv.get(&id).copied(),
                                worn: self.state.worn.contains(&id),
                            });
                        }
                        self.bank_plan_capture_step += 1;
                        match ctx.consume_unit() {
                            Checkpoint::Continue => {}
                            Checkpoint::Yield | Checkpoint::Cancel(_) => {
                                return StepOutcome::Yielded;
                            }
                        }
                        continue;
                    }
                    if !self.bank_apply_reserved {
                        let missing_capacity = self.submission.plan_item_rows;
                        let Some(state) = Arc::get_mut(&mut self.state) else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        if state.inv.try_reserve(missing_capacity).is_err()
                            || state.worn.try_reserve(missing_capacity).is_err()
                        {
                            return StepOutcome::Failed(RouteJobError::Allocation);
                        }
                        self.bank_apply_reserved = true;
                    }
                    let Some(state) = Arc::get_mut(&mut self.state) else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let Some(plan) = self.bank_plan.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    if plan.apply_next(state) {
                        self.schedule_search(RouteSearchPurpose::PostBank);
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::RollbackBankState => {
                    if self.bank_rollback_index == 0 {
                        self.bank_undo.clear();
                        self.bank_plan = None;
                        self.bank_apply_reserved = false;
                        self.bank_undo_reserved = false;
                        self.bank_plan_capture_step = 0;
                        self.bank_plan_apply_step = 0;
                        self.finish_bank_failure();
                        continue;
                    }
                    self.bank_rollback_index -= 1;
                    let undo = self.bank_undo[self.bank_rollback_index];
                    let Some(state) = Arc::get_mut(&mut self.state) else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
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
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::CopyBankAvoid => {
                    if let Some(&avoid) = self.request.avoid().get(self.bank_avoid_index) {
                        self.bank_avoid_copy.push(avoid);
                        self.bank_avoid_index += 1;
                    } else {
                        self.stage = RouteJobStage::Assess;
                        continue;
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::BeginDiagnostics => {
                    // A concrete item shortfall is the most actionable cause.
                    // Look for it before mainland-wide policy checks.
                    if let Err(error) = self.schedule_carry_diagnostics() {
                        return StepOutcome::Failed(error);
                    }
                    continue;
                }
                RouteJobStage::Diagnostics => {
                    let Some(missing) = self.missing_requirements.as_ref() else {
                        self.stage = RouteJobStage::Assess;
                        continue;
                    };
                    match missing.requirement_at(self.missing_diag_index) {
                        Some(MissingReqView::Carry { id, count }) => {
                            if let Err(error) =
                                self.record_missing_carry(MissingCarry { id, count })
                            {
                                return StepOutcome::Failed(error);
                            }
                            self.missing_diag_index += 1;
                        }
                        // A worn alternative is not a carry row. The refusal
                        // text reads it from the requirement view, and the
                        // carry rows sorted after it still need recording.
                        Some(MissingReqView::WearAny { .. }) => self.missing_diag_index += 1,
                        None => {
                            self.stage = RouteJobStage::Assess;
                            continue;
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::Search => {
                    if self.search_cursor.is_none() {
                        if let Err(error) = self.start_search() {
                            return StepOutcome::Failed(error);
                        }
                        continue;
                    }
                    let step = self
                        .search_cursor
                        .as_mut()
                        .expect("search cursor is present")
                        .advance(ctx);
                    match step {
                        CursorStep::Yielded => {
                            if self.diagnostics_started
                                && self.diagnostic_settled.saturating_add(
                                    self.search_cursor
                                        .as_ref()
                                        .expect("search cursor is present")
                                        .forward_settled(),
                                ) >= self.diagnostic_budget()
                            {
                                self.finish_diagnostics_at_budget();
                                continue;
                            }
                            return StepOutcome::Yielded;
                        }
                        CursorStep::Cancelled(_) => return StepOutcome::Yielded,
                        CursorStep::Failed(_) => return StepOutcome::Failed(RouteJobError::Search),
                        CursorStep::Complete(completion) => {
                            if self.diagnostics_started {
                                self.diagnostic_settled = self
                                    .diagnostic_settled
                                    .saturating_add(completion.forward_settled());
                            }
                            self.search_cursor = None;
                            let settled = completion.forward_settled();
                            let (search, _state) = completion.into_parts();
                            if let Err(error) = self.handle_search(search, settled) {
                                return StepOutcome::Failed(error);
                            }
                            if self.diagnostics_started
                                && self.diagnostic_settled >= self.diagnostic_budget()
                                && self.stage != RouteJobStage::Diagnostics
                            {
                                self.finish_diagnostics_at_budget();
                            }
                            self.boundary_ready = true;
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::Assess => {
                    if self.assessment_future.is_none() {
                        if let Err(error) = self.start_assessment() {
                            return StepOutcome::Failed(error);
                        }
                    }
                    let Some(future) = self.assessment_future.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let mut poll_context = Context::from_waker(Waker::noop());
                    match future.as_mut().poll(&mut poll_context) {
                        Poll::Ready(Ok((outcome, assessment, permitted))) => {
                            self.assessment_future = None;
                            self.outcome = Some(if permitted {
                                outcome
                            } else {
                                RouteJobOutcome::NoPath
                            });
                            self.assessment = assessment;
                            if !permitted {
                                self.refusal = Some(
                                    if self
                                        .request
                                        .admission
                                        .escape
                                        .is_some_and(crate::admission::escape_live)
                                    {
                                        script::native::WalkRefusal::EscapeInProgress
                                    } else if let Some(assessment) = self.assessment.as_ref() {
                                        crate::admission::verdict_refusal(assessment.verdict)
                                    } else {
                                        script::native::WalkRefusal::NoRouteWithinBounds {
                                            tried: 0,
                                            last: None,
                                        }
                                    },
                                );
                            }
                            self.stage = RouteJobStage::Complete;
                        }
                        Poll::Ready(Err(error)) => return StepOutcome::Failed(error),
                        Poll::Pending => match ctx.consume_unit() {
                            Checkpoint::Continue => {}
                            Checkpoint::Yield | Checkpoint::Cancel(_) => {
                                return StepOutcome::Yielded;
                            }
                        },
                    }
                }
                RouteJobStage::Complete => match ctx.checkpoint() {
                    Checkpoint::Continue => {
                        return StepOutcome::Completed(self.finish());
                    }
                    Checkpoint::Yield | Checkpoint::Cancel(_) => {
                        return StepOutcome::Yielded;
                    }
                },
            }
        }
    }

    fn retained(&self) -> RetainedState {
        RetainedState::clean(
            self.submission
                .input_bytes
                .saturating_add(self.submission.scratch_bytes),
        )
    }
}

pub(crate) struct RouteJobOutput {
    candidate_goals: bool,
    kind: RouteDemandKind,
    completion: RouteCompletion,
    identity: WorkIdentity,
    revision: InputRevision,
    generation: u64,
    request_id: u64,
    lease: Option<NavLease>,
    basis_avoid: Arc<[AvoidRect]>,
    opts: FindOptions,
    compat_v1: bool,
    quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    prereq_content: Option<Arc<RoutePrereqContent>>,
    final_prereq_content: Option<Arc<RoutePrereqContent>>,
    outcome: RouteJobOutcome,
    search_result: Option<RouteSearchResultKind>,
    assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    food_route: Option<Arc<script::quester::FoodRoute>>,
    refusal: Option<script::native::WalkRefusal>,
    blocked: Box<[ZoneKey]>,
    native_failure: Option<script::native::WalkEnd>,
    detail: Option<String>,
    missing: Vec<MissingCarry>,
    bank_avoid_copy: Vec<AvoidRect>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "The bank outcome retains both charged routes without a separate result allocation."
)]
enum RouteJobOutcome {
    Route(CompactRoute),
    Bank {
        steps: VecDeque<BankStep>,
        route: Option<CompactRoute>,
        final_route: CompactRoute,
    },
    NoPath,
}

impl RouteJobOutcome {
    fn current_route(&self) -> Option<&CompactRoute> {
        match self {
            Self::Route(route) => Some(route),
            Self::Bank {
                route, final_route, ..
            } => Some(route.as_ref().unwrap_or(final_route)),
            Self::NoPath => None,
        }
    }
}
#[derive(Debug)]
struct RouteGateGroup {
    leg: u16,
    crossing: api::prereq_steps::CrossingId,
    gates: Arc<[api::prereq_steps::ActionableGate]>,
}

#[derive(Debug, PartialEq, Eq)]
struct RouteRefusalCandidate {
    leg: u16,
    gate: api::selected::QuestGate,
    row: u16,
    crossing_entry: u8,
    page_entry: u8,
    quest: api::selected::FactKey,
    signal: api::selected::FactKey,
    possible: api::selected::InclusiveRange,
    after: api::selected::InclusiveRange,
    refused: api::selected::InclusiveRange,
}

pub(crate) struct RoutePrereqContent {
    pub(crate) run: api::selected::RunKey,
    pub(crate) gates: Arc<[api::prereq_steps::ActionableGate]>,
    gate_groups: Arc<[RouteGateGroup]>,
    pub(crate) crossing_passes: Arc<[nav_executor::CrossingPass]>,
    pub(crate) refusal_texts: Arc<[(api::prereq_steps::CrossingId, Arc<str>)]>,
    refusal_candidates: Arc<[RouteRefusalCandidate]>,
}

impl RoutePrereqContent {
    pub(crate) fn refusal_observation(
        &self,
        leg: usize,
        crossing: api::prereq_steps::CrossingId,
        edge_gates: &[api::selected::QuestGate],
        matched: nav_executor::RefusalMatch,
    ) -> Option<Arc<api::prereq_knowledge::RefusalObservation>> {
        let leg = u16::try_from(leg).ok()?;
        let mut ordinal = 0usize;
        let candidate = self
            .refusal_candidates
            .iter()
            .zip(self.refusal_texts.iter())
            .find_map(|(candidate, (text_crossing, _))| {
                if *text_crossing != crossing {
                    return None;
                }
                let current = ordinal;
                ordinal += 1;
                (current == usize::from(matched.text)).then_some(candidate)
            })?;
        if candidate.leg != leg || !edge_gates.contains(&candidate.gate) {
            return None;
        }
        let group = self
            .gate_groups
            .iter()
            .find(|group| group.leg == leg && group.crossing == crossing)?;
        if !group
            .gates
            .iter()
            .all(|gate| edge_gates.contains(&gate.gate))
        {
            return None;
        }
        Some(Arc::new(api::prereq_knowledge::RefusalObservation {
            crossing,
            leg,
            gates: Arc::clone(&group.gates),
            matched: api::prereq_knowledge::CatalogRef {
                row: candidate.row,
                entry: candidate.crossing_entry,
            },
            fact: api::prereq_knowledge::Fact {
                quest: candidate.quest.clone(),
                signal: candidate.signal.clone(),
                possible: candidate.possible,
                after: candidate.after,
                refused: Some(candidate.refused),
                source: api::prereq_knowledge::FactSource::Refusal {
                    row: candidate.row,
                    entry: candidate.page_entry,
                },
                observed: EvidenceStamp {
                    run: self.run,
                    tick: matched.tick,
                    sequence: matched.sequence,
                },
            },
        }))
    }

    pub(crate) fn retained_bytes(&self) -> Option<usize> {
        let (content_layout, _) = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
            .extend(std::alloc::Layout::new::<Self>())
            .ok()?;
        let mut bytes = content_layout.pad_to_align().size();
        for allocation in [
            arc_slice_heap_bytes::<api::prereq_steps::ActionableGate>(self.gates.len())?,
            arc_slice_heap_bytes::<RouteGateGroup>(self.gate_groups.len())?,
            arc_slice_heap_bytes::<nav_executor::CrossingPass>(self.crossing_passes.len())?,
            arc_slice_heap_bytes::<(api::prereq_steps::CrossingId, Arc<str>)>(
                self.refusal_texts.len(),
            )?,
            arc_slice_heap_bytes::<RouteRefusalCandidate>(self.refusal_candidates.len())?,
        ] {
            bytes = bytes.checked_add(allocation)?;
        }
        for group in self.gate_groups.iter() {
            bytes = bytes.checked_add(
                arc_slice_heap_bytes::<api::prereq_steps::ActionableGate>(group.gates.len())?,
            )?;
        }
        Some(bytes)
    }
}

pub(crate) fn route_prereq_content(
    catalog: &api::prereq_steps::PrereqCatalog,
    run: api::selected::RunKey,
    gates: Arc<[api::prereq_steps::ActionableGate]>,
) -> Option<Arc<RoutePrereqContent>> {
    if gates.is_empty() {
        return None;
    }
    // Proved crossings need no repair row. They must not discard refusal
    // metadata for later registered crossings on the same accepted route.
    let mut registered: Option<Vec<api::prereq_steps::ActionableGate>> = None;
    for (index, gate) in gates.iter().enumerate() {
        if catalog.for_journal(&gate.gate).is_some()
            || catalog.for_gate(&gate.gate, &gate.crossing).is_some()
        {
            if let Some(registered) = registered.as_mut() {
                registered.push(gate.clone());
            }
        } else {
            if gate.truth != api::selected::Truth::True {
                return None;
            }
            if registered.is_none() {
                let mut retained = Vec::new();
                retained.try_reserve_exact(gates.len() - 1).ok()?;
                retained.extend_from_slice(&gates[..index]);
                registered = Some(retained);
            }
        }
    }
    let gates = registered.map_or(gates, Arc::from);
    if gates.is_empty() {
        return None;
    }

    let mut grouped = Vec::<(
        u16,
        api::prereq_steps::CrossingId,
        Vec<api::prereq_steps::ActionableGate>,
    )>::new();
    grouped.try_reserve_exact(gates.len()).ok()?;
    for gate in gates.iter() {
        if let Some((leg, crossing, group)) = grouped.last_mut() {
            if *leg == gate.leg && *crossing == gate.crossing {
                group.try_reserve(1).ok()?;
                group.push(gate.clone());
                continue;
            }
        }
        let mut group = Vec::new();
        group.try_reserve_exact(1).ok()?;
        group.push(gate.clone());
        grouped.push((gate.leg, gate.crossing, group));
    }
    let mut gate_groups = Vec::new();
    gate_groups.try_reserve_exact(grouped.len()).ok()?;
    for (leg, crossing, group) in grouped {
        gate_groups.push(RouteGateGroup {
            leg,
            crossing,
            gates: group.into(),
        });
    }

    let mut crossing_passes = Vec::<nav_executor::CrossingPass>::new();
    crossing_passes.try_reserve_exact(gates.len()).ok()?;
    let mut ambiguous_passes = Vec::<api::prereq_steps::CrossingId>::new();
    ambiguous_passes.try_reserve_exact(gates.len()).ok()?;
    let mut refusal_entries = Vec::<(
        api::prereq_steps::CrossingId,
        Arc<str>,
        RouteRefusalCandidate,
    )>::new();
    let mut refusal_conflicts = Vec::<api::prereq_steps::CrossingId>::new();
    refusal_conflicts.try_reserve_exact(gates.len()).ok()?;

    for group in &gate_groups {
        for gate in group.gates.iter() {
            // Journal evidence is acquired before route acceptance. It does
            // not invent a server crossing message or refusal classifier.
            if catalog.for_journal(&gate.gate).is_some() {
                continue;
            }
            let (row_index, row) = catalog.for_gate(&gate.gate, &gate.crossing)?;
            let (crossing_entry, entry) = row.crossing(&gate.crossing)?;
            let pass = nav_executor::CrossingPass {
                crossing: entry.crossing,
                message: Arc::clone(&entry.pass.message),
                landing: entry.pass.landing,
                delay_ticks: entry.delay.ticks,
            };
            if !ambiguous_passes.contains(&gate.crossing) {
                if let Some(existing) = crossing_passes
                    .iter()
                    .find(|existing| existing.crossing == gate.crossing)
                {
                    if existing != &pass {
                        ambiguous_passes.push(gate.crossing);
                    }
                } else {
                    crossing_passes.try_reserve(1).ok()?;
                    crossing_passes.push(pass);
                }
            }

            if refusal_conflicts.contains(&gate.crossing) {
                continue;
            }
            for (page_index, page) in row.probe.refuse.iter().enumerate() {
                let Some(page_entry) = u8::try_from(page_index).ok() else {
                    refusal_conflicts.push(gate.crossing);
                    break;
                };
                let Some(after) = row.after_for(page.proves) else {
                    continue;
                };
                let candidate = RouteRefusalCandidate {
                    leg: gate.leg,
                    gate: gate.gate.clone(),
                    row: row_index,
                    crossing_entry,
                    page_entry,
                    quest: row.establishes.quest.clone(),
                    signal: row.establishes.signal.clone(),
                    possible: page.proves,
                    after,
                    refused: row.establishes.values,
                };
                if let Some((_, _, existing)) =
                    refusal_entries.iter().find(|(crossing, text, _)| {
                        *crossing == gate.crossing && text.as_ref() == page.page.as_ref()
                    })
                {
                    if existing != &candidate {
                        refusal_conflicts.push(gate.crossing);
                        break;
                    }
                    continue;
                }
                let text_count = refusal_entries
                    .iter()
                    .filter(|(crossing, _, _)| *crossing == gate.crossing)
                    .count();
                if text_count > usize::from(u8::MAX) {
                    refusal_conflicts.push(gate.crossing);
                    break;
                }
                refusal_entries.try_reserve(1).ok()?;
                refusal_entries.push((gate.crossing, Arc::clone(&page.page), candidate));
            }
        }
    }

    crossing_passes.retain(|pass| !ambiguous_passes.contains(&pass.crossing));
    refusal_entries.retain(|(crossing, _, _)| !refusal_conflicts.contains(crossing));
    let mut refusal_texts = Vec::new();
    let mut refusal_candidates = Vec::new();
    refusal_texts
        .try_reserve_exact(refusal_entries.len())
        .ok()?;
    refusal_candidates
        .try_reserve_exact(refusal_entries.len())
        .ok()?;
    for (crossing, text, candidate) in refusal_entries {
        refusal_texts.push((crossing, text));
        refusal_candidates.push(candidate);
    }

    Some(Arc::new(RoutePrereqContent {
        run,
        gates,
        gate_groups: gate_groups.into(),
        crossing_passes: crossing_passes.into(),
        refusal_texts: refusal_texts.into(),
        refusal_candidates: refusal_candidates.into(),
    }))
}

fn route_assessment_future_layout_bytes(
    world: &Arc<NavWorld>,
    lease: &NavLease,
    admission: crate::admission::Admission,
) -> Option<usize> {
    let future = assess_route_outcome_cooperative(
        Arc::clone(world),
        lease.clone(),
        admission,
        RouteJobOutcome::NoPath,
    );
    Some(std::mem::size_of_val(&future))
}

async fn assess_route_outcome_cooperative(
    world: Arc<NavWorld>,
    lease: NavLease,
    admission: crate::admission::Admission,
    outcome: RouteJobOutcome,
) -> Result<
    (
        RouteJobOutcome,
        Option<Arc<script::combat::risk::RouteAssessment>>,
        bool,
    ),
    RouteJobError,
> {
    let Some(route) = outcome.current_route() else {
        return Ok((outcome, None, true));
    };
    if admission.escape.is_some_and(crate::admission::escape_live) {
        return Ok((RouteJobOutcome::NoPath, None, false));
    }
    let view = nav_planner::producer::compact_route_view(&lease, route)
        .map_err(|_| RouteJobError::ResultShape)?;
    let mut yield_unit = crate::admission::route_yield_unit;
    let assessment =
        crate::admission::assess_view_cooperative(view, &world, &admission, &mut yield_unit).await;
    let view = nav_planner::producer::compact_route_view(&lease, route)
        .map_err(|_| RouteJobError::ResultShape)?;
    let permitted = crate::admission::permits_view_cooperative(
        view,
        &world,
        &admission,
        &assessment,
        &mut yield_unit,
    )
    .await;
    Ok((outcome, Some(assessment), permitted))
}

enum RouteReservation {
    NotNeeded,
    Full,
    Failed(String),
    Refused(nav_planner::producer::OwnerResultRefusal),
    Reserved(Option<OwnerResultReservation>),
}

fn route_output_retained_bytes(
    output: &RouteJobOutput,
) -> Result<Option<usize>, nav_planner::producer::OwnerResultRefusal> {
    if !matches!(&output.kind, RouteDemandKind::Walk { .. }) {
        return Ok(None);
    }
    let custody_bytes = OwnerResultLedger::owner_result_bytes::<RoutePlanLease>(0)
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    let basis_bytes = arc_slice_heap_bytes::<AvoidRect>(output.basis_avoid.len())
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    let route_basis_layout = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(std::alloc::Layout::new::<crate::admission::RouteBasis>())
        .map_err(|_| nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
        .0
        .pad_to_align()
        .size();
    let sidecar_bytes = output
        .prereq_content
        .as_ref()
        .map_or(Some(0), |content| content.retained_bytes())
        .and_then(|current| {
            let final_bytes = match (
                output.prereq_content.as_ref(),
                output.final_prereq_content.as_ref(),
            ) {
                (Some(current), Some(final_content)) if Arc::ptr_eq(current, final_content) => 0,
                (_, Some(final_content)) => final_content.retained_bytes()?,
                (_, None) => 0,
            };
            current.checked_add(final_bytes)
        })
        .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    let retained = match &output.outcome {
        RouteJobOutcome::NoPath => return Ok(None),
        RouteJobOutcome::Route(route) => nav_planner::producer::compact_route_storage_bytes(route)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
            .checked_add(std::mem::size_of::<RoutePath>())
            .and_then(|bytes| bytes.checked_add(custody_bytes))
            .and_then(|bytes| bytes.checked_add(basis_bytes))
            .and_then(|bytes| bytes.checked_add(route_basis_layout))
            .and_then(|bytes| bytes.checked_add(sidecar_bytes))
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?,
        RouteJobOutcome::Bank {
            steps,
            route,
            final_route,
        } => {
            let current = match route {
                Some(route) => nav_planner::producer::compact_route_storage_bytes(route)
                    .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?,
                None => 0,
            };
            let final_route = nav_planner::producer::compact_route_storage_bytes(final_route)
                .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
            let shared_custody = if route.is_some() {
                custody_bytes
                    .checked_mul(2)
                    .and_then(|bytes| bytes.checked_sub(OwnerResultReservation::storage_bytes()))
                    .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
            } else {
                custody_bytes
            };
            let step_bytes = steps
                .capacity()
                .checked_mul(std::mem::size_of::<BankStep>())
                .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
            let avoid_bytes = output
                .bank_avoid_copy
                .capacity()
                .checked_mul(std::mem::size_of::<AvoidRect>())
                .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
            current
                .checked_add(final_route)
                .and_then(|bytes| bytes.checked_add(std::mem::size_of::<RoutePath>()))
                .and_then(|bytes| bytes.checked_add(std::mem::size_of::<PendingBankFetch>()))
                .and_then(|bytes| bytes.checked_add(step_bytes))
                .and_then(|bytes| bytes.checked_add(avoid_bytes))
                .and_then(|bytes| bytes.checked_add(shared_custody))
                .and_then(|bytes| bytes.checked_add(basis_bytes))
                .and_then(|bytes| bytes.checked_add(route_basis_layout))
                .and_then(|bytes| bytes.checked_add(sidecar_bytes))
                .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?
        }
    };
    Ok(Some(retained))
}

fn route_ticket_is_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    identity: WorkIdentity,
    revision: InputRevision,
) -> bool {
    let all = navs.lock().expect("navigation state mutex is not poisoned");
    all.get(name).is_some_and(|bot| {
        bot.route_ticket
            .as_ref()
            .is_some_and(|owner| owner.identity == identity && owner.revision == revision)
    })
}

fn take_route_demand(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    capacity: Option<PublishSequence>,
) -> Option<(RouteDemand, Option<Scope>)> {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let bot = all.get_mut(name)?;
    if bot.route_ticket.is_some() {
        return None;
    }
    let pending = bot.pending_route.as_deref()?;
    if matches!(pending, RouteDemand::Preparing { .. })
        || matches!(pending, RouteDemand::Prepared(job) if capacity.is_some() && job.admission_capacity == capacity)
    {
        return None;
    }
    let scope = match pending {
        RouteDemand::Pending { kind, .. } => bot.route_work_scope(kind),
        RouteDemand::Prepared(job) => job
            .kind
            .as_ref()
            .and_then(|kind| bot.route_work_scope(kind)),
        RouteDemand::Preparing { .. } => None,
    };
    let placeholder = RouteDemand::Preparing {
        generation: pending.generation(),
        request_id: pending.request_id(),
        kind: pending
            .kind()
            .expect("queued route work retains its demand kind"),
    };
    let demand = std::mem::replace(bot.pending_route.as_deref_mut()?, placeholder);
    Some((demand, scope))
}

fn route_demand_placeholder_is_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
) -> bool {
    let all = navs.lock().expect("navigation state mutex is not poisoned");
    all.get(name).is_some_and(|bot| {
        bot.route_ticket.is_none()
            && bot
                .pending_route
                .as_ref()
                .is_some_and(|demand| demand.matches(generation, request_id))
    })
}

fn restore_prepared_route_demand(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    job: Box<RouteJob>,
) -> bool {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return false;
    };
    if bot.route_ticket.is_some()
        || !bot
            .pending_route
            .as_ref()
            .is_some_and(|demand| demand.matches(generation, request_id))
    {
        return false;
    }
    **bot
        .pending_route
        .as_mut()
        .expect("current demand retains its box") = RouteDemand::Prepared(job);
    true
}

fn publish_unsubmitted_route_failure(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    detail: &str,
) {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    if !bot
        .pending_route
        .as_ref()
        .is_some_and(|demand| demand.matches(generation, request_id))
        || bot.route_ticket.is_some()
    {
        return;
    }
    bot.pending_route = None;
    match kind {
        RouteDemandKind::Advisory {
            authority,
            evidence,
        } => {
            if bot.advisory_request_id == request_id && authority.live() {
                bot.assess_result = Some(Box::new((
                    authority.clone(),
                    advisory_refusal(&authority, evidence, detail),
                )));
            }
        }
        RouteDemandKind::Walk { authority } => {
            if bot.route_generation != generation
                || bot.walk_request_id != request_id
                || authority.as_ref().is_some_and(|owner| !owner.live())
            {
                return;
            }
            if let Some((to, radius, allow_teleports, ..)) = bot.requested_route {
                if bot.armed_outcome_may_publish(request_id) {
                    bot.note_failure(generation, request_id, to, radius, allow_teleports);
                }
            }
            if authority.is_some() {
                bot.native_walk_failure = Some((request_id, script::native::WalkEnd::Refused));
                if bot.walk_outcome_generation == generation
                    && bot.walk_outcome_request_id == request_id
                {
                    bot.walk_outcome_detail = Some(Arc::from(detail));
                }
            }
            bot.requested_route = None;
        }
    }
}

fn compact_route_ticks(lease: &NavLease, route: &CompactRoute) -> u32 {
    nav_planner::producer::compact_route_view(lease, route)
        .ok()
        .and_then(|view| script::combat::risk::RoutePath::new(view).ok())
        .and_then(|path| u32::try_from(path.ticks()).ok())
        .unwrap_or(0)
}

pub(crate) fn pump_route_work(navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>, name: &str) {
    let shared = match WorkService::shared() {
        Ok(shared) => shared,
        Err(error) => {
            if let Some((demand, _)) = take_route_demand(navs, name, None) {
                let generation = demand.generation();
                let request_id = demand.request_id();
                if let Some(kind) = demand.kind() {
                    publish_unsubmitted_route_failure(
                        navs,
                        name,
                        generation,
                        request_id,
                        kind,
                        &error.to_string(),
                    );
                }
                demand.signal_completion();
            }
            return;
        }
    };

    pump_route_work_on_service(&shared, navs, name, OwnerResultLedger::shared());
}

fn pump_route_work_on_service(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    ledger: &OwnerResultLedger,
) {
    // A completed search can submit its continuation in this same frame.
    // Do not loop: each pass harvests at most one admitted route job.
    harvest_route_terminal(shared, navs, name, ledger);
    let capacity = {
        let service = shared.lock();
        service
            .worker_available()
            .then(|| service.publications().capacity().sequence())
    };
    if let Some((demand, scope)) = take_route_demand(navs, name, capacity) {
        let generation = demand.generation();
        let request_id = demand.request_id();
        let Some(scope) = scope else {
            if let Some(kind) = demand.kind() {
                publish_unsubmitted_route_failure(
                    navs,
                    name,
                    generation,
                    request_id,
                    kind,
                    "compiled slot scope is unavailable",
                );
            }
            demand.signal_completion();
            return;
        };
        let (mut job, kind) = match demand {
            RouteDemand::Pending { request, kind } => {
                let failure_kind = kind.clone();
                match RouteJob::prepare(name, request, kind) {
                    Ok(job) => {
                        let kind = job
                            .kind
                            .as_ref()
                            .expect("prepared route has a demand kind")
                            .clone();
                        (Box::new(job), kind)
                    }
                    Err(error) => {
                        publish_unsubmitted_route_failure(
                            navs,
                            name,
                            generation,
                            request_id,
                            failure_kind,
                            &error.to_string(),
                        );
                        return;
                    }
                }
            }
            RouteDemand::Prepared(job) => {
                let kind = job
                    .kind
                    .as_ref()
                    .expect("prepared route has a demand kind")
                    .clone();
                (job, kind)
            }
            RouteDemand::Preparing { .. } => return,
        };

        if !route_demand_placeholder_is_current(navs, name, generation, request_id) {
            drop(job);
            return;
        }
        let revision = job.revision;
        let input = *job.submission();
        enum Submission {
            Accepted(WorkTicket<RouteWorkSpec>, WorkCancellation<RouteWorkSpec>),
            Full(Box<RouteJob>),
            Refused(String),
        }
        let submission = {
            let mut service = shared.lock();
            let before = service.publications().capacity().sequence();
            let conditions = ProcessConditions::new(service.incarnation());
            match service.mint_identity(scope, kind.origin()) {
                Err(error) => Submission::Refused(error.to_string()),
                Ok(identity) => {
                    job.identity = Some(identity);
                    let job = RouteWorkJob::new(job);
                    match service.try_submit::<RouteWorkSpec, _>(identity, &input, job, &conditions)
                    {
                        Ok(ticket) => match service.cancellation_handle(ticket) {
                            Ok(cancellation) => Submission::Accepted(ticket, cancellation),
                            Err(error) => {
                                let _ = service.abandon(ticket, Cancellation::ScopeInvalidated);
                                Submission::Refused(error.to_string())
                            }
                        },
                        Err(refused) => {
                            let (reason, job) = refused.into_parts();
                            if reason == SubmissionRefusal::Full {
                                let mut job = job.into_job();
                                // A release racing admission must permit another attempt.
                                job.admission_capacity = Some(before);
                                Submission::Full(job)
                            } else {
                                Submission::Refused(reason.to_string())
                            }
                        }
                    }
                }
            }
        };
        match submission {
            Submission::Accepted(ticket, cancellation) => {
                let identity = ticket.identity();
                let mut owner = Some(Box::new(RouteTicketOwner {
                    identity,
                    revision,
                    generation,
                    request_id,
                    kind: kind.clone(),
                    cancellation,
                    active: true,
                }));
                let installed = {
                    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
                    all.get_mut(name).is_some_and(|bot| {
                        if bot.route_ticket.is_some()
                            || !bot
                                .pending_route
                                .as_ref()
                                .is_some_and(|demand| demand.matches(generation, request_id))
                        {
                            return false;
                        }
                        bot.pending_route = None;
                        bot.route_ticket = owner.take();
                        true
                    })
                };
                if !installed {
                    if let Some(mut owner) = owner {
                        owner.abandon(Cancellation::Superseded);
                    }
                }
            }
            Submission::Full(job) => {
                restore_prepared_route_demand(navs, name, generation, request_id, job);
            }
            Submission::Refused(detail) => {
                publish_unsubmitted_route_failure(
                    navs, name, generation, request_id, kind, &detail,
                );
            }
        }
    }
}

fn take_route_ticket_owner(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    identity: WorkIdentity,
    revision: InputRevision,
) -> Option<Box<RouteTicketOwner>> {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let bot = all.get_mut(name)?;
    if !bot
        .route_ticket
        .as_ref()
        .is_some_and(|owner| owner.identity == identity && owner.revision == revision)
    {
        return None;
    }
    bot.route_ticket.take()
}

fn publish_accepted_route_failure(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    detail: &str,
) {
    publish_accepted_route_refusal(navs, name, generation, request_id, kind, detail, None);
}

fn publish_accepted_route_refusal(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    detail: &str,
    refusal: Option<script::native::WalkRefusal>,
) {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    match kind {
        RouteDemandKind::Advisory {
            authority,
            evidence,
        } => {
            if bot.advisory_request_id == request_id && authority.live() {
                let mut receipt = advisory_refusal(&authority, evidence, detail);
                if let Some(refusal) = refusal {
                    receipt.refusal = Some(refusal);
                }
                bot.assess_result = Some(Box::new((authority.clone(), receipt)));
            }
        }
        RouteDemandKind::Walk { authority } => {
            if bot.route_generation != generation
                || bot.walk_request_id != request_id
                || authority.as_ref().is_some_and(|owner| !owner.live())
            {
                return;
            }
            if let Some((to, radius, allow_teleports, ..)) = bot.requested_route {
                if bot.armed_outcome_may_publish(request_id) {
                    bot.note_failure(generation, request_id, to, radius, allow_teleports);
                }
            }
            if let Some(refusal) = refusal {
                bot.risk_refusal = Some(Box::new((request_id, refusal)));
            }
            if authority.is_some() {
                bot.native_walk_failure = Some((request_id, script::native::WalkEnd::Refused));
            }
            if bot.walk_outcome_generation == generation
                && bot.walk_outcome_request_id == request_id
            {
                bot.walk_outcome_detail = Some(Arc::from(detail));
            }
            bot.requested_route = None;
        }
    }
}

pub(crate) fn publish_route_owner_refusal(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    generation: u64,
    request_id: u64,
    kind: RouteDemandKind,
    error: nav_planner::producer::OwnerResultRefusal,
) {
    let refusal = match &error {
        nav_planner::producer::OwnerResultRefusal::TooLarge { requested, maximum } => {
            Some(script::native::WalkRefusal::RouteTooLarge {
                required_bytes: *requested,
                maximum_bytes: *maximum,
            })
        }
        nav_planner::producer::OwnerResultRefusal::Full { .. }
        | nav_planner::producer::OwnerResultRefusal::SizeOverflow => None,
    };
    let detail = refusal
        .as_ref()
        .map_or_else(|| error.to_string(), |refusal| refusal.to_string());
    publish_accepted_route_refusal(navs, name, generation, request_id, kind, &detail, refusal);
}

fn make_compact_route_path(
    route: CompactRoute,
    lease: &NavLease,
    identity: WorkIdentity,
    revision: InputRevision,
    reservation: &OwnerResultReservation,
    prereq_content: Option<Arc<RoutePrereqContent>>,
) -> (RoutePath, Arc<dyn std::any::Any + Send + Sync>) {
    let plan = nav_planner::producer::publish_compact_route(
        lease,
        identity,
        revision,
        route,
        reservation.clone(),
    );
    let custody = Arc::new(reservation.clone().hold(plan.clone()));
    let custody_any: Arc<dyn std::any::Any + Send + Sync> = custody;
    (
        RoutePath::compact(
            plan,
            lease.clone(),
            Arc::clone(&custody_any),
            prereq_content,
        ),
        custody_any,
    )
}

fn apply_route_output(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    mut output: RouteJobOutput,
    reservation: Option<OwnerResultReservation>,
) {
    let _completion = output.completion;
    if let Some(search_result) = output.search_result {
        log_walk_arm_bot(|| {
            format!(
                "route_search search_result={search_result} generation={} request_id={}",
                output.generation, output.request_id
            )
        });
    }
    match output.kind {
        RouteDemandKind::Advisory {
            authority,
            evidence,
        } => {
            if !authority.live() {
                return;
            }
            let lease = output.lease.as_ref();
            let route_ticks = lease
                .zip(output.outcome.current_route())
                .map_or(0, |(lease, route)| compact_route_ticks(lease, route));
            let food_route = output.food_route.take();
            let no_path = matches!(output.outcome, RouteJobOutcome::NoPath);
            let detail = output
                .assessment
                .as_ref()
                .map(|assessment| Arc::clone(&assessment.reason))
                .or_else(|| {
                    no_path.then(|| Arc::from("No route within the request's hard constraints"))
                });
            let detail = match (output.search_result, detail) {
                (Some(search_result), Some(detail)) => Some(Arc::from(format!(
                    "search_result={search_result}; {detail}"
                ))),
                (Some(search_result), None) => {
                    Some(Arc::from(format!("search_result={search_result}")))
                }
                (None, detail) => detail,
            };
            let detail = Some(Arc::from(format!(
                "{}; food exposure: {}",
                detail.as_deref().unwrap_or("route assessment"),
                if food_route.is_some() {
                    "planned route"
                } else {
                    "walking hunt-range fallback (no assessed route)"
                },
            )));
            let refusal = output.refusal.take().or_else(|| {
                no_path.then_some(script::native::WalkRefusal::NoRouteWithinBounds {
                    tried: 0,
                    last: None,
                })
            });
            let receipt = script::native::AssessReceipt {
                request_id: authority.request_id().get(),
                evidence,
                assessment: output.assessment.take(),
                refusal,
                detail,
                route_ticks,
                food_route,
            };
            let mut all = navs.lock().expect("navigation state mutex is not poisoned");
            if let Some(bot) = all.get_mut(name) {
                let stored =
                    bot.advisory_request_id == authority.request_id().get() && authority.live();
                log_walk_arm(name, || {
                    format!(
                        "assess-result request_id={} stored={stored} route_ticks={} refusal={:?}",
                        receipt.request_id, receipt.route_ticks, receipt.refusal
                    )
                });
                if stored {
                    bot.assess_result = Some(Box::new((authority, receipt)));
                }
            }
        }
        RouteDemandKind::Walk { authority } => {
            if authority.as_ref().is_some_and(|owner| !owner.live()) {
                return;
            }
            let Some(lease) = output.lease.take() else {
                publish_accepted_route_failure(
                    navs,
                    name,
                    output.generation,
                    output.request_id,
                    RouteDemandKind::Walk { authority },
                    "route job omitted its navigation lease",
                );
                return;
            };
            let mut reservation = reservation;
            let no_path = matches!(&output.outcome, RouteJobOutcome::NoPath);
            let (route_path, pending, custody) = match output.outcome {
                RouteJobOutcome::NoPath => (None, None, None),
                RouteJobOutcome::Route(route) => {
                    let Some(reservation) = reservation.as_ref() else {
                        publish_accepted_route_failure(
                            navs,
                            name,
                            output.generation,
                            output.request_id,
                            RouteDemandKind::Walk { authority },
                            "route result could not obtain owner custody",
                        );
                        return;
                    };
                    let (path, custody) = make_compact_route_path(
                        route,
                        &lease,
                        output.identity,
                        output.revision,
                        reservation,
                        output.prereq_content.take(),
                    );
                    (Some(path), None, Some(custody))
                }
                RouteJobOutcome::Bank {
                    steps,
                    route,
                    final_route,
                } => {
                    let Some(reservation) = reservation.as_ref() else {
                        publish_accepted_route_failure(
                            navs,
                            name,
                            output.generation,
                            output.request_id,
                            RouteDemandKind::Walk { authority },
                            "bank route result could not obtain owner custody",
                        );
                        return;
                    };
                    let (final_path, final_custody) = make_compact_route_path(
                        final_route,
                        &lease,
                        output.identity,
                        output.revision,
                        reservation,
                        output.final_prereq_content.take(),
                    );
                    let (path, custody) = match route {
                        Some(route) => make_compact_route_path(
                            route,
                            &lease,
                            output.identity,
                            output.revision,
                            reservation,
                            output.prereq_content.take(),
                        ),
                        None => (final_path.clone(), final_custody),
                    };
                    let pending = PendingBankFetch {
                        steps,
                        dest: final_path.destination(),
                        opts: output.opts,
                        final_route: final_path,
                        avoid: std::mem::take(&mut output.bank_avoid_copy),
                        progress: Default::default(),
                    };
                    (Some(path), Some(pending), Some(custody))
                }
            };

            let mut all = navs.lock().expect("navigation state mutex is not poisoned");
            let Some(bot) = all.get_mut(name) else {
                return;
            };
            if bot.route_generation != output.generation || bot.walk_request_id != output.request_id
            {
                return;
            }
            let chosen_goal = if output.candidate_goals {
                pending.as_ref().map_or_else(
                    || route_path.as_ref().map(RoutePath::destination),
                    |pending| Some(pending.dest),
                )
            } else {
                None
            };
            if let Some(assessment) = output.assessment.as_ref() {
                crate::admission::log(Some(name), assessment, output.compat_v1);
            }
            bot.risk_refusal = output
                .refusal
                .take()
                .map(|refusal| Box::new((output.request_id, refusal)));
            bot.assessment = output.assessment.take();
            if bot.risk_refusal.is_some() {
                if let Some(assessment) = bot.assessment.as_ref() {
                    bot.last_assessment = Some(Arc::clone(assessment));
                }
            }
            let native_failure = output.native_failure.take().or_else(|| {
                bot.risk_refusal
                    .as_ref()
                    .map(|_| script::native::WalkEnd::Refused)
            });
            let native_failure = if no_path
                && native_failure
                    .as_ref()
                    .is_none_or(|failure| *failure == script::native::WalkEnd::Failed)
            {
                Some(script::native::WalkEnd::NoPath)
            } else {
                native_failure
            };
            let native_refused = native_failure == Some(script::native::WalkEnd::Refused);
            let detail = output.detail.take().map(Arc::from);
            let blocked = std::mem::take(&mut output.blocked);
            if let Some(path) = route_path {
                let Some(custody) = custody else {
                    return;
                };
                if !bot.publish_compact_route(
                    output.generation,
                    output.request_id,
                    output.identity,
                    output.revision,
                    output.opts.allow_teleports,
                    CompactRouteHandover {
                        route: path,
                        pending,
                        custody,
                        quest_evidence: output.quest_evidence.clone(),
                    },
                ) {
                    return;
                }
                if let Some(goal) = chosen_goal {
                    // Recovery follows the chosen exact goal, not the caller's
                    // ranking tile that may be in another component.
                    if let Some(key) = bot.requested_route.as_mut() {
                        key.0 = goal;
                    }
                }
                if bot.route_basis.is_none() {
                    if let Some(route) = bot.route_path_for_follow() {
                        bot.route_basis = Some(Arc::new(crate::admission::RouteBasis {
                            _route: route,
                            options: output.opts,
                            avoid: Arc::clone(&output.basis_avoid),
                            quest_evidence: output.quest_evidence.clone(),
                        }));
                    }
                }
                bot.admission_pending = true;
                bot.walk_outcome_detail = detail;
                if bot.walk_outcome_generation == output.generation
                    && bot.walk_outcome_request_id == output.request_id
                {
                    bot.native_walk_failure = native_failure.map(|end| (output.request_id, end));
                    bot.native_walk_blocked = if native_refused {
                        (!blocked.is_empty())
                            .then(|| (output.request_id, Arc::<[ZoneKey]>::from(blocked)))
                    } else {
                        None
                    };
                }
            } else {
                bot.publish_compact_route_failure(
                    output.generation,
                    output.request_id,
                    detail,
                    std::mem::take(&mut output.missing),
                    native_failure,
                    blocked,
                );
            }
            drop(reservation.take());
        }
    }
}

fn route_stage_retained_bytes(
    result: &RouteStageResult,
) -> Result<Option<usize>, nav_planner::producer::OwnerResultRefusal> {
    match result {
        RouteStageResult::Complete(output) => route_output_retained_bytes(output),
        RouteStageResult::Continue(job) => job
            .owned_retained_bytes()
            .and_then(|bytes| bytes.checked_add(std::mem::size_of::<RouteDemand>()))
            .and_then(|bytes| bytes.checked_add(OwnerResultReservation::storage_bytes()))
            .map(Some)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow),
    }
}

fn retain_route_continuation(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    mut job: Box<RouteJob>,
    previous_identity: WorkIdentity,
    previous_revision: InputRevision,
    reservation: OwnerResultReservation,
) {
    let generation = job.generation();
    let request_id = job.request_id();
    let kind = job
        .kind
        .as_ref()
        .expect("continuation retains its demand kind")
        .clone();
    if job.identity != Some(previous_identity) || job.revision != previous_revision {
        return;
    }
    let preparation = job.prepare_continuation();
    if let Err(error) = preparation {
        drop(job);
        publish_accepted_route_failure(
            navs,
            name,
            generation,
            request_id,
            kind,
            &error.to_string(),
        );
        return;
    }
    job.gap_custody = Some(reservation);
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    if bot.route_ticket.is_some() || bot.pending_route.is_some() {
        return;
    }
    let current = match &kind {
        RouteDemandKind::Walk { authority } => {
            bot.route_generation == generation
                && bot.walk_request_id == request_id
                && authority.as_ref().is_none_or(|authority| authority.live())
        }
        RouteDemandKind::Advisory { authority, .. } => {
            bot.advisory_request_id == request_id && authority.live()
        }
    };
    if current {
        bot.pending_route = Some(Box::new(RouteDemand::Prepared(job)));
    }
}

fn harvest_route_terminal(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    ledger: &OwnerResultLedger,
) {
    let (ticket, identity, revision, generation, request_id, kind) = {
        let all = navs.lock().expect("navigation state mutex is not poisoned");
        let Some(owner) = all.get(name).and_then(|bot| bot.route_ticket.as_ref()) else {
            return;
        };
        (
            owner.ticket(),
            owner.identity,
            owner.revision,
            owner.generation,
            owner.request_id,
            owner.kind.clone(),
        )
    };
    let reservation = {
        let service = shared.lock();
        match service.borrow_terminal(&ticket) {
            Ok(None) => return,
            Err(error) => RouteReservation::Failed(error.to_string()),
            Ok(Some(Settlement::Completed(output))) => match route_stage_retained_bytes(output) {
                Err(error) => RouteReservation::Refused(error),
                Ok(None) => RouteReservation::NotNeeded,
                Ok(Some(bytes)) => match ledger.try_reserve_bytes(bytes) {
                    Ok(reservation) => RouteReservation::Reserved(Some(reservation)),
                    Err(nav_planner::producer::OwnerResultRefusal::Full { .. }) => {
                        RouteReservation::Full
                    }
                    Err(error) => RouteReservation::Refused(error),
                },
            },
            Ok(Some(Settlement::Failed(_))) | Ok(Some(Settlement::Cancelled(_))) => {
                RouteReservation::NotNeeded
            }
        }
    };
    if matches!(&reservation, RouteReservation::Full) {
        return;
    }
    if !route_ticket_is_current(navs, name, identity, revision) {
        return;
    }
    let settlement = match shared.lock().consume(&ticket) {
        Ok(settlement) => settlement,
        Err(error) => {
            let owner = take_route_ticket_owner(navs, name, identity, revision);
            drop(owner);
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &error.to_string(),
            );
            return;
        }
    };
    let Some(mut owner) = take_route_ticket_owner(navs, name, identity, revision) else {
        return;
    };
    owner.settled();
    drop(owner);
    match (settlement, reservation) {
        (
            Settlement::Completed(RouteStageResult::Complete(output)),
            RouteReservation::Reserved(reservation),
        ) => apply_route_output(navs, name, output, reservation),
        (
            Settlement::Completed(RouteStageResult::Complete(output)),
            RouteReservation::NotNeeded,
        ) => apply_route_output(navs, name, output, None),
        (
            Settlement::Completed(RouteStageResult::Continue(job)),
            RouteReservation::Reserved(Some(reservation)),
        ) => {
            retain_route_continuation(navs, name, job, identity, revision, reservation);
        }
        (Settlement::Completed(output), RouteReservation::Failed(detail)) => {
            drop(output);
            publish_accepted_route_failure(navs, name, generation, request_id, kind, &detail);
        }
        (settlement, RouteReservation::Refused(error)) => {
            drop(settlement);
            publish_route_owner_refusal(navs, name, generation, request_id, kind, error);
        }
        (
            Settlement::Completed(RouteStageResult::Continue(_)),
            RouteReservation::NotNeeded | RouteReservation::Reserved(None),
        ) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                "route continuation has no retained-input custody",
            );
        }
        (Settlement::Failed(error), RouteReservation::NotNeeded) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &error.to_string(),
            );
        }
        (Settlement::Failed(error), RouteReservation::Failed(detail)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &format!("{error}; {detail}"),
            );
        }
        (Settlement::Cancelled(_), RouteReservation::NotNeeded) => {}
        (Settlement::Cancelled(_), RouteReservation::Failed(detail)) => {
            publish_accepted_route_failure(navs, name, generation, request_id, kind, &detail);
        }
        (Settlement::Failed(error), RouteReservation::Reserved(_)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                &error.to_string(),
            );
        }
        (Settlement::Cancelled(_), RouteReservation::Reserved(_)) => {
            publish_accepted_route_failure(
                navs,
                name,
                generation,
                request_id,
                kind,
                "route work was cancelled",
            );
        }
        (_, RouteReservation::Full) => unreachable!("full owner results keep the terminal"),
    }
}
#[cfg(any(feature = "js", feature = "luau"))]
/// Host-published walk outcome copied onto the isolate snapshot.
#[derive(Clone, Copy, Default)]
pub(crate) struct PostedWalkOutcome {
    pub(crate) seq: u64,
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) failed: bool,
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) level: i32,
    pub(crate) radius: i32,
    pub(crate) allow_teleports: bool,
    /// The settled route end is frozen `'blocked'`.
    pub(crate) blocked: bool,
    /// The host proved no route for this outcome.
    pub(crate) no_path: bool,
    /// Current Traveller request id and remaining walk-hop tiles.
    pub(crate) remaining_request_id: u64,
    pub(crate) remaining: u64,
    pub(crate) cancel_reason: script::native::WalkCancelReason,
    pub(crate) user_move_intent_seq: u64,
}

/// One navigator-named gate short of a failed walk: the `MissingReq::Carry`
/// row [`find_missing_item_reqs`] reported for that `NoPath`. It carries only
/// what the diagnosis itself named — the display name is resolved at pack time
/// from the host obj table, and a missing one never drops the row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct MissingCarry {
    pub(crate) id: i32,
    pub(crate) count: i32,
}

/// Exclusions retained with a request so reconnects re-resolve the original
/// symbolic catalog entries at their new arm-time endpoints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScriptRouteExclusions {
    pub(crate) avoid: Vec<AvoidRect>,
    pub(crate) avoid_wire: Vec<script::interact::InspectAvoidWire>,
    pub(crate) cross: Vec<Arc<str>>,
}
impl ScriptRouteExclusions {
    fn is_empty(&self) -> bool {
        self.avoid.is_empty() && self.avoid_wire.is_empty() && self.cross.is_empty()
    }
}

fn native_route_exclusions(
    avoid: &[Arc<str>],
    cross: &[Arc<str>],
    compat: Option<&ScriptRouteExclusions>,
) -> ScriptRouteExclusions {
    // Compatibility requests keep their complete original wire entries.
    // Re-resolve them at the new endpoints, not the rectangles derived by
    // the previous find, which would otherwise accumulate on every reissue.
    let mut exclusions = compat.map_or_else(ScriptRouteExclusions::default, |original| {
        ScriptRouteExclusions {
            avoid_wire: original.avoid_wire.clone(),
            cross: original.cross.clone(),
            ..Default::default()
        }
    });
    for name in avoid {
        if !exclusions.avoid_wire.iter().any(|entry| {
            matches!(entry, script::interact::InspectAvoidWire::Catalog(existing) if existing == name.as_ref())
        }) {
            exclusions
                .avoid_wire
                .push(script::interact::InspectAvoidWire::Catalog(name.to_string()));
        }
    }
    for name in cross {
        if !exclusions.cross.contains(name) {
            exclusions.cross.push(Arc::clone(name));
        }
    }
    exclusions
}

/// A native walk's exclusions and its one danger decision. A compat walk in
/// flight (`compat`) keeps its original wire entries, and its own `crossZones`
/// counts as the walk's crossing request.
fn native_walk_danger(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    request: (&[Arc<str>], &[Arc<str>], script::native::WalkOptions),
    session_permissions: Option<script::native::WalkPermissions>,
    compat: Option<&ScriptRouteExclusions>,
) -> (ScriptRouteExclusions, FindOptions, DangerDecision) {
    let (avoid, cross, walk) = request;
    let exclusions = native_route_exclusions(avoid, cross, compat);
    let (options, decision) = super::walk_permissions::native_admission(
        navs,
        name,
        walk,
        session_permissions,
        !exclusions.cross.is_empty(),
    );
    (exclusions, options, decision)
}

#[derive(Clone)]
pub(crate) struct RouteQuestContext {
    selected: Arc<api::game_data::SelectedGameData>,
    prereq_catalog: Option<Arc<api::prereq_steps::PrereqCatalog>>,
    stamp: EvidenceStamp,
    local_state: Option<Arc<script::local_state::SlotState>>,
}
/// Retain only immutable catalog ownership and the observation's actual
/// causal stamp. Status rows are copied only when a route is requested.
pub(crate) fn route_quest_context(
    slot: &script::SlotScript,
    tick: u64,
) -> Option<RouteQuestContext> {
    route_quest_context_with_data(slot, tick, slot.compiled_game_data()?)
}

fn route_quest_context_with_data(
    slot: &script::SlotScript,
    tick: u64,
    selected: Arc<api::game_data::SelectedGameData>,
) -> Option<RouteQuestContext> {
    let api::identity::Scope::Slot(key) = slot.work_scope()? else {
        return None;
    };
    let run = slot
        .native_run()
        .or_else(|| slot.seat_run())
        .unwrap_or(api::selected::RunKey {
            slot: key.incarnation().get(),
            run: slot.runtime_generation(),
            session: slot.work_epoch(),
        });
    Some(RouteQuestContext {
        prereq_catalog: selected.try_prereq_steps(),
        selected,
        stamp: EvidenceStamp {
            run,
            tick,
            sequence: tick,
        },
        local_state: slot.local_state().cloned(),
    })
}

pub(crate) fn manual_route_state(
    slot: &mut script::SlotScript,
    snapshot: &GameSnapshot,
    base: &WorldState,
    profile_data: Option<&Arc<api::game_data::SelectedGameData>>,
) -> Option<(
    api::selected::RunKey,
    Option<Arc<api::prereq_steps::PrereqCatalog>>,
    WorldState,
)> {
    let selected = slot
        .compiled_game_data()
        .or_else(|| profile_data.cloned())?;
    let mut context = route_quest_context_with_data(slot, u64::from(snapshot.tick()), selected)?;
    context.stamp.run = slot.capture_manual_route_run();
    let mut state = base.clone();
    state.establishable = context
        .prereq_catalog
        .as_ref()
        .map(|catalog| catalog.establishable_windows());
    state.quest_evidence = captured_route_quests(Some(&context), snapshot, None, context.stamp);
    Some((context.stamp.run, context.prereq_catalog, state))
}

struct RouteQuestProvider {
    memory: api::prereq_knowledge::SessionMemory,
    explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    ordinary: api::quest_progress::QuestListEvidenceProvider,
}

impl api::quest_progress::EvidenceProvider for RouteQuestProvider {
    fn observe_gate(
        &self,
        gate: &api::selected::QuestGate,
        required_after: EvidenceStamp,
    ) -> Option<api::prereq_knowledge::Observation> {
        Some(api::prereq_knowledge::compose(
            gate,
            required_after,
            &self.memory,
            self.explicit.as_deref(),
            &self.ordinary,
        ))
    }
}

fn captured_route_quests(
    context: Option<&RouteQuestContext>,
    snapshot: &GameSnapshot,
    explicit: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    required_after: EvidenceStamp,
) -> Option<nav_planner::quest_gates::QuestEvidence> {
    let prepared = context.and_then(|context| {
        let quests = context.selected.try_quests()?;
        Some(
            api::quest_progress::QuestListEvidenceProvider::from_snapshot(
                &quests,
                SnapshotView::new(Some(snapshot), context.stamp),
            ),
        )
    });
    if let Some(ordinary) = prepared {
        let layout = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
            .extend(std::alloc::Layout::new::<RouteQuestProvider>())
            .ok()?
            .0
            .pad_to_align();
        let memory = context
            .and_then(|context| context.local_state.as_ref())
            .map(|state| state.prereq_snapshot())
            .unwrap_or_default();
        let bytes = layout
            .size()
            .checked_add(ordinary.retained_status_bytes())?
            .checked_add(
                memory
                    .retained_bytes()
                    .checked_sub(std::mem::size_of::<api::prereq_knowledge::SessionMemory>())?,
            )?;
        let provider = Arc::new(RouteQuestProvider {
            memory,
            explicit,
            ordinary,
        });
        Some(
            nav_planner::quest_gates::QuestEvidence::new(provider, required_after)
                .with_owned_provider_bytes(bytes),
        )
    } else {
        explicit
            .map(|provider| nav_planner::quest_gates::QuestEvidence::new(provider, required_after))
    }
}
/// Service selection uses the same request-time evidence view as a walk.
pub(super) fn captured_service_quests(
    context: Option<&RouteQuestContext>,
    snapshot: &GameSnapshot,
    required_after: Option<EvidenceStamp>,
) -> Option<nav_planner::quest_gates::QuestEvidence> {
    let context = context?;
    captured_route_quests(
        Some(context),
        snapshot,
        None,
        required_after.unwrap_or(context.stamp),
    )
}

/// The first Load request remains the logical owner while native repair walks
/// use their own request IDs. Only an active compatibility walk allocates this.
pub(crate) struct CompatWalk {
    run: api::selected::RunKey,
    request_id: u64,
    generation: u64,
    key: (WorldTile, i32, bool, bool, bool, ZoneExempt),
    exclusions: Option<Arc<ScriptRouteExclusions>>,
    /// Taken once when the direct traveller hands ownership to the API seat.
    outer: Option<script::native::OuterWalk>,
}

/// Ten distinct observed ticks identify a sustained wait before the default
/// 60-tick hop budget. This controls logging only and never delays or retries.
pub(crate) const WALK_NO_PROGRESS_INFO_TICKS: u32 = 10;

pub(crate) struct WalkNoProgress {
    request_id: u64,
    tile: WorldTile,
    last_tick: u32,
    ticks: u32,
    reported: bool,
}

impl Default for WalkNoProgress {
    fn default() -> Self {
        Self {
            request_id: 0,
            tile: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            last_tick: 0,
            ticks: 0,
            reported: false,
        }
    }
}

impl WalkNoProgress {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Return the tick count once, on the first threshold crossing in an
    /// episode. Repeated snapshots do not count. Movement starts a new episode.
    pub(crate) fn observe(&mut self, request_id: u64, tile: WorldTile, tick: u32) -> Option<u32> {
        if request_id == 0 {
            self.reset();
            return None;
        }
        if self.request_id != request_id {
            self.request_id = request_id;
            self.tile = tile;
            self.last_tick = tick;
            self.ticks = 0;
            self.reported = false;
            return None;
        }

        if self.tile != tile {
            self.tile = tile;
            self.last_tick = tick;
            self.ticks = 0;
            self.reported = false;
            return None;
        }

        let elapsed = nav_executor::TickCount::credit_since(self.last_tick, tick);
        self.last_tick = tick;
        self.ticks = self.ticks.saturating_add(elapsed);
        if !self.reported && self.ticks >= WALK_NO_PROGRESS_INFO_TICKS {
            self.reported = true;
            Some(self.ticks)
        } else {
            None
        }
    }
}

/// Per-uid nav state: the whole-world traveller plus the route it is
/// following. `ctx.walk` stores the route, produced by the shared route-work
/// service over [`NavWorld`]. The slot pump polls [`Traveller::follow`] with a
/// clone of it one step per player-info tick. [`NavBot::has_route`] is the
/// "armed" gate the walk hook and the busy flag read. A pending BankBudget
/// session freezes follow until its steps finish.
#[derive(Default)]
pub(crate) struct NavBot {
    /// The slot-thread condition owner, also read by admission at arm time.
    pub(crate) condition: super::slot_condition::SlotCondition,
    /// The profile's Cure poison policy for this slot, copied from the
    /// arm's mirror on every observed frame beside the condition fact.
    /// Host consumers with no script context (the walk guard) read it
    /// next to [`NavBot::condition`]; native machines read the same
    /// value through `ActionContext::cure_poison`.
    pub(crate) cure_poison: script::survival::CurePoison,
    /// Shared session globals, attached before a production slot starts.
    pub(crate) walk_globals: Option<Arc<Mutex<super::WalkGlobals>>>,
    pub(crate) quest_context: Option<RouteQuestContext>,
    /// Actual compiled-slot identity. None is a fail-closed admission state.
    pub(crate) work_scope: Option<Scope>,
    /// The shared preferences each admission reads the globals from.
    pub(crate) walk_globals_store: Option<super::local_state::Preferences>,
    /// The compiled instance's effective Start/config revision, never a draft.
    /// `None` identifies isolate walks, which keep their existing option wiring.
    pub(crate) native_permissions: Option<script::native::WalkPermissions>,
    pub(crate) bank_preferences: api::named_banks::BankPreferences,
    pub(crate) compat_v1: bool,
    pub(crate) admission: Option<Box<crate::admission::Admission>>,
    /// Shared Path food reservations retained through publication and reroutes.
    pub(crate) walk_protected_items: Option<Arc<[script::combat::FoodReserve]>>,
    pub(crate) assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub(crate) poison_hold: Option<crate::poison_hold::PoisonHold>,
    pub(crate) last_assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub(crate) route_basis: Option<Arc<crate::admission::RouteBasis>>,
    pub(crate) admission_pending: bool,
    pub(crate) risk_refusal: Option<Box<(u64, script::native::WalkRefusal)>>,
    pub(crate) assess_result:
        Option<Box<(script::native::HostAuthority, script::native::AssessReceipt)>>,
    pub(crate) advisory_request_id: u64,
    pub(crate) manual_arm: Option<std::sync::Weak<crate::SharedMutex<crate::WalkArm>>>,
    pub(crate) route_generation: u64,
    pub(crate) map_route_generation: u64,
    pub(crate) pending_route: Option<Box<RouteDemand>>,
    pub(crate) route_ticket: Option<Box<RouteTicketOwner>>,
    /// Route family metadata retained with the caller-owned result.
    pub(crate) route_result_custody: Option<Arc<dyn std::any::Any + Send + Sync>>,
    /// Native ownership survives worker handoff, but not action revocation.
    pub(crate) native_walk: Option<script::native::HostAuthority>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(crate) file_walk: Option<Box<crate::scenario_luau::WalkTrace>>,
    pub(crate) native_receipt_seq: u64,
    pub(crate) compat_walk: Option<Box<CompatWalk>>,
    pub(crate) native_walk_failure: Option<(u64, script::native::WalkEnd)>,
    pub(crate) native_walk_blocked: Option<(u64, Arc<[ZoneKey]>)>,
    /// A native walk's terminal that no published walk outcome carries: a
    /// host refusal, or a Pause / displacement / abort that ended its follow.
    /// Delivered once to its still-live owner by the next observation.
    pub(crate) native_end: Option<(script::native::HostAuthority, script::native::WalkEnd)>,
    pub(crate) native_end_risk: Option<Box<NativeEndRisk>>,
    /// Evidence retained with the published route, not a newer pending retarget.
    pub(crate) route_quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    /// Preference among answers when the live route reaches a crossing dialogue.
    pub(crate) route_dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
    /// Dest, radius, FindOptions bits, and the per-walk zone exemptions.
    pub(crate) requested_route: Option<(WorldTile, i32, bool, bool, bool, ZoneExempt)>,
    /// The current route came from a compat tile-destination walk.
    pub(crate) route_compat_tile_intent: bool,
    /// Explicit loc identity; tile walks never infer it from scene contents.
    pub(crate) route_loc_id: Option<i32>,
    /// Settlement mode for the current armed route and its live refreshes.
    pub(crate) route_arrival: ArrivalKind,
    /// Arm-time estimate inputs: target in scene, footprint modeled.
    pub(crate) route_loc_geometry: (bool, bool),
    /// Request exclusions retained for reconnect carry and retransmission gates.
    pub(crate) requested_exclusions: Option<Arc<ScriptRouteExclusions>>,
    pub(crate) traveller: Traveller,
    /// Latest measured crossing for the route that actually followed the door.
    pub(crate) door_crossing: Option<(u64, Arc<nav_executor::DoorCrossing>)>,
    /// Whether the armed walk requested measured door crossings.
    pub(crate) track_door_crossing: bool,
    pub(crate) crossing_tracker: nav_executor::DoorCrossings,
    /// Counts the current no-tile-progress episode for this slot's walk.
    pub(crate) walk_no_progress: WalkNoProgress,
    pub(crate) route: Option<Arc<Route>>,
    pub(crate) compact_route: Option<RoutePath>,
    /// The walk request id `publish_route` installed `route` for. A retarget
    /// moves `walk_request_id` / `requested_route` to the new walk while the
    /// old route is still followed; only a route end whose owner is the
    /// armed walk may settle that walk's wait.
    pub(crate) route_request_id: u64,
    pub(crate) bank_fetch: Option<PendingBankFetch>,
    /// The clue duel partner this slot's accept gate validated on the offer
    /// screen: its confirm accepts only that partner, in this session.
    pub(crate) duel_offer_partner: Option<String>,
    /// Isolate-allocated walk request id for the armed / in-flight find.
    /// Distinct from `route_generation`, which remains the route-job /
    /// retained-route token.
    pub(crate) walk_request_id: u64,
    /// Unpublished current-wait refusal id, distinct from `walk_request_id`.
    /// Older armed-route NoPath / mid-follow terminals must not overwrite this
    /// published outcome until a snapshot copies it.
    pub(crate) walk_live_refusal_id: u64,
    /// Last packed-walk `allow_teleports` opt-in (`Traversal.teleportsEnabled`).
    pub(crate) allow_teleports: bool,
    /// Bounded published walk outcome. Seq `0` means never published.
    pub(crate) walk_outcome_seq: u64,
    pub(crate) walk_outcome_generation: u64,
    pub(crate) walk_outcome_request_id: u64,
    pub(crate) walk_outcome_failed: bool,
    pub(crate) walk_outcome_x: i32,
    pub(crate) walk_outcome_z: i32,
    pub(crate) walk_outcome_level: i32,
    pub(crate) walk_outcome_radius: i32,
    pub(crate) walk_outcome_allow_teleports: bool,
    /// The published route end is frozen `'blocked'`
    /// ([`nav_executor::HopFailure::EndBlocked`]).
    pub(crate) walk_outcome_blocked: bool,
    /// The host proved no route for this outcome.
    pub(crate) walk_outcome_no_path: bool,
    pub(crate) walk_outcome_cancel_reason: script::native::WalkCancelReason,
    pub(crate) manual_walk_cancelled_detail: bool,
    /// Every qualifying human gesture, including when no route exists.
    pub(crate) user_move_intent_seq: u64,
    /// Requests based on an older outcome cannot reclaim movement ownership.
    pub(crate) manual_takeover_watermark: u64,
    /// The navigator-named gate shorts of that same published outcome: set
    /// only where a `NoPath` was diagnosed, and cleared wherever the outcome
    /// is, so a list can never outlive the failure it belongs to.
    pub(crate) walk_missing_carry: Vec<MissingCarry>,
    pub(crate) walk_outcome_detail: Option<Arc<str>>,
    pub(crate) inspect: route_inspect::InspectNav,
    pub(crate) bank_pick: super::bank::BankPickState,
    /// A held script walk, or receipt-only identity while the watchdog replaces
    /// its route. Only a held walk is eligible for automatic carry dispatch.
    /// Boxed only while held or recovering; idle slots retain no wire payload.
    pub(crate) carried_walk: Option<Box<CarriedWalk>>,
    /// Hold-mode protect driver for this followed route.
    pub(crate) walk_guard: Option<script::combat::WalkGuard>,
    /// Retired guard's bounded, observation-settled protect cleanup.
    pub(crate) walk_guard_off: Option<super::script_walk::WalkGuardOff>,
    /// Accepted Combat raises retired by operator Stop.
    pub(crate) combat_prayer_off: Option<super::script_walk::CombatPrayerOff>,
    /// Non-terminal protection warnings, drained to the correlated owner.
    pub(crate) walk_guard_events: Vec<(script::native::HostAuthority, script::native::WalkEvent)>,
    /// Latest terminal script generation whose navigation state was reset.
    pub(crate) terminal_nav_reset_generation: Option<u64>,
}

pub(crate) struct NativeEndRisk {
    pub assessment: Option<Arc<script::combat::risk::RouteAssessment>>,
    pub refusal: Option<script::native::WalkRefusal>,
    pub escape: Option<script::combat::guard::Escape>,
    pub blocked: Option<Arc<[ZoneKey]>>,
}

/// A held script walk or its identity across a watchdog-owned replacement.
pub(crate) struct CarriedWalk {
    /// `Some(run)` may be re-sent across Pause/reconnect. `None` is receipt-only
    /// recovery identity: it must never dispatch as carry after recovery.
    runtime_generation: Option<u64>,
    /// Route generation before `hold_script_nav` ends the session's follow.
    route_generation: u64,
    request: script::interact::InteractReq,
}

/// The route-work service handles searches; the slot pump owns follow
/// and dispatch.
#[derive(Clone)]
pub(crate) struct ScriptWalkArm {
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) world: Option<Arc<NavWorld>>,
    pub(crate) navs: Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    pub(crate) name: String,
    /// The slot's gating facts at arm time (from its live snapshot);
    /// `None` when no player is decoded — the route job then searches with
    /// the fail-closed empty [`WorldState`].
    pub(crate) state: Option<Arc<WorldState>>,
    /// The account's bank memory rows at arm time
    /// ([`super::slot_bank_memory::planner_rows`]): what a BankBudget
    /// session is planned over ([`nav_planner::bank_fetch::planning_rows`]).
    pub(crate) bank: BankRows,
}

/// One route request as the arm queues it. [`RouteAsk::new`] holds the plain
/// reach-walk defaults; callers override the fields their walk sets.
pub(crate) struct RouteAsk {
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) level: i32,
    pub(crate) opts: FindOptions,
    pub(crate) radius: i32,
    pub(crate) retarget: bool,
    pub(crate) request_id: u64,
    pub(crate) exclusions: ScriptRouteExclusions,
    pub(crate) authority: Option<script::native::HostAuthority>,
    pub(crate) loc_id: Option<i32>,
    pub(crate) arrival: ArrivalKind,
    pub(crate) danger: DangerDecision,
    pub(crate) request_admission: Option<crate::admission::Admission>,
    pub(crate) compat_tile_intent: bool,
    pub(crate) candidate_goals: Option<script::native::WalkGoals>,
}

impl RouteAsk {
    pub(crate) fn new(
        x: i32,
        z: i32,
        level: i32,
        opts: FindOptions,
        request_id: u64,
        danger: DangerDecision,
    ) -> Self {
        Self {
            x,
            z,
            level,
            opts,
            radius: 0,
            retarget: false,
            request_id,
            exclusions: ScriptRouteExclusions::default(),
            authority: None,
            loc_id: None,
            arrival: ArrivalKind::Reach,
            danger,
            request_admission: None,
            compat_tile_intent: false,
            candidate_goals: None,
        }
    }
}

/// What admission checks against the bot's in-flight route: the request's
/// wire identity.
struct RouteGate<'a> {
    to: WorldTile,
    radius: i32,
    key: (WorldTile, i32, bool, bool, bool, ZoneExempt),
    exclusions: &'a Option<Arc<ScriptRouteExclusions>>,
    retarget: bool,
    request_id: u64,
    native: Option<&'a script::native::HostAuthority>,
    loc_id: Option<i32>,
    arrival: ArrivalKind,
    compat_tile_intent: bool,
}

/// The endpoint a settled route outcome publishes.
pub(super) struct EndedRoute {
    pub(super) to: WorldTile,
    pub(super) radius: i32,
    pub(super) allow_teleports: bool,
}

/// A compact route handed to the bot with the custody that keeps its charge.
pub(crate) struct CompactRouteHandover {
    pub(crate) route: RoutePath,
    pub(crate) pending: Option<PendingBankFetch>,
    pub(crate) custody: Arc<dyn std::any::Any + Send + Sync>,
    pub(crate) quest_evidence: Option<nav_planner::quest_gates::QuestEvidence>,
}

fn walk_arm_outcome_tag(outcome: &RouteOutcome) -> &'static str {
    match outcome {
        RouteOutcome::Routed(_) => "Routed",
        RouteOutcome::BankSession { .. } => "BankSession",
        RouteOutcome::IncompleteSearch { .. } => "IncompleteSearch",
        RouteOutcome::NoPath => "NoPath",
    }
}

/// Gating facts for a native walk.
///
/// Reuse the arm's observe-time [`WorldState`] when it exists (Starting and
/// Running frames already built it from this snapshot, including profile
/// membership). Rebuild from the snapshot only when the arm is `None` — a
/// Starting-frame walk if observe did not pass facts, or a test that arms
/// with `state: None`. That rebuild is what lets posted skills open a
/// skill-gated door (Fishing Guild 68) instead of routing on the fail-closed
/// empty state.
pub(crate) fn route_world_state(
    snapshot: &GameSnapshot,
    armed: Option<Arc<WorldState>>,
) -> Arc<WorldState> {
    armed.unwrap_or_else(|| Arc::new(WorldState::from_snapshot(snapshot)))
}

/// Attach evidence to a request-owned view without changing the cached base.
/// An unchanged empty value can share the original backing.
/// A private-copy allocation failure returns `RouteJobError::Allocation`.
pub(super) fn patch_route_quest_evidence(
    state: Arc<WorldState>,
    evidence: Option<nav_planner::quest_gates::QuestEvidence>,
) -> Result<Arc<WorldState>, RouteJobError> {
    if evidence.is_none() && state.quest_evidence.is_none() {
        return Ok(state);
    }
    let mut private =
        super::try_clone_world_state(&state).map_err(|_| RouteJobError::Allocation)?;
    private.quest_evidence = evidence;
    Ok(Arc::new(private))
}

/// Keep shop purchase and return coins out of both selection and execution.
/// Never subtract from the host's cached snapshot or a sibling request.
pub(super) fn patch_route_coin_reserve(
    mut state: Arc<WorldState>,
    reserve: i32,
) -> Result<Arc<WorldState>, RouteJobError> {
    const COINS: i32 = 995;
    if reserve <= 0 {
        return Ok(state);
    }
    let Some(&held) = state.inv.get(&COINS).filter(|&&count| count > 0) else {
        return Ok(state);
    };
    let private = match Arc::get_mut(&mut state) {
        Some(private) => private,
        None => {
            let copy =
                super::try_clone_world_state(&state).map_err(|_| RouteJobError::Allocation)?;
            state = Arc::new(copy);
            Arc::get_mut(&mut state).expect("private navigation state")
        }
    };
    private
        .inv
        .insert(COINS, held.saturating_sub(reserve).max(0));
    Ok(state)
}

/// Bank diagnosis may request a journal observation, not a world interaction.
/// Keep the cached snapshot immutable and use the normal fallible private copy.
pub(super) fn patch_bank_quest_evidence(
    state: Arc<WorldState>,
    evidence: Option<nav_planner::quest_gates::QuestEvidence>,
    context: Option<&RouteQuestContext>,
) -> Result<Arc<WorldState>, RouteJobError> {
    // No matched request-time provider means no journal diagnosis authority.
    let context = context.filter(|_| evidence.is_some());
    let establishable =
        if let Some(catalog) = context.and_then(|context| context.prereq_catalog.as_ref()) {
            let all = catalog.establishable_windows();
            let journal = |window: &api::selected::StageWindow| {
                catalog
                    .for_journal(&api::selected::QuestGate::Window(window.clone()))
                    .is_some()
            };
            if all.is_empty() {
                None
            } else if all.iter().all(journal) {
                Some(all)
            } else {
                let mut windows = Vec::new();
                windows
                    .try_reserve_exact(all.len())
                    .map_err(|_| RouteJobError::Allocation)?;
                windows.extend(all.iter().filter(|window| journal(window)).cloned());
                (!windows.is_empty()).then(|| Arc::from(windows))
            }
        } else {
            None
        };
    if evidence.is_none()
        && state.quest_evidence.is_none()
        && establishable.is_none()
        && state.establishable.is_none()
    {
        return Ok(state);
    }
    let mut private =
        super::try_clone_world_state(&state).map_err(|_| RouteJobError::Allocation)?;
    private.quest_evidence = evidence;
    private.establishable = establishable;
    Ok(Arc::new(private))
}

fn log_walk_arm(name: &str, build: impl FnOnce() -> String) {
    api::host_log!(
        api::hostlog::Category::NavTrace,
        api::hostlog::Level::Debug,
        slot = name,
        "walk-arm {}",
        build()
    );
}

pub(super) fn log_walk_arm_bot(build: impl FnOnce() -> String) {
    api::host_log!(
        api::hostlog::Category::NavTrace,
        api::hostlog::Level::Debug,
        "walk-arm {}",
        build()
    );
}
/// One `label [name]` item per zone key, in key order: the text a refusal
/// names each blocking zone by.
pub(crate) fn zone_witness_items(
    table: &nav_planner::zones::ZoneTable,
    keys: &[ZoneKey],
) -> Vec<String> {
    keys.iter()
        .map(|&key| format!("{} [{}]", table.label(key), table.name(key)))
        .collect()
}

pub(crate) fn blocked_zone_detail(
    table: &nav_planner::zones::ZoneTable,
    keys: &[ZoneKey],
) -> String {
    format!(
        "{BLOCKED_ZONES_PREFIX}{}",
        zone_witness_items(table, keys).join(", ")
    )
}
const BLOCKED_ZONES_PREFIX: &str = "blocked by danger zones: ";
const ZONE_HINT_PREFIX: &str = "a route exists if these zones are crossed: ";

fn zone_hint_detail(table: &nav_planner::zones::ZoneTable, keys: &[ZoneKey]) -> String {
    format!(
        "{ZONE_HINT_PREFIX}{}",
        zone_witness_items(table, keys).join(", ")
    )
}

/// How a user lets a script walk cross the zones its refusal names.
/// WalkTo carries its own one-walk hint (`walk_map/actions.rs`).
const SCRIPT_DANGER_HINT: &str =
    "to allow it, set Danger routing to Always in Nav config, or allow danger zones in the script's own settings if it has that option";

/// Resolve a walk's frozen avoid rectangles and validate its named crossings.
/// A non-empty `cross` list is the script's danger request; it reaches the
/// one danger decision as `crossing_requested`, never here.
pub(crate) fn resolve_route_exclusions(
    world: &NavWorld,
    from: WorldTile,
    to: WorldTile,
    state: &WorldState,
    mut exclusions: ScriptRouteExclusions,
) -> Result<ScriptRouteExclusions, String> {
    if exclusions.avoid_wire.len() > route_inspect::MAX_AVOID {
        return Err("avoidZones: more than 16 entries".to_string());
    }
    let zones = world.graph.zones.as_ref();
    for entry in &exclusions.avoid_wire {
        match entry {
            script::interact::InspectAvoidWire::Rect {
                min_x,
                max_x,
                min_z,
                max_z,
                level,
            } => exclusions.avoid.push(AvoidRect {
                min_x: *min_x,
                max_x: *max_x,
                min_z: *min_z,
                max_z: *max_z,
                level: *level,
            }),
            script::interact::InspectAvoidWire::Catalog(id) => {
                let Some(table) = zones else {
                    return Err(format!(
                        "avoidZones: zone catalog unavailable for {id:?} (legacy grid pack)"
                    ));
                };
                if !nav_planner::zones::AVOID_CATALOG_IDS.contains(&id.as_str()) {
                    return Err(format!("avoidZones: unknown zone {id:?}"));
                }
                let Some(group) = table.resolve(id).and_then(|key| match key {
                    ZoneKey::Group(index) => table.groups().get(usize::from(index)),
                    ZoneKey::Zone(_) => None,
                }) else {
                    return Err(format!(
                        "avoidZones: catalog zone {id:?} has no baked group geometry"
                    ));
                };
                match id.as_str() {
                    "white-wolf-mountain" => exclusions.avoid.push(group.rect),
                    "draynor-jail-guards" => {
                        let member_rect = |member: &u16| {
                            let zone = &table.zones()[usize::from(*member)];
                            AvoidRect {
                                min_x: zone.min_x,
                                max_x: zone.max_x,
                                min_z: zone.min_z,
                                max_z: zone.max_z,
                                level: Some(i32::from(zone.level)),
                            }
                        };
                        let endpoint_inside = group.members.iter().any(|member| {
                            let rect = member_rect(member);
                            rect.contains(from) || rect.contains(to)
                        });
                        let combat_high = state.combat_level.is_some_and(|level| level > 50);
                        if !endpoint_inside && !combat_high {
                            exclusions
                                .avoid
                                .extend(group.members.iter().map(member_rect));
                        }
                    }
                    _ => unreachable!(),
                }
            }
            script::interact::InspectAvoidWire::Unsupported => {
                return Err(
                    "avoidZones: expected a rectangle or a known catalog zone id".to_string(),
                );
            }
        }
    }
    if exclusions.avoid.len() > route_inspect::MAX_AVOID {
        return Err("avoidZones: more than 16 entries".to_string());
    }
    if exclusions.avoid.iter().any(|rect| {
        rect.min_x > rect.max_x
            || rect.min_z > rect.max_z
            || rect.level.is_some_and(|level| !(0..=3).contains(&level))
    }) {
        return Err("avoidZones: a rectangle with inverted bounds or a level off 0-3".to_string());
    }
    // Every name must resolve against the pack's catalog. The list has no
    // length limit.
    for name in &exclusions.cross {
        let Some(table) = zones else {
            return Err(format!(
                "crossZones: zone catalog unavailable (legacy grid pack); cannot resolve {name:?}"
            ));
        };
        if table.resolve(name).is_none() {
            return Err(format!("crossZones: unknown zone {name:?}"));
        }
    }
    Ok(exclusions)
}

impl ScriptWalkArm {
    /// Advisory routing shares normalization, hard authority and assessment,
    /// but owns neither a follow route nor the native walk/event budget.
    pub(crate) fn queue_native_assess(
        mut self,
        snapshot: &GameSnapshot,
        request: script::native::WalkRequest,
        authority: script::native::HostAuthority,
        evidence: api::quest_progress::EvidenceStamp,
        session_permissions: Option<script::native::WalkPermissions>,
        manual_bank_fetch: Option<bool>,
    ) {
        if !authority.live() {
            return;
        }
        let refusal = |detail: &str| {
            log_walk_arm(&self.name, || {
                format!(
                    "assess-request refused tick={} request_id={} detail={detail}",
                    snapshot.tick(),
                    authority.request_id().get()
                )
            });
            let receipt = script::native::AssessReceipt {
                request_id: authority.request_id().get(),
                evidence,
                assessment: None,
                route_ticks: 0,
                food_route: None,
                refusal: Some(script::native::WalkRefusal::NoRouteWithinBounds {
                    tried: 0,
                    last: None,
                }),
                detail: Some(Arc::from(format!(
                    "{detail}; food exposure: walking hunt-range fallback"
                ))),
            };
            let displaced = {
                let mut navs = self
                    .navs
                    .lock()
                    .expect("navigation state mutex is not poisoned");
                let bot = navs.entry(self.name.clone()).or_default();
                bot.advisory_request_id = authority.request_id().get();
                let has_advisory = bot
                    .pending_route
                    .as_ref()
                    .and_then(|demand| demand.kind())
                    .is_some_and(|kind| matches!(kind, RouteDemandKind::Advisory { .. }));
                let displaced = has_advisory.then(|| bot.pending_route.take()).flatten();
                bot.assess_result = Some(Box::new((authority.clone(), receipt)));
                displaced
            };
            if let Some(displaced) = displaced {
                (*displaced).signal_completion();
            }
        };
        let (Some(world), Some((x, z, level))) = (self.world.as_ref(), self.here) else {
            refusal("Advisory route unavailable: no navigation world or observed player");
            return;
        };
        if request.required_after.run != authority.run()
            || request.arrival == ArrivalKind::Area && request.loc_id.is_some()
        {
            refusal("Advisory route request has invalid evidence or arrival authority");
            return;
        }
        if request.protect {
            let view = SnapshotView::new(Some(snapshot), evidence);
            let admission = super::admission::condition_tables(world)
                .map(|(tables, _)| {
                    script::combat::WalkGuard::begin_with_protected(
                        &request,
                        &view,
                        tables,
                        authority.clone_protected_items(),
                    )
                })
                .unwrap_or(Err(script::combat::guard::GuardRefusal::Tables));
            if let Err(reason) = admission {
                refusal(&format!("Walk protection: {reason:?}"));
                return;
            }
        }
        let state = route_world_state(snapshot, self.state.take());
        let context = self
            .navs
            .lock()
            .unwrap()
            .get(&self.name)
            .and_then(|bot| bot.quest_context.clone());
        let quest_evidence = captured_route_quests(
            context.as_ref(),
            snapshot,
            request.evidence,
            request.required_after,
        );
        self.state = match patch_route_quest_evidence(state, quest_evidence) {
            Ok(state) => Some(state),
            Err(_) => {
                refusal("Advisory route allocation failed");
                return;
            }
        };
        let from = WorldTile { x, z, level };
        let radius = i32::from(request.radius);
        let (exclusions, mut options, decision) = native_walk_danger(
            &self.navs,
            &self.name,
            (&request.avoid, &request.cross, request.options),
            session_permissions,
            None,
        );
        if let Some(allow) = manual_bank_fetch {
            options.allow_bank_fetch = allow;
        }
        options.bank_preferences = self
            .navs
            .lock()
            .unwrap()
            .get(&self.name)
            .map_or_default(|bot| bot.bank_preferences);
        let empty = WorldState::empty();
        let state = self.state.as_deref().unwrap_or(&empty);
        let exclusions =
            match resolve_route_exclusions(world, from, request.target, state, exclusions) {
                Ok(resolved) => resolved,
                Err(detail) => {
                    refusal(&detail);
                    return;
                }
            };
        let admission = {
            let navs = self.navs.lock().unwrap();
            let bot = navs.get(&self.name);
            let input = crate::admission::capture_excluding(
                snapshot,
                state.map_members,
                bot.and_then(|bot| bot.condition.current()),
                bot.is_some_and(|bot| bot.walk_guard_off.is_some()),
                Some(world),
                authority.protected_items().unwrap_or(&[]),
            );
            // A v1 card keeps frozen danger routing on the machine-owned
            // native walks too, as on its compiled walks (`compiled_options`).
            let compat_v1 = bot.is_some_and(|bot| bot.compat_v1);
            let food_credit = super::walk_permissions::walk_arms_danger_food_guard(
                decision,
                request.allow.food,
                compat_v1,
            );
            let mut allow = request.allow;
            allow.food = food_credit;
            crate::admission::Admission::from_decision(
                decision,
                allow,
                input,
                authority.request_id().get(),
                compat_v1,
            )
        };
        let live_geometry = if radius > 0 {
            request
                .loc_id
                .and_then(|id| capture_loc_geometry(snapshot, request.target, radius, id))
        } else {
            None
        };
        let request = ScriptRouteRequest {
            candidate_goals: request.candidate_goals,
            generation: admission.generation,
            request_id: authority.request_id().get(),
            world: Arc::clone(world),
            from,
            to: request.target,
            radius,
            loc_id: request.loc_id,
            arrival: request.arrival,
            opts: options,
            admission,
            state: self.state,
            prereq_catalog: None,
            compat_tile_intent: false,
            bank_origin: self.bank.origin,
            bank: self.bank.rows,
            live_geometry,
            exclusions: (!exclusions.is_empty()).then(|| Arc::new(exclusions)),
            completion: RouteCompletion::default(),
        };
        let request_id = request.request_id;
        let to = request.to;
        let demand = RouteDemand::Pending {
            request: Box::new(request),
            kind: RouteDemandKind::Advisory {
                authority: authority.clone(),
                evidence,
            },
        };
        let (queued, displaced) = {
            let mut navs = self
                .navs
                .lock()
                .expect("navigation state mutex is not poisoned");
            let bot = navs.entry(self.name.clone()).or_default();
            let replaceable = bot
                .pending_route
                .as_ref()
                .and_then(|pending| pending.kind())
                .is_some_and(|kind| matches!(kind, RouteDemandKind::Advisory { .. }));
            let displaced = replaceable.then(|| bot.pending_route.take()).flatten();
            let queued = bot.pending_route.is_none();
            if queued {
                bot.advisory_request_id = request_id;
                bot.assess_result = None;
                bot.pending_route = Some(Box::new(demand));
            }
            (queued, displaced)
        };
        let displaced_advisory = displaced.is_some();
        if let Some(displaced) = displaced {
            (*displaced).signal_completion();
        }
        if queued {
            log_walk_arm(&self.name, || {
                format!(
                    "assess-request queued tick={} request_id={request_id} from={from:?} to={to:?} radius={radius} displaced_advisory={displaced_advisory}",
                    snapshot.tick()
                )
            });
        }
        if !queued {
            refusal("Advisory route work is already pending for this slot");
        }
    }

    pub(crate) fn queue_native_route(
        mut self,
        snapshot: &GameSnapshot,
        request: script::native::WalkRequest,
        authority: script::native::HostAuthority,
        session_permissions: Option<script::native::WalkPermissions>,
        manual_bank_fetch: Option<bool>,
    ) -> bool {
        if !authority.live() {
            return false;
        }
        if request.required_after.run != authority.run() {
            self.refuse_native(authority);
            return false;
        }
        if request.arrival == ArrivalKind::Area && request.loc_id.is_some() {
            self.refuse_native_with_detail(
                authority,
                Some(Arc::from("Area arrival cannot be combined with loc_id")),
            );
            return false;
        }
        self.state = Some(route_world_state(snapshot, self.state.take()));
        {
            let mut navs = self.navs.lock().unwrap();
            let bot = navs.entry(self.name.clone()).or_default();
            if let Some(escape) = bot.slot_escape() {
                bot.refuse_native_with_detail(
                    authority,
                    Some(Arc::from(crate::admission::escape_reason(escape))),
                );
                bot.native_end_risk = Some(Box::new(NativeEndRisk {
                    assessment: None,
                    refusal: Some(script::native::WalkRefusal::EscapeInProgress),
                    escape: Some(escape),
                    blocked: None,
                }));
                return false;
            }
        }
        // A v1 card keeps frozen danger routing on the machine-owned native
        // walks too (Banking.open's stand walk), as on its compiled walks.
        let (off_debt, condition, compat_v1, compat_policy) = self
            .navs
            .lock()
            .unwrap()
            .get(&self.name)
            .map_or((false, None, false, None), |bot| {
                (
                    bot.walk_guard_off.is_some(),
                    bot.condition.current().copied(),
                    bot.compat_v1,
                    bot.compat_walk_native_policy(authority.run()),
                )
            });
        let (exclusions, mut options, decision) = native_walk_danger(
            &self.navs,
            &self.name,
            (&request.avoid, &request.cross, request.options),
            session_permissions,
            compat_policy
                .as_ref()
                .and_then(|(_, exclusions)| exclusions.as_deref()),
        );
        // Route credit and the danger-food guard consume the same decision.
        let route_food = super::walk_permissions::walk_arms_danger_food_guard(
            decision,
            request.allow.food,
            compat_v1,
        );
        let danger_guard = route_food;
        let mut allow = request.allow;
        allow.food = route_food;
        let protect = request.protect;
        let guard = if protect || request.food_guard || request.cure_guard || danger_guard {
            let view = SnapshotView::new(
                Some(snapshot),
                EvidenceStamp {
                    run: authority.run(),
                    tick: u64::from(snapshot.tick()),
                    sequence: 0,
                },
            );
            let tables = if let Some(world) = self.world.as_deref() {
                super::admission::condition_tables(world).map(|(tables, _)| tables)
            } else {
                script::combat::guard::shared_tables().ok()
            };
            let admission = match tables {
                Some(tables) if request.protect => script::combat::WalkGuard::begin_with_protected(
                    &request,
                    &view,
                    tables,
                    authority.clone_protected_items(),
                ),
                Some(tables) => script::combat::WalkGuard::begin_food_only_with_protected(
                    &request,
                    &view,
                    tables,
                    authority.clone_protected_items(),
                ),
                None => Err(script::combat::guard::GuardRefusal::Tables),
            };
            match admission {
                Ok(guard) => Some(guard),
                Err(reason) => {
                    self.refuse_native_with_detail(
                        authority,
                        Some(Arc::from(format!("Walk protection: {reason:?}"))),
                    );
                    return false;
                }
            }
        } else {
            None
        };
        if let Some(allow) = manual_bank_fetch {
            options.allow_bank_fetch = allow;
        }
        if let Some((original, _)) = compat_policy.as_ref() {
            options.allow_teleports = original.allow_teleports
                && request.options.allow_teleports != script::native::WalkBit::Forbid;
            options.allow_wilderness = original.allow_wilderness
                && request.options.allow_wilderness != script::native::WalkBit::Forbid;
            options.allow_bank_fetch = original.allow_bank_fetch;
        }
        let admission = crate::admission::Admission::from_decision(
            decision,
            allow,
            crate::admission::capture_excluding(
                snapshot,
                self.state.as_ref().is_some_and(|state| state.map_members),
                condition.as_ref(),
                off_debt,
                self.world.as_deref(),
                authority.protected_items().unwrap_or(&[]),
            ),
            0,
            compat_v1,
        );
        let context = self
            .navs
            .lock()
            .unwrap()
            .get(&self.name)
            .and_then(|bot| bot.quest_context.clone());
        let evidence = self.world.as_ref().and_then(|_| {
            captured_route_quests(
                context.as_ref(),
                snapshot,
                request.evidence,
                request.required_after,
            )
        });
        let state = self.state.take().expect("request state was captured");
        self.state = match patch_route_quest_evidence(state, evidence) {
            Ok(state) => Some(state),
            Err(_) => {
                self.refuse_native(authority);
                return false;
            }
        };
        let request_id = authority.request_id().get();
        let queued = self.queue_route_impl(
            RouteAsk {
                radius: i32::from(request.radius),
                retarget: true,
                exclusions,
                authority: Some(authority),
                loc_id: request.loc_id,
                arrival: request.arrival,
                request_admission: Some(admission),
                candidate_goals: request.candidate_goals,
                ..RouteAsk::new(
                    request.target.x,
                    request.target.z,
                    request.target.level,
                    options,
                    request_id,
                    decision,
                )
            },
            Some(snapshot),
            RouteCompletion::default(),
        );
        if queued {
            if let Some(bot) = self.navs.lock().unwrap().get_mut(&self.name) {
                bot.walk_guard = guard;
                bot.route_dialogue_prefer = request.dialogue_prefer;
            }
        }
        queued
    }

    /// Re-find an estimated endpoint against newly observed live geometry
    /// without replacing the owning script action. The caller removes the old
    /// follow first and only calls this when no worker/bank session is active.
    /// `danger` is the walk's own decision ([`crate::admission::Admission::decision`]).
    pub(crate) fn refresh_route_in_snapshot(
        mut self,
        snapshot: &GameSnapshot,
        ask: RouteAsk,
    ) -> bool {
        self.queue_route_impl(ask, Some(snapshot), RouteCompletion::default())
    }

    pub(crate) fn publish_refusal(
        &self,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        request_id: u64,
    ) {
        let mut navs = self.navs.lock().unwrap();
        let bot = navs.entry(self.name.clone()).or_default();
        // Do not bump route_generation or clear a retained route / bank-fetch.
        bot.note_failure(
            bot.route_generation,
            request_id,
            to,
            radius,
            allow_teleports,
        );
    }

    /// A native walk the host will not arm gets its typed `Refused` terminal.
    /// It never publishes through the Load walk outcome: that refusal guard
    /// is released only by an isolate snapshot a compiled slot never posts.
    fn refuse_native(&self, authority: script::native::HostAuthority) {
        self.refuse_native_with_detail(authority, None);
    }

    fn refuse_native_with_detail(
        &self,
        authority: script::native::HostAuthority,
        detail: Option<Arc<str>>,
    ) {
        if !authority.live() {
            return;
        }
        let mut navs = self.navs.lock().unwrap();
        navs.entry(self.name.clone())
            .or_default()
            .refuse_native_with_detail(authority, detail);
    }

    fn refuse(
        &self,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        request_id: u64,
        native: Option<&script::native::HostAuthority>,
        detail: Option<Arc<str>>,
    ) {
        match native {
            Some(authority) => self.refuse_native_with_detail(authority.clone(), detail),
            None => self.publish_refusal(to, radius, allow_teleports, request_id),
        }
    }

    /// Queue one walk toward `(x, z, level)` with `opts`; search runs through
    /// the shared route-work service over [`NavWorld`]. When `allow_bank_fetch`
    /// is on and a strict find fails only for missing item or worn requirements,
    /// the route job latches a [`PendingBankFetch`] session and the post-session
    /// route. Requests are refused synchronously only when there is no player
    /// tile, no nav world, or a route/session already queued; the service stores
    /// the result on the uid's nav bot. Returns whether the request was queued,
    /// not whether a path exists.
    pub(crate) fn queue_route_in_snapshot(
        mut self,
        snapshot: &GameSnapshot,
        to: WorldTile,
        opts: FindOptions,
        radius: i32,
        retarget: bool,
        request_id: u64,
    ) -> bool {
        let (opts, danger) =
            super::walk_permissions::compiled_options(&self.navs, &self.name, opts, false);
        self.queue_route_impl(
            RouteAsk {
                radius,
                retarget,
                ..RouteAsk::new(to.x, to.z, to.level, opts, request_id, danger)
            },
            Some(snapshot),
            RouteCompletion::default(),
        )
    }

    /// Queue a walk with the request's frozen avoid rectangles and zone names.
    /// `opts` and `danger` come from [`super::walk_permissions::compiled_options`].
    pub(crate) fn queue_fixed_route_in_snapshot_avoiding(
        mut self,
        snapshot: &GameSnapshot,
        to: WorldTile,
        opts: FindOptions,
        request_id: u64,
        exclusions: ScriptRouteExclusions,
        danger: DangerDecision,
    ) -> bool {
        self.queue_route_impl(
            RouteAsk {
                exclusions,
                ..RouteAsk::new(to.x, to.z, to.level, opts, request_id, danger)
            },
            Some(snapshot),
            RouteCompletion::default(),
        )
    }

    /// [`Self::queue_route_in_snapshot`] for a walk with request exclusions.
    /// `opts` and `danger` come from [`super::walk_permissions::compiled_options`].
    pub(crate) fn queue_route_in_snapshot_avoiding(
        mut self,
        snapshot: &GameSnapshot,
        ask: RouteAsk,
    ) -> bool {
        self.queue_route_impl(ask, Some(snapshot), RouteCompletion::default())
    }

    fn gate_route(&self, bot: &mut NavBot, gate: RouteGate<'_>) -> Option<bool> {
        let RouteGate {
            to,
            radius,
            key,
            exclusions,
            retarget,
            request_id,
            native,
            loc_id,
            arrival,
            compat_tile_intent,
        } = gate;
        if native.is_some() && bot.native_walk.as_ref().is_some_and(|owner| !owner.live()) {
            // The owner cancelled or replaced its previous walk: that follow
            // (and any bank session it latched) is abandoned, not in flight.
            super::script_walk::abort_walk_on_bot(bot);
        }
        let refuse = |bot: &mut NavBot| match native {
            Some(owner) => bot.refuse_native_with_detail(
                owner.clone(),
                Some(Arc::from(format!(
                    "native walk refused: route admission is blocked by active work; \
                     {:?} target {to:?}, radius {radius}",
                    arrival
                ))),
            ),
            None => bot.note_failure(bot.route_generation, request_id, to, radius, key.2),
        };
        if bot.bank_fetch.is_some() || (!retarget && (bot.has_route() || bot.route_work_pending()))
        {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-in-flight dest={to:?} r={radius} request_id={request_id} \
                     bank_fetch={} retarget={retarget} route={} route_work_pending={}",
                    bot.bank_fetch.is_some(),
                    bot.has_route(),
                    bot.route_work_pending()
                )
            });
            refuse(bot);
            return Some(false);
        }
        if bot.requested_route == Some(key)
            && bot.requested_exclusions.as_deref() == exclusions.as_deref()
            && bot.route_loc_id == loc_id
            && bot.route_arrival == arrival
            && bot.route_compat_tile_intent == compat_tile_intent
            && (bot.route_work_pending() || bot.has_route())
        {
            // Same-id retransmission and legacy request_id 0 keep the
            // in-flight find. A later distinct nonzero wait is refused
            // without restarting search or reassigning the armed id.
            if request_id != 0 && request_id != bot.walk_request_id {
                log_walk_arm(&self.name, || {
                    format!(
                        "queue_route coalesced-refused-distinct-id dest={to:?} r={radius} \
                         request_id={request_id} armed_id={}",
                        bot.walk_request_id
                    )
                });
                refuse(bot);
                return Some(false);
            }
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route coalesced dest={to:?} r={radius} request_id={request_id} \
                     generation={}",
                    bot.route_generation
                )
            });
            return Some(true);
        }
        None
    }

    /// Queue one route request. The request takes the arm's own captured
    /// [`WorldState`] (moved, not copied again), so it keeps the facts of the
    /// frame that armed it. `danger` is the walk's one danger decision: its
    /// zone grant is the walk's, and a walk with no request-built admission
    /// is admitted from it.
    fn queue_route_impl(
        &mut self,
        ask: RouteAsk,
        snapshot: Option<&GameSnapshot>,
        completion: RouteCompletion,
    ) -> bool {
        let RouteAsk {
            x,
            z,
            level,
            mut opts,
            radius,
            retarget,
            request_id,
            exclusions,
            authority,
            loc_id,
            arrival,
            danger,
            request_admission,
            compat_tile_intent,
            candidate_goals,
        } = ask;
        if authority.as_ref().is_some_and(|owner| !owner.live()) {
            return false;
        }
        opts.bank_preferences = self
            .navs
            .lock()
            .unwrap()
            .get(&self.name)
            .map_or_default(|bot| bot.bank_preferences);
        let to = WorldTile { x, z, level };
        let Some((hx, hz, hl)) = self.here else {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-no-here dest={to:?} r={radius} request_id={request_id}"
                )
            });
            self.refuse(
                to,
                radius,
                opts.allow_teleports,
                request_id,
                authority.as_ref(),
                authority.as_ref().map(|_| {
                    Arc::from(format!(
                        "native walk refused: no player tile for {:?} arrival to {to:?}, radius {radius}",
                        arrival
                    ))
                }),
            );
            return false;
        };
        let Some(world) = self.world.as_ref() else {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-no-world dest={to:?} r={radius} request_id={request_id}"
                )
            });
            self.refuse(
                to,
                radius,
                opts.allow_teleports,
                request_id,
                authority.as_ref(),
                authority.as_ref().map(|_| {
                    Arc::from(format!(
                        "native walk refused: no navigation world for {:?} arrival to {to:?}, radius {radius}",
                        arrival
                    ))
                }),
            );
            return false;
        };
        let from = WorldTile {
            x: hx,
            z: hz,
            level: hl,
        };
        let original_key = (
            to,
            radius,
            opts.allow_teleports,
            opts.allow_wilderness,
            opts.allow_bank_fetch,
            opts.zones,
        );
        let frozen = {
            let navs = self.navs.lock().unwrap();
            navs.get(&self.name).and_then(|bot| {
                let same_owner = bot
                    .native_walk
                    .as_ref()
                    .zip(authority.as_ref())
                    .is_some_and(|(old, new)| {
                        old.run() == new.run() && old.request_id() == new.request_id()
                    })
                    || (authority.is_none()
                        && bot.native_walk.is_none()
                        && bot.walk_request_id == request_id
                        && bot.requested_route == Some(original_key));
                same_owner
                    .then(|| {
                        bot.route_basis
                            .as_ref()
                            .map(|basis| (Arc::clone(basis), bot.requested_exclusions.clone()))
                    })
                    .flatten()
            })
        };
        let mut state = self.state.take();
        if state
            .as_ref()
            .is_none_or(|state| state.quest_evidence.is_none())
        {
            if let Some(snapshot) = snapshot {
                let context = self
                    .navs
                    .lock()
                    .unwrap()
                    .get(&self.name)
                    .and_then(|bot| bot.quest_context.clone());
                if let Some(context) = context.as_ref() {
                    let base_state = state
                        .take()
                        .unwrap_or_else(|| Arc::new(WorldState::from_snapshot(snapshot)));
                    let evidence =
                        captured_route_quests(Some(context), snapshot, None, context.stamp);
                    state = match patch_route_quest_evidence(base_state, evidence) {
                        Ok(state) => Some(state),
                        Err(_) => {
                            self.refuse(
                                to,
                                radius,
                                opts.allow_teleports,
                                request_id,
                                authority.as_ref(),
                                None,
                            );
                            return false;
                        }
                    };
                }
            }
        }
        let (mut opts, exclusions) = if let Some((basis, exclusions)) = frozen {
            let base_state = state
                .take()
                .unwrap_or_else(|| Arc::new(WorldState::empty()));
            state = match patch_route_quest_evidence(base_state, basis.quest_evidence.clone()) {
                Ok(state) => Some(state),
                Err(_) => {
                    self.refuse(
                        to,
                        radius,
                        opts.allow_teleports,
                        request_id,
                        authority.as_ref(),
                        None,
                    );
                    return false;
                }
            };
            (basis.options, exclusions)
        } else {
            let empty = WorldState::empty();
            let route_state = state.as_deref().unwrap_or(&empty);
            match resolve_route_exclusions(world, from, to, route_state, exclusions) {
                Ok(exclusions) => {
                    let exclusions = (!exclusions.is_empty()).then(|| Arc::new(exclusions));
                    (
                        FindOptions {
                            zones: danger.zones(),
                            ..opts
                        },
                        exclusions,
                    )
                }
                Err(reason) => {
                    log_walk_arm(&self.name, || {
                        format!("queue_route refused {reason} dest={to:?} request_id={request_id}")
                    });
                    if let Some(authority) = authority.as_ref() {
                        self.refuse_native_with_detail(
                            authority.clone(),
                            Some(Arc::from(reason.as_str())),
                        );
                    } else {
                        self.publish_refusal(to, radius, opts.allow_teleports, request_id);
                    }
                    return false;
                }
            }
        };
        if let Some(authority) = authority.as_ref() {
            state = match state
                .map(|captured| patch_route_coin_reserve(captured, authority.route_coin_reserve()))
                .transpose()
            {
                Ok(state) => state,
                Err(_) => {
                    self.refuse_native(authority.clone());
                    return false;
                }
            };
        }
        let key = (
            to,
            radius,
            opts.allow_teleports,
            opts.allow_wilderness,
            opts.allow_bank_fetch,
            opts.zones,
        );
        {
            let mut navs = self.navs.lock().unwrap();
            let bot = navs.entry(self.name.clone()).or_default();
            if let Some(result) = self.gate_route(
                bot,
                RouteGate {
                    to,
                    radius,
                    key,
                    exclusions: &exclusions,
                    retarget,
                    request_id,
                    native: authority.as_ref(),
                    loc_id,
                    arrival,
                    compat_tile_intent,
                },
            ) {
                return result;
            }
        }
        let captured_input = request_admission
            .map(|admission| admission.input)
            .or_else(|| {
                snapshot.map(|snapshot| {
                    crate::admission::capture_excluding(
                        snapshot,
                        state.as_ref().is_some_and(|state| state.map_members),
                        self.navs
                            .lock()
                            .unwrap()
                            .get(&self.name)
                            .and_then(|bot| bot.condition.current().copied())
                            .as_ref(),
                        false,
                        self.world.as_deref(),
                        authority
                            .as_ref()
                            .and_then(|owner| owner.protected_items())
                            .unwrap_or(&[]),
                    )
                })
            });
        // Resolve live-scene geometry only after this request passes the
        // refusal/coalescing gates, but outside the process-wide nav mutex.
        // The second gate below closes the race with another arming thread.
        let live_geometry = if radius > 0 {
            snapshot.and_then(|snapshot| {
                loc_id.and_then(|id| capture_loc_geometry(snapshot, to, radius, id))
            })
        } else {
            None
        };
        let loc_geometry = (
            loc_id.is_some()
                && snapshot.is_some_and(|snapshot| {
                    api::query::SceneQuery::new(snapshot.scene(), None).contains(to)
                }),
            snapshot.is_some_and(|snapshot| {
                loc_id.is_some_and(|id| {
                    api::query::loc_approach::arrived_at(snapshot, from, to, radius, id).is_some()
                })
            }),
        );
        let allow_teleports = opts.allow_teleports;
        let allow_wilderness = opts.allow_wilderness;
        let allow_bank_fetch = opts.allow_bank_fetch;
        let (generation, displaced, displaced_kind) = {
            let mut navs = self.navs.lock().unwrap();
            let bot = navs.entry(self.name.clone()).or_default();
            if let Some(result) = self.gate_route(
                bot,
                RouteGate {
                    to,
                    radius,
                    key,
                    exclusions: &exclusions,
                    retarget,
                    request_id,
                    native: authority.as_ref(),
                    loc_id,
                    arrival,
                    compat_tile_intent,
                },
            ) {
                return result;
            }
            if let Some(ess) = bot.traveller.essence() {
                opts.essence = Some(ess);
            }
            let same_owner = bot
                .native_walk
                .as_ref()
                .zip(authority.as_ref())
                .is_some_and(|(old, new)| {
                    old.run() == new.run() && old.request_id() == new.request_id()
                })
                || (authority.is_none()
                    && bot.native_walk.is_none()
                    && bot.walk_request_id == request_id
                    && bot.requested_route == Some(key));
            // A walk with no request-built admission (compat, compiled and
            // watchdog walks) is admitted from its own danger decision.
            let mut admission = request_admission
                .or_else(|| {
                    same_owner
                        .then(|| bot.admission.as_deref().copied())
                        .flatten()
                })
                .unwrap_or_else(|| {
                    crate::admission::Admission::from_decision(
                        danger,
                        script::native::WalkAllow {
                            prayer: !bot.compat_v1,
                            food: !bot.compat_v1,
                            escape: !bot.compat_v1,
                        },
                        Default::default(),
                        0,
                        bot.compat_v1,
                    )
                });
            if let Some(mut input) = captured_input {
                input.poison = admission.input.poison;
                admission.input = input;
            }
            if !same_owner {
                bot.door_crossing = None;
                bot.track_door_crossing = false;
                bot.crossing_tracker = Default::default();
                bot.end_native_walk(script::native::WalkEnd::Cancelled);
                bot.route_basis = None;
                bot.assessment = None;
                bot.risk_refusal = None;
                bot.admission_pending = false;
            }
            if bot.bank_pick.walking(bot.route_generation) {
                bot.bank_pick.reset();
            }
            if bot
                .route_ticket
                .as_ref()
                .is_some_and(|owner| matches!(&owner.kind, RouteDemandKind::Walk { .. }))
            {
                bot.supersede_walk_route_work();
            }
            let displaced = bot.pending_route.take();
            let displaced_kind = displaced.as_ref().and_then(|demand| demand.kind());
            admission.input.set_off_debt(bot.walk_guard_off.is_some());
            admission.grants = opts.zones;
            admission.generation = bot.route_generation.wrapping_add(1);
            match bot.admission.as_deref_mut() {
                Some(pending) => *pending = admission,
                None => bot.admission = Some(Box::new(admission)),
            }
            if bot.bank_pick.walking(bot.route_generation) {
                bot.bank_pick.reset_for_route_replacement();
            }
            bot.route_generation = admission.generation;
            if authority.is_none() {
                if let Some(walk) = bot
                    .compat_walk
                    .as_mut()
                    .filter(|walk| walk.request_id == request_id && walk.outer.is_some())
                {
                    walk.generation = bot.route_generation;
                }
            }
            bot.manual_walk_cancelled_detail = false;
            bot.walk_request_id = request_id;
            bot.native_walk_blocked = None;
            bot.walk_outcome_detail = None;
            bot.requested_route = Some(key);
            bot.route_loc_id = loc_id;
            bot.route_arrival = arrival;
            bot.route_loc_geometry = loc_geometry;
            bot.requested_exclusions = exclusions.clone();
            bot.native_walk = authority.clone();
            bot.walk_protected_items = authority
                .as_ref()
                .and_then(|owner| owner.clone_protected_items());
            bot.native_walk_failure = None;
            bot.route_compat_tile_intent = compat_tile_intent;
            let request = ScriptRouteRequest {
                candidate_goals,
                generation: bot.route_generation,
                request_id,
                world: Arc::clone(world),
                from,
                to,
                radius,
                loc_id,
                arrival,
                opts,
                admission,
                state,
                prereq_catalog: bot
                    .quest_context
                    .as_ref()
                    .and_then(|context| context.prereq_catalog.clone()),
                compat_tile_intent,
                bank_origin: self.bank.origin,
                bank: self.bank.rows.clone(),
                live_geometry,
                exclusions,
                completion,
            };
            bot.pending_route = Some(Box::new(RouteDemand::Pending {
                request: Box::new(request),
                kind: RouteDemandKind::Walk { authority },
            }));
            (bot.route_generation, displaced, displaced_kind)
        };
        if let Some(displaced) = displaced {
            (*displaced).signal_completion();
        }
        if let Some(RouteDemandKind::Advisory {
            authority,
            evidence,
        }) = displaced_kind
        {
            if authority.live() {
                let mut navs = self
                    .navs
                    .lock()
                    .expect("navigation state mutex is not poisoned");
                if let Some(bot) = navs.get_mut(&self.name) {
                    if bot.advisory_request_id == authority.request_id().get() {
                        bot.assess_result = Some(Box::new((
                            authority.clone(),
                            advisory_refusal(
                                &authority,
                                evidence,
                                "Advisory route was superseded by a walk",
                            ),
                        )));
                    }
                }
            }
        }
        log_walk_arm(&self.name, || {
            format!(
                "queue_route admitted dest={to:?} r={radius} request_id={request_id} \
                 generation={generation} from={from:?} allow_teleports={} \
                 allow_wilderness={} allow_bank_fetch={}{}",
                allow_teleports,
                allow_wilderness,
                allow_bank_fetch,
                if world.graph.zones.is_none() {
                    " zones: unavailable (legacy grid pack)"
                } else {
                    ""
                }
            )
        });
        true
    }
}

/// Captured loc footprint input. The same scalar geometry/window are scanned
/// by selection without copying this scene-clipped collision-flag array.
#[derive(Debug)]
pub(crate) struct LocGeometryCapture {
    geometry: crate::walk_permissions::LocAccessGeometry,
    window: crate::walk_permissions::LocAccessWindow,
    flags: Vec<i32>,
}

/// Capture only the footprint's operable window, clipped to the live scene.
/// `None` preserves the legacy distinction between an unmodeled/off-scene loc
/// and a modeled loc with no legal stands.
fn capture_loc_geometry(
    snapshot: &GameSnapshot,
    to: WorldTile,
    radius: i32,
    loc_id: i32,
) -> Option<LocGeometryCapture> {
    let (geometry, window, scene) =
        crate::walk_permissions::route_loc_access_geometry(snapshot, to, loc_id, radius)?;
    let mut flags = Vec::new();
    flags.try_reserve_exact(window.len()).ok()?;
    for index in 0..window.len() {
        let flags_at = window
            .collision_index(index, scene.height)
            .and_then(|index| scene.collision_flags.get(index).copied())
            .unwrap_or(client::dash3d::CollisionFlag::SQ_BLOCKED);
        flags.push(flags_at);
    }
    Some(LocGeometryCapture {
        geometry,
        window,
        flags,
    })
}

impl LocGeometryCapture {
    fn candidate_at(&self, index: usize) -> Option<WorldTile> {
        let tile = self.window.tile_at(index)?;
        let flags = *self.flags.get(index)?;
        self.geometry.candidate_at(tile, flags)
    }
}
/// Bounded target construction for one admitted route job. It retains only
/// the candidate array; target ordering is an in-place cooperative heapsort.
struct RouteTargetCursor {
    mode: RouteTargetMode,
    index: usize,
    radius: Option<crate::walk_permissions::RouteRadiusGeometry>,
    targets: Vec<WorldTile>,
    sort: Option<RouteTargetSort>,
}

#[derive(Clone, Copy)]
enum RouteTargetMode {
    Exact,
    Geometry,
    Radius,
    Candidates,
}

impl RouteTargetCursor {
    fn shape(
        request: &ScriptRouteRequest,
    ) -> Result<
        (
            RouteTargetMode,
            usize,
            Option<crate::walk_permissions::RouteRadiusGeometry>,
        ),
        RouteJobError,
    > {
        if let Some(goals) = &request.candidate_goals {
            return Ok((RouteTargetMode::Candidates, goals.as_slice().len(), None));
        }
        if request.radius <= 0 {
            return Ok((RouteTargetMode::Exact, 1, None));
        }
        if let Some(geometry) = request.live_geometry.as_ref() {
            return Ok((RouteTargetMode::Geometry, geometry.flags.len(), None));
        }
        let radius = crate::walk_permissions::RouteRadiusGeometry::new(request.to, request.radius)
            .ok_or(RouteJobError::Budget)?;
        let capacity = radius
            .len()
            .checked_add(usize::from(
                request.compat_tile_intent
                    && request.loc_id.is_none()
                    && request.arrival != ArrivalKind::Area,
            ))
            .ok_or(RouteJobError::Budget)?;
        Ok((RouteTargetMode::Radius, capacity, Some(radius)))
    }

    fn capacity(request: &ScriptRouteRequest) -> Result<usize, RouteJobError> {
        Self::shape(request).map(|(_, capacity, _)| capacity)
    }

    fn new(request: &ScriptRouteRequest) -> Result<Self, RouteJobError> {
        let (mode, capacity, radius) = Self::shape(request)?;
        let mut targets = Vec::new();
        targets
            .try_reserve_exact(capacity)
            .map_err(|_| RouteJobError::Allocation)?;
        Ok(Self {
            mode,
            index: 0,
            radius,
            targets,
            sort: None,
        })
    }

    /// Advance one candidate or ordering unit. `true` means all candidates
    /// are ready for the optional arrival filter.
    fn advance(&mut self, request: &ScriptRouteRequest) -> bool {
        if let Some(sort) = self.sort.as_mut() {
            if sort.advance(&mut self.targets, request.from, request.to) {
                self.sort = None;
                return true;
            }
            return false;
        }
        match self.mode {
            RouteTargetMode::Candidates => {
                let goals = request
                    .candidate_goals
                    .as_ref()
                    .expect("candidate mode")
                    .as_slice();
                if let Some(&tile) = goals.get(self.index) {
                    if request.world.collision.standable(tile) {
                        self.targets.push(tile);
                    }
                }
                self.index += 1;
                self.index >= goals.len()
            }
            RouteTargetMode::Exact => {
                if self.index == 0 {
                    self.targets.push(request.to);
                    self.index = 1;
                }
                true
            }
            RouteTargetMode::Geometry => {
                let Some(geometry) = request.live_geometry.as_ref() else {
                    return true;
                };
                if let Some(tile) = geometry.candidate_at(self.index) {
                    self.targets.push(tile);
                }
                self.index += 1;
                self.index >= geometry.flags.len()
            }
            RouteTargetMode::Radius => {
                let Some(radius) = self.radius else {
                    return true;
                };
                if self.index >= radius.len() {
                    return true;
                }
                if let Some(tile) = radius.candidate_at(self.index) {
                    if request.world.collision.standable(tile) {
                        self.targets.push(tile);
                    }
                }
                self.index += 1;
                false
            }
        }
    }

    fn start_sort(&mut self) {
        if matches!(self.mode, RouteTargetMode::Radius) {
            self.sort = Some(RouteTargetSort::new(self.targets.len()));
        }
    }
}

/// Cooperative in-place max-heapsort. The route target key includes x/z, so
/// distinct grid candidates have a total order even though heapsort is not
/// stable.
struct RouteTargetSort {
    build_parent: usize,
    end: usize,
    sift: Option<(usize, usize)>,
    extracting: bool,
}

impl RouteTargetSort {
    fn new(len: usize) -> Self {
        Self {
            build_parent: len / 2,
            end: len,
            sift: None,
            extracting: false,
        }
    }

    fn advance(&mut self, targets: &mut [WorldTile], from: WorldTile, to: WorldTile) -> bool {
        let key = |tile: WorldTile| {
            (
                tile.x.abs_diff(from.x).max(tile.z.abs_diff(from.z)),
                tile.x.abs_diff(to.x).max(tile.z.abs_diff(to.z)),
                tile.x,
                tile.z,
            )
        };
        if targets.len() < 2 {
            return true;
        }
        if let Some((root, limit)) = self.sift {
            let left = root.saturating_mul(2).saturating_add(1);
            if left >= limit {
                self.sift = None;
                return false;
            }
            let right = left + 1;
            let largest = if right < limit && key(targets[right]) > key(targets[left]) {
                right
            } else {
                left
            };
            if key(targets[root]) < key(targets[largest]) {
                targets.swap(root, largest);
                self.sift = Some((largest, limit));
            } else {
                self.sift = None;
            }
            return false;
        }
        if !self.extracting {
            if self.build_parent != 0 {
                self.build_parent -= 1;
                self.sift = Some((self.build_parent, self.end));
                return false;
            }
            self.extracting = true;
        }
        if self.end <= 1 {
            return true;
        }
        self.end -= 1;
        targets.swap(0, self.end);
        self.sift = Some((0, self.end));
        false
    }
}

/// The compat target is a stable first goal, even when its normal radius key
/// would sort later. Both the search and the shift are cooperative.
struct RouteTargetPriority {
    target: WorldTile,
    scan: usize,
    found: Option<usize>,
    shift: Option<usize>,
    phase: RouteTargetPriorityPhase,
}

#[derive(Clone, Copy)]
enum RouteTargetPriorityPhase {
    Scan,
    ShiftExisting,
    ShiftInserted,
    Done,
}

impl RouteTargetPriority {
    fn new(request: &ScriptRouteRequest) -> Option<Self> {
        (request.compat_tile_intent
            && request.loc_id.is_none()
            && request.arrival != ArrivalKind::Area
            && request.radius > 0
            && request.world.collision.walkable(request.to)
            && request.world.collision.standable(request.to))
        .then_some(Self {
            target: request.to,
            scan: 0,
            found: None,
            shift: None,
            phase: RouteTargetPriorityPhase::Scan,
        })
    }

    fn advance(&mut self, targets: &mut Vec<WorldTile>) -> bool {
        match self.phase {
            RouteTargetPriorityPhase::Scan => {
                if let Some(&tile) = targets.get(self.scan) {
                    if tile == self.target {
                        self.found = Some(self.scan);
                        self.shift = Some(self.scan);
                        self.phase = RouteTargetPriorityPhase::ShiftExisting;
                    } else {
                        self.scan += 1;
                    }
                } else {
                    targets.push(self.target);
                    self.shift = Some(targets.len() - 1);
                    self.phase = RouteTargetPriorityPhase::ShiftInserted;
                }
                false
            }
            RouteTargetPriorityPhase::ShiftExisting => {
                let shift = self.shift.unwrap_or_default();
                if shift == 0 {
                    targets[0] = self.target;
                    self.phase = RouteTargetPriorityPhase::Done;
                    true
                } else {
                    targets[shift] = targets[shift - 1];
                    self.shift = Some(shift - 1);
                    false
                }
            }
            RouteTargetPriorityPhase::ShiftInserted => {
                let shift = self.shift.unwrap_or_default();
                if shift == 0 {
                    targets[0] = self.target;
                    self.phase = RouteTargetPriorityPhase::Done;
                    true
                } else {
                    targets[shift] = targets[shift - 1];
                    self.shift = Some(shift - 1);
                    false
                }
            }
            RouteTargetPriorityPhase::Done => true,
        }
    }
}

fn advisory_refusal(
    authority: &script::native::HostAuthority,
    evidence: api::quest_progress::EvidenceStamp,
    detail: &str,
) -> script::native::AssessReceipt {
    script::native::AssessReceipt {
        request_id: authority.request_id().get(),
        evidence,
        assessment: None,
        refusal: Some(script::native::WalkRefusal::NoRouteWithinBounds {
            tried: 0,
            last: None,
        }),
        detail: Some(Arc::from(format!(
            "{detail}; food exposure: walking hunt-range fallback"
        ))),
        route_ticks: 0,
        food_route: None,
    }
}

pub(crate) struct ScriptRouteRequest {
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) world: Arc<NavWorld>,
    pub(crate) from: WorldTile,
    pub(crate) to: WorldTile,
    pub(crate) candidate_goals: Option<script::native::WalkGoals>,
    pub(crate) radius: i32,
    pub(crate) loc_id: Option<i32>,
    pub(crate) arrival: ArrivalKind,
    pub(crate) opts: FindOptions,
    pub(crate) state: Option<Arc<WorldState>>,
    pub(crate) admission: crate::admission::Admission,
    pub(crate) prereq_catalog: Option<Arc<api::prereq_steps::PrereqCatalog>>,
    /// The arm's bank memory ([`ScriptWalkArm::bank`]), its origin beside
    /// its rows so the byte packs into this request's own padding.
    pub(crate) bank_origin: Origin,
    pub(crate) bank: Vec<(i32, i32)>,
    /// Explicit live-loc footprint input; stands are built after admission.
    pub(crate) live_geometry: Option<LocGeometryCapture>,
    /// Frozen request exclusions: every search keeps out of rects and carries
    /// the original wire entries across a resume for arm-time re-resolution.
    pub(crate) exclusions: Option<Arc<ScriptRouteExclusions>>,
    /// A compat tile walk prefers its requested walkable tile, then falls back
    /// to the ordinary in-radius endpoints if that route is unavailable.
    pub(crate) compat_tile_intent: bool,
    pub(crate) completion: RouteCompletion,
}

impl ScriptRouteRequest {
    fn avoid(&self) -> &[AvoidRect] {
        self.exclusions
            .as_deref()
            .map_or(&[][..], |exclusions| exclusions.avoid.as_slice())
    }
}
#[cfg(test)]
impl ScriptRouteRequest {
    /// Convert the completed production job to the test route view.
    fn project_route_job_outcome(
        outcome: RouteJobOutcome,
        opts: FindOptions,
        bank_avoid_copy: Vec<AvoidRect>,
        world: &NavWorld,
    ) -> RouteOutcome {
        match outcome {
            RouteJobOutcome::Route(route) => RouteOutcome::Routed(route.to_route(&world.graph)),
            RouteJobOutcome::Bank {
                steps,
                route,
                final_route,
            } => {
                let final_route = final_route.to_route(&world.graph);
                let route = route
                    .map(|route| route.to_route(&world.graph))
                    .unwrap_or_else(|| final_route.clone());
                RouteOutcome::BankSession {
                    pending: PendingBankFetch {
                        steps,
                        dest: final_route.dest,
                        opts,
                        final_route: RoutePath::legacy(Arc::new(final_route.clone())),
                        avoid: bank_avoid_copy,
                        progress: Default::default(),
                    },
                    route,
                }
            }
            RouteJobOutcome::NoPath => RouteOutcome::NoPath,
        }
    }

    fn route_test_identity(index: u64) -> WorkIdentity {
        WorkIdentity::new(
            RequestId::from_raw(RequestId::HOST_FIRST + index)
                .expect("test route identity is valid"),
            api::identity::ProcessIncarnation::from_start_nonce(
                std::num::NonZeroU64::new(1).expect("test incarnation is nonzero"),
            ),
            Scope::Slot(
                api::identity::SlotKey::from_incarnation(1)
                    .expect("test slot incarnation is valid"),
            ),
            None,
        )
        .expect("test route identity is valid")
    }

    fn drive_route_stage_for_test(worker: &mut RouteWorkJob) -> RouteStageResult {
        use api::identity::Deadline;
        use api::work::{MonotonicClock, SharedCancellation, SliceBudget, SystemClock};

        let clock = SystemClock;
        let cancellation = SharedCancellation::new();
        // Keep production's 64-unit yields, including in the real-pack
        // parity driver. Its finite 4M-settlement queries need more slices.
        for _ in 0..25_000_000 {
            let budget = SliceBudget::new(
                std::num::NonZeroU32::new(script::work_admission::WORK_UNITS_PER_SLICE)
                    .expect("slice budget is nonzero"),
                Deadline::after(clock.now(), script::work_admission::WORK_SLICE),
            );
            let mut context = StepContext::new(&clock, budget, &cancellation);
            match worker.step(&mut context) {
                StepOutcome::Yielded => {}
                StepOutcome::Completed(result) => return result,
                StepOutcome::Failed(error) => panic!("route stage failed: {error}"),
            }
        }
        panic!("route stage exceeded the bounded slice count");
    }

    fn drive_prepared_route_job_for_test(
        job: RouteJob,
        world: Arc<NavWorld>,
    ) -> (RouteJobOutput, Vec<WorldTile>, Arc<NavWorld>) {
        let mut next = Some(Box::new(job));
        for stage_index in 0..64u64 {
            let job = next.take().expect("the prior route stage continued");
            let mut worker = RouteWorkJob::new(job);
            match Self::drive_route_stage_for_test(&mut worker) {
                RouteStageResult::Continue(mut job) => {
                    assert!(job.search_cursor.is_none());
                    job.prepare_continuation()
                        .expect("test route continuation prepares");
                    job.identity = Some(Self::route_test_identity(stage_index + 1));
                    next = Some(job);
                }
                RouteStageResult::Complete(output) => {
                    let targets = worker
                        .job
                        .as_ref()
                        .expect("completed route worker retains its job")
                        .targets
                        .clone();
                    return (output, targets, world);
                }
            }
        }
        panic!("route job exceeded the bounded stage count");
    }

    fn drive_route_job_output_for_test(self) -> (RouteJobOutput, Vec<WorldTile>, Arc<NavWorld>) {
        self.drive_route_job_output_with_diagnostic_budget_for_test(DIAGNOSTIC_BUDGET)
    }

    fn drive_route_job_output_with_diagnostic_budget_for_test(
        self,
        diagnostic_budget: usize,
    ) -> (RouteJobOutput, Vec<WorldTile>, Arc<NavWorld>) {
        let world = Arc::clone(&self.world);
        let mut job = RouteJob::prepare(
            "route-rule-test",
            Box::new(self),
            RouteDemandKind::Walk { authority: None },
        )
        .expect("test route request prepares");
        job.diagnostic_budget = diagnostic_budget;
        job.identity = Some(Self::route_test_identity(0));
        Self::drive_prepared_route_job_for_test(job, world)
    }

    /// Drive this request through the cooperative route jobs used by the production worker.
    /// Keep Admission unchanged because its policy can change production search options.
    pub(crate) fn drive_route_job_for_test(self) -> (RouteOutcome, Vec<WorldTile>) {
        let (output, targets, world) = Self::drive_route_job_output_for_test(self);
        let RouteJobOutput {
            outcome,
            opts,
            bank_avoid_copy,
            ..
        } = output;
        (
            Self::project_route_job_outcome(outcome, opts, bank_avoid_copy, &world),
            targets,
        )
    }
}
impl NavBot {
    /// Arm request-scoped door-crossing observation after a compat route queues.
    pub(crate) fn arm_door_crossing(&mut self, request_id: u64, enabled: bool) {
        if self.walk_request_id == request_id {
            self.track_door_crossing = enabled && request_id != 0;
        }
    }

    /// Whether the installed route still belongs to the opted-in walk.
    pub(crate) fn tracks_door_crossing(&self) -> bool {
        self.track_door_crossing
            && self.route_request_id != 0
            && self.route_request_id == self.walk_request_id
            && self.native_walk.is_none()
    }

    /// Retain policy only after the host accepted this exact Load request.
    pub(crate) fn retain_compat_walk(
        &mut self,
        request_id: u64,
        mut options: script::native::WalkOptions,
        prereq_allow: script::native::PrereqAllow,
    ) -> bool {
        let Some(context) = self.quest_context.as_ref() else {
            return false;
        };
        let Some(key) = self.requested_route else {
            return false;
        };
        if request_id == 0 || request_id != self.walk_request_id || self.native_walk.is_some() {
            return false;
        }
        if let Some(live) = self.compat_walk.as_ref() {
            return live.request_id == request_id && live.run == context.stamp.run;
        }
        let Ok(radius) = u16::try_from(key.1) else {
            return false;
        };
        let Some(admission) = self.admission.as_deref() else {
            return false;
        };
        options.allow_teleports = script::native::WalkBit::from(Some(key.2));
        options.allow_wilderness = script::native::WalkBit::from(Some(key.3));
        // Only a permission is carried: any all-zone grant (the override or a
        // request) is `Allow`, and the decision re-derives which one it was.
        options.allow_danger_zones = if admission.grants != ZoneExempt::NONE {
            script::native::WalkBit::Allow
        } else {
            script::native::WalkBit::Inherit
        };
        let exclusions = self.requested_exclusions.clone();
        let (avoid, cross) = exclusions.as_ref().map_or_else(
            || (Box::default(), Box::default()),
            |exclusions| {
                (
                    exclusions
                        .avoid_wire
                        .iter()
                        .filter_map(|entry| match entry {
                            script::interact::InspectAvoidWire::Catalog(name) => {
                                Some(Arc::<str>::from(name.as_str()))
                            }
                            _ => None,
                        })
                        .collect(),
                    exclusions.cross.clone().into_boxed_slice(),
                )
            },
        );
        self.compat_walk = Some(Box::new(CompatWalk {
            run: context.stamp.run,
            request_id,
            generation: self.route_generation,
            key,
            exclusions,
            outer: Some(script::native::OuterWalk {
                identity: script::native::OuterIdentity::Compat { request_id },
                target: key.0,
                radius,
                arrival: self.route_arrival,
                avoid,
                cross,
                options,
                allow_bank_fetch: key.4,
                prereq_allow,
            }),
        }));
        true
    }

    pub(crate) fn compat_walk_request_id(&self) -> Option<u64> {
        self.compat_walk.as_ref().map(|walk| walk.request_id)
    }

    pub(crate) fn compat_walk_run(&self) -> Option<api::selected::RunKey> {
        self.compat_walk.as_ref().map(|walk| walk.run)
    }

    pub(crate) fn compat_walk_context_current(&self) -> bool {
        self.compat_walk.as_ref().is_some_and(|walk| {
            self.quest_context
                .as_ref()
                .is_some_and(|context| context.stamp.run == walk.run)
        })
    }

    pub(crate) fn compat_walk_direct_terminal(&self) -> bool {
        self.compat_walk.as_ref().is_some_and(|walk| {
            walk.outer.is_some()
                && self.walk_outcome_seq != 0
                && walk.generation == self.walk_outcome_generation
                && walk.request_id == self.walk_outcome_request_id
        })
    }

    fn compat_walk_native_policy(
        &self,
        run: api::selected::RunKey,
    ) -> Option<(FindOptions, Option<Arc<ScriptRouteExclusions>>)> {
        let walk = self.compat_walk.as_ref()?;
        if walk.run != run || walk.outer.is_some() || !self.compat_walk_context_current() {
            return None;
        }
        Some((
            FindOptions {
                allow_teleports: walk.key.2,
                allow_wilderness: walk.key.3,
                allow_bank_fetch: walk.key.4,
                zones: walk.key.5,
                ..Default::default()
            },
            walk.exclusions.clone(),
        ))
    }

    pub(crate) fn compat_walk_is_following(
        &self,
        request_id: u64,
        key: (WorldTile, i32, bool, bool, bool),
        exclusions: &ScriptRouteExclusions,
    ) -> bool {
        let same_exclusions = |original: Option<&ScriptRouteExclusions>| {
            original.map_or_else(
                || exclusions.is_empty(),
                |original| {
                    original.avoid_wire == exclusions.avoid_wire
                        && original.cross == exclusions.cross
                },
            )
        };
        if let Some(walk) = self.compat_walk.as_ref() {
            return self.compat_walk_context_current()
                && walk.request_id == request_id
                && (walk.key.0, walk.key.1, walk.key.2, walk.key.3, walk.key.4) == key
                && same_exclusions(walk.exclusions.as_deref());
        }
        self.native_walk.is_none()
            && self.walk_request_id == request_id
            && self.requested_route.is_some_and(|original| {
                (original.0, original.1, original.2, original.3, original.4) == key
            })
            && same_exclusions(self.requested_exclusions.as_deref())
            && (self.has_route() || self.route_work_pending())
    }

    pub(crate) fn retire_compat_walk(&mut self, request_id: u64) -> bool {
        if self.compat_walk_request_id() != Some(request_id) {
            return false;
        }
        self.compat_walk = None;
        true
    }

    pub(crate) fn compat_walk_refusal(
        &self,
    ) -> Option<&Arc<api::prereq_knowledge::RefusalObservation>> {
        let walk = self.compat_walk.as_ref()?;
        if walk.outer.is_none()
            || walk.generation != self.walk_outcome_generation
            || walk.request_id != self.walk_outcome_request_id
        {
            return None;
        }
        match self.native_walk_failure.as_ref()? {
            (request, script::native::WalkEnd::GateRefused(observation))
                if *request == walk.request_id =>
            {
                Some(observation)
            }
            _ => None,
        }
    }

    /// The observation must be recorded before this ownership transfer.
    pub(crate) fn take_compat_walk_handover(
        &mut self,
        here: WorldTile,
    ) -> Option<script::native::WalkHandover> {
        if !self.compat_walk_context_current() {
            return None;
        }
        let walk = self.compat_walk.as_mut()?;
        if walk.generation != self.walk_outcome_generation
            || walk.request_id != self.walk_outcome_request_id
        {
            return None;
        }
        let (request, failure) = self.native_walk_failure.as_ref()?;
        if *request != walk.request_id {
            return None;
        }
        let entry = match failure {
            script::native::WalkEnd::NeedsStep(gates) => {
                script::native::HandoverEntry::NeedsStep(Arc::clone(gates))
            }
            script::native::WalkEnd::GateRefused(observation)
                if observation.fact.observed.run == walk.run =>
            {
                script::native::HandoverEntry::GateRefused(Arc::clone(observation))
            }
            _ => return None,
        };
        let outer = walk.outer.take()?;
        super::script_walk::owe_walk_guard_off(self);
        self.route_generation = self.route_generation.wrapping_add(1);
        self.route_ticket = None;
        self.pending_route = None;
        self.clear_route();
        self.traveller.clear();
        self.bank_fetch = None;
        self.requested_route = None;
        self.route_quest_evidence = None;
        self.walk_request_id = 0;
        self.native_walk_failure = None;
        self.clear_walk_outcome();
        Some(script::native::WalkHandover { outer, entry, here })
    }

    pub(crate) fn compat_walk_handed_over(&self) -> bool {
        self.compat_walk
            .as_ref()
            .is_some_and(|walk| walk.outer.is_none())
    }

    /// Publish the wrapper's one logical terminal, never an inner native ID.
    pub(crate) fn complete_compat_walk(
        &mut self,
        request_id: u64,
        end: script::native::WalkEnd,
        detail: Option<Arc<str>>,
    ) -> bool {
        if self.compat_walk_request_id() != Some(request_id) {
            return false;
        }
        let walk = self.compat_walk.take().expect("matched compatibility walk");
        super::script_walk::owe_walk_guard_off(self);
        self.route_generation = self.route_generation.wrapping_add(1);
        self.route_ticket = None;
        self.pending_route = None;
        self.clear_route();
        self.traveller.clear();
        self.bank_fetch = None;
        self.requested_route = None;
        self.native_walk = None;
        self.route_dialogue_prefer = None;
        self.native_walk_failure = None;
        self.route_quest_evidence = None;
        self.walk_request_id = 0;
        let (target, radius, teleports, ..) = walk.key;
        let blocked = matches!(
            &end,
            script::native::WalkEnd::Stalled(stall)
                if stall.why == script::native::WalkStallReason::EndBlocked
        );
        if blocked
            || matches!(
                &end,
                script::native::WalkEnd::Arrived | script::native::WalkEnd::RouteEnded
            )
        {
            self.note_route_end(
                self.route_generation,
                request_id,
                EndedRoute {
                    to: target,
                    radius,
                    allow_teleports: teleports,
                },
                blocked,
            );
        } else {
            self.note_failure(self.route_generation, request_id, target, radius, teleports);
        }
        if end == script::native::WalkEnd::UserInput {
            self.walk_outcome_cancel_reason = script::native::WalkCancelReason::UserInput;
        }
        self.walk_outcome_detail = detail;
        true
    }

    pub(crate) fn has_route(&self) -> bool {
        self.route.is_some() || self.compact_route.is_some()
    }

    /// Whether the slot has route or advisory work that needs a pump turn.
    pub(crate) fn route_work_pending(&self) -> bool {
        self.route_ticket.is_some() || self.pending_route.is_some()
    }

    /// Host walking work still in progress: a route being followed (legacy
    /// or compact), route work waiting for a pump turn or a worker, a bank
    /// fetch, or a carried walk. A registered native walk owner is not part
    /// of it, because the owner stays live after its route arrives.
    pub(crate) fn walk_work_live(&self) -> bool {
        self.has_route()
            || self.route_work_pending()
            || self.bank_fetch.is_some()
            || self.carried_walk.is_some()
    }

    /// Abandon the walk's own route work (its accepted ticket and its queued
    /// demand) when bank work takes over the nav entry or the walk is revoked
    /// or ended. Advisory work has its own owner and is never the walk's: a
    /// live advisory and its result stay, and only an advisory whose owner is
    /// already revoked is dropped, without a receipt, since nobody awaits it.
    pub(crate) fn supersede_walk_route_work(&mut self) {
        if self
            .route_ticket
            .as_ref()
            .is_some_and(|owner| owner.kind.walk_cleanup_discards())
        {
            if let Some(mut owner) = self.route_ticket.take() {
                owner.abandon(Cancellation::Superseded);
            }
        }
        if self
            .pending_route
            .as_ref()
            .and_then(|demand| demand.kind())
            .is_none_or(|kind| kind.walk_cleanup_discards())
        {
            self.pending_route = None;
        }
        log_walk_arm_bot(|| {
            format!(
                "walk-cleanup kept_advisory_ticket={} kept_advisory_pending={} assess_result={:?} advisory_request_id={}",
                self.route_ticket.is_some(),
                self.pending_route.is_some(),
                self.assess_result
                    .as_ref()
                    .map(|result| result.1.request_id),
                self.advisory_request_id
            )
        });
    }

    /// The host ends all advisory route work of the slot (a pause, a relog or
    /// the end of the run). Work whose owner is still live gets exactly one
    /// correlated refusal receipt; work whose owner is revoked is dropped
    /// without one. The caller must not clear `assess_result` afterwards.
    pub(crate) fn cancel_advisory_route_work(&mut self, detail: &str) {
        let from_ticket = if self
            .route_ticket
            .as_ref()
            .is_some_and(|owner| matches!(owner.kind, RouteDemandKind::Advisory { .. }))
        {
            self.route_ticket.take().map(|mut owner| {
                owner.abandon(Cancellation::ScopeInvalidated);
                owner.kind.clone()
            })
        } else {
            None
        };
        let from_pending = if self
            .pending_route
            .as_ref()
            .and_then(|demand| demand.kind())
            .is_some_and(|kind| matches!(kind, RouteDemandKind::Advisory { .. }))
        {
            self.pending_route.take().and_then(|demand| {
                let kind = demand.kind();
                (*demand).signal_completion();
                kind
            })
        } else {
            None
        };
        // At most one advisory is current: the one the slot last queued.
        for kind in [from_ticket, from_pending].into_iter().flatten() {
            if let RouteDemandKind::Advisory {
                authority,
                evidence,
            } = kind
            {
                if authority.live() && self.advisory_request_id == authority.request_id().get() {
                    self.assess_result = Some(Box::new((
                        authority.clone(),
                        advisory_refusal(&authority, evidence, detail),
                    )));
                }
            }
        }
    }

    /// Native request IDs belong to their run, within the bound compiled slot.
    fn route_work_scope(&self, kind: &RouteDemandKind) -> Option<Scope> {
        let slot_scope = self
            .work_scope
            .filter(|scope| matches!(scope, Scope::Slot(_)))?;
        let scope = match kind {
            RouteDemandKind::Walk {
                authority: Some(authority),
            }
            | RouteDemandKind::Advisory { authority, .. } => Scope::Run(authority.run()),
            RouteDemandKind::Walk { authority: None } => slot_scope,
        };
        slot_scope.contains(&scope).then_some(scope)
    }
    pub(crate) fn route_destination(&self) -> Option<WorldTile> {
        self.compact_route
            .as_ref()
            .map(RoutePath::destination)
            .or_else(|| self.route.as_ref().map(|route| route.dest))
    }

    pub(crate) fn route_path_for_follow(&self) -> Option<RoutePath> {
        self.compact_route.clone().or_else(|| {
            self.route
                .as_ref()
                .map(|route| RoutePath::legacy(Arc::clone(route)))
        })
    }

    pub(crate) fn install_route_path(&mut self, route: RoutePath) {
        self.poison_hold = None;
        match route {
            RoutePath::Legacy(route) => {
                self.route = Some(route);
                self.compact_route = None;
            }
            compact @ RoutePath::Compact { .. } => {
                self.route = None;
                self.compact_route = Some(compact);
            }
        }
    }

    pub(crate) fn publish_compact_route(
        &mut self,
        generation: u64,
        request_id: u64,
        identity: WorkIdentity,
        revision: InputRevision,
        allow_teleports: bool,
        handover: CompactRouteHandover,
    ) -> bool {
        let CompactRouteHandover {
            route,
            pending,
            custody,
            quest_evidence,
        } = handover;
        let Some(plan) = route.plan() else {
            return false;
        };
        if self.route_generation != generation
            || self.walk_request_id != request_id
            || plan.identity() != identity
            || plan.revision() != revision
        {
            return false;
        }
        self.traveller.clear();
        self.install_route_path(route);
        self.route_result_custody = Some(custody);
        self.map_route_generation = crate::walk_map::next_map_route_generation();
        self.route_request_id = request_id;
        self.bank_fetch = pending;
        self.allow_teleports = allow_teleports;
        self.route_quest_evidence = quest_evidence;
        true
    }

    pub(crate) fn publish_compact_route_failure(
        &mut self,
        generation: u64,
        request_id: u64,
        detail: Option<Arc<str>>,
        missing: Vec<MissingCarry>,
        native_failure: Option<script::native::WalkEnd>,
        blocked: Box<[ZoneKey]>,
    ) {
        if self.route_generation != generation || self.walk_request_id != request_id {
            return;
        }
        if let Some((to, radius, allow_teleports, ..)) = self.requested_route {
            if self.armed_outcome_may_publish(request_id) {
                if matches!(
                    native_failure.as_ref(),
                    Some(script::native::WalkEnd::NoPath)
                ) {
                    self.note_no_path(generation, request_id, to, radius, allow_teleports);
                } else {
                    self.note_failure(generation, request_id, to, radius, allow_teleports);
                }
            }
        }
        self.note_missing_carry(generation, request_id, missing);
        if self.walk_outcome_generation == generation && self.walk_outcome_request_id == request_id
        {
            let native_refused = matches!(
                native_failure.as_ref(),
                Some(script::native::WalkEnd::Refused)
            );
            self.native_walk_failure = native_failure.map(|end| (request_id, end));
            self.walk_outcome_detail = detail;
            self.native_walk_blocked = if native_refused {
                (!blocked.is_empty()).then(|| (request_id, Arc::<[ZoneKey]>::from(blocked)))
            } else {
                None
            };
        }
        self.requested_route = None;
    }
    pub(crate) fn route_projection(&self) -> Option<crate::walk_map::RouteProjectionPath<'_>> {
        self.compact_route
            .as_ref()
            .map(RoutePath::projection)
            .or_else(|| {
                self.route
                    .as_deref()
                    .map(crate::walk_map::RouteProjectionPath::Legacy)
            })
    }

    pub(crate) fn clear_route(&mut self) {
        self.route = None;
        self.compact_route = None;
        self.poison_hold = None;
    }

    /// A plain increment from 1. It never wraps in practice: see the 63-bit
    /// lifetime note at `script::native::ledger::ObservedWalkOutcome`.
    fn bump_walk_outcome_seq(&mut self) {
        self.manual_walk_cancelled_detail = false;
        self.walk_outcome_seq += 1;
    }

    pub(crate) fn ordinary_movement_owned(&self, tick: u16) -> bool {
        self.compat_walk_handed_over()
            || self.native_walk.as_ref().is_some_and(|owner| owner.live())
            || self.has_route()
            || self.bank_fetch.is_some()
            || self.slot_escape().is_some()
            || self
                .walk_guard_off
                .as_ref()
                .is_some_and(|off| off.blocks_nav(tick))
            || self.combat_prayer_off.is_some()
    }

    pub(crate) fn slot_escape(&self) -> Option<script::combat::guard::Escape> {
        self.admission
            .as_deref()
            .and_then(|admission| admission.escape)
            .filter(|escape| crate::admission::escape_live(*escape))
            .or_else(|| {
                self.manual_arm
                    .as_ref()?
                    .upgrade()?
                    .lock()
                    .ok()?
                    .admission
                    .as_deref()?
                    .escape
                    .filter(|escape| crate::admission::escape_live(*escape))
            })
    }

    /// End the native walk this bot follows: its still-live owner gets `end`
    /// on the next observation; a revoked owner is owed nothing.
    pub(crate) fn end_native_walk(&mut self, end: script::native::WalkEnd) {
        super::script_walk::owe_walk_guard_off(self);
        self.route_dialogue_prefer = None;
        if let Some(owner) = self.native_walk.take() {
            self.native_walk_failure = None;
            self.walk_outcome_detail = None;
            if owner.live() {
                self.native_end_risk = Some(Box::new(NativeEndRisk {
                    assessment: self.assessment.clone(),
                    refusal: self
                        .risk_refusal
                        .as_deref()
                        .filter(|(request, _)| *request == owner.request_id().get())
                        .map(|(_, refusal)| refusal.clone()),
                    escape: self
                        .admission
                        .as_deref()
                        .and_then(|admission| admission.escape),
                    blocked: self
                        .native_walk_blocked
                        .as_ref()
                        .filter(|(request, _)| *request == owner.request_id().get())
                        .map(|(_, keys)| Arc::clone(keys)),
                }));
                self.native_end = Some((owner, end));
            }
            self.native_walk_blocked = None;
        }
    }

    /// A native walk the host refused to arm: nothing was routed for it.
    pub(crate) fn refuse_native_with_detail(
        &mut self,
        owner: script::native::HostAuthority,
        detail: Option<Arc<str>>,
    ) {
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        if owner.live() {
            let request_id = owner.request_id().get();
            self.native_end_risk = None;
            self.native_end = Some((owner, script::native::WalkEnd::Refused));
            if self
                .native_end
                .as_ref()
                .is_some_and(|(owner, _)| owner.request_id().get() == request_id)
            {
                self.walk_outcome_request_id = request_id;
                self.walk_outcome_detail = detail;
            }
        }
    }

    /// The terminal a follow failure owes a native walk beyond `Failed`: a
    /// host send refusal is `Refused`, an unworkable leg is `Blocked`, and a
    /// crossing whose quest evidence was unproven at send time names the
    /// gates to acquire, or blocks honestly when evidence disproves them.
    pub(crate) fn note_native_follow_failure(&mut self, outcome: &nav_executor::TravelOutcome) {
        if self.walk_request_id == 0
            || self.route_request_id != self.walk_request_id
            || self.walk_outcome_request_id != self.walk_request_id
            || self.walk_outcome_generation != self.route_generation
        {
            return;
        }
        use api::selected::Truth;
        let end = match outcome {
            nav_executor::TravelOutcome::Stalled {
                at,
                aiming,
                why,
                tries,
                ..
            } => Some(script::native::WalkEnd::Stalled(Arc::new(
                script::native::WalkStall {
                    at: *at,
                    aiming: *aiming,
                    why: match why {
                        nav_executor::HopFailure::Expired => {
                            script::native::WalkStallReason::Expired
                        }
                        nav_executor::HopFailure::Dropped => {
                            script::native::WalkStallReason::Dropped
                        }
                        nav_executor::HopFailure::EndBlocked => {
                            script::native::WalkStallReason::EndBlocked
                        }
                    },
                    tries: *tries,
                },
            ))),
            nav_executor::TravelOutcome::Relocated { from, at } => Some(
                script::native::WalkEnd::Relocated(Arc::new(script::native::WalkRelocation {
                    from: *from,
                    at: *at,
                })),
            ),
            nav_executor::TravelOutcome::Refused { .. } => Some(script::native::WalkEnd::Refused),
            nav_executor::TravelOutcome::Blocked { .. }
            | nav_executor::TravelOutcome::EntranceRefused { .. } => {
                Some(script::native::WalkEnd::Blocked)
            }
            nav_executor::TravelOutcome::GateRefused {
                leg,
                crossing,
                gates,
                matched,
                ..
            } => {
                let observation = self.route_path_for_follow().and_then(|path| {
                    path.prereq_content().and_then(|content| {
                        content.refusal_observation(*leg, *crossing, gates, *matched)
                    })
                });
                Some(observation.map_or(
                    script::native::WalkEnd::Blocked,
                    script::native::WalkEnd::GateRefused,
                ))
            }
            nav_executor::TravelOutcome::EvidenceUnproven {
                verdict: Truth::Unknown,
                unresolved,
                ..
            } => Some(script::native::WalkEnd::NeedsEvidence(Arc::clone(
                unresolved,
            ))),
            nav_executor::TravelOutcome::EvidenceUnproven { .. } => {
                Some(script::native::WalkEnd::Blocked)
            }
            _ => None,
        };
        self.native_walk_failure = end.map(|end| (self.walk_request_id, end));
        if self
            .native_walk
            .as_ref()
            .is_some_and(|owner| owner.live() && owner.request_id().get() == self.walk_request_id)
        {
            self.walk_outcome_detail = match outcome {
                // The typed stall keeps its fields in the receipt. An agility
                // crossing that was refused names that refusal in the detail,
                // which the receipt prefers to the stall's own text.
                nav_executor::TravelOutcome::Stalled {
                    at,
                    aiming,
                    why,
                    tries,
                    last_refusal: Some(refusal),
                } => Some(Arc::from(format!(
                    "walk stalled ({why:?}) at {at:?}, aiming at {aiming:?}, tries: {tries}, \
                     last refusal: {refusal}"
                ))),
                nav_executor::TravelOutcome::Stalled { .. }
                | nav_executor::TravelOutcome::Relocated { .. } => None,
                _ => Some(Arc::from(format!("native follow failed: {outcome:?}"))),
            };
        }
    }

    /// Older armed-route results may publish only after the current wait
    /// refusal has been copied into a snapshot, or when they *are* that wait.
    pub(super) fn armed_outcome_may_publish(&self, request_id: u64) -> bool {
        self.walk_live_refusal_id == 0 || request_id == self.walk_live_refusal_id
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// A snapshot carrying outcome `posted_seq` reached the isolate. The
    /// live refusal guard is released only when that was the latest
    /// published outcome; a newer one stays guarded until it is posted.
    pub(crate) fn mark_walk_outcome_posted(&mut self, posted_seq: u64) {
        if self.walk_outcome_seq == posted_seq {
            self.walk_live_refusal_id = 0;
            // The final crossing can arrive on the same tick as the terminal
            // outcome. Keep it until the matching snapshot is accepted.
            if self
                .door_crossing
                .as_ref()
                .is_some_and(|(request_id, _)| *request_id == self.walk_outcome_request_id)
            {
                self.door_crossing = None;
            }
            if self.native_walk.is_none() {
                self.native_walk_blocked = None;
                self.walk_outcome_detail = None;
            }
        }
    }
    pub(crate) fn note_failure(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
    ) {
        self.note_failure_kind(generation, request_id, to, radius, allow_teleports, false);
    }

    /// Publish a failure whose route search proved NoPath.
    pub(crate) fn note_no_path(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
    ) {
        self.note_failure_kind(generation, request_id, to, radius, allow_teleports, true);
    }

    fn note_failure_kind(
        &mut self,
        generation: u64,
        request_id: u64,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        no_path: bool,
    ) {
        if request_id == 0 && self.walk_live_refusal_id != 0 {
            log_walk_arm_bot(|| {
                format!(
                    "note_failure skipped legacy-id dest={to:?} r={radius} request_id={request_id} \
                     live_refusal_id={}",
                    self.walk_live_refusal_id
                )
            });
            return;
        }
        log_walk_arm_bot(|| {
            format!(
                "note_failure generation={generation} walk_request_id={} request_id={request_id} \
                 dest={to:?} r={radius} allow_teleports={allow_teleports} seq={}",
                self.walk_request_id,
                self.walk_outcome_seq.wrapping_add(1)
            )
        });
        self.bump_walk_outcome_seq();
        self.walk_outcome_generation = generation;
        self.walk_outcome_request_id = request_id;
        self.walk_outcome_failed = true;
        self.walk_outcome_blocked = false;
        self.walk_outcome_no_path = no_path;
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        self.walk_outcome_x = to.x;
        self.walk_outcome_z = to.z;
        self.walk_outcome_level = to.level;
        self.walk_outcome_radius = radius;
        self.walk_outcome_allow_teleports = allow_teleports;
        // A failure raised here names no short: only the strict find's own
        // diagnosis attaches a shopping list, and it lands after this.
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        self.walk_missing_carry.clear();
        if request_id != 0 && request_id != self.walk_request_id {
            self.walk_live_refusal_id = request_id;
        } else {
            self.walk_live_refusal_id = 0;
        }
    }

    /// The armed walk's route reached its end: publish a settled, not
    /// failed, outcome for `request_id` (frozen `'closest'`,
    /// `WalkExecutor.ts:316-325`, or `'blocked'` when the follow ended next
    /// to a refused last tile, `WalkExecutor.ts:1092-1094`). The matching
    /// isolate wait settles true.
    pub(super) fn note_route_end(
        &mut self,
        generation: u64,
        request_id: u64,
        ended: EndedRoute,
        blocked: bool,
    ) {
        let EndedRoute {
            to,
            radius,
            allow_teleports,
        } = ended;
        log_walk_arm_bot(|| {
            format!(
                "note_route_end generation={generation} request_id={request_id} dest={to:?} \
                 r={radius} seq={}",
                self.walk_outcome_seq.wrapping_add(1)
            )
        });
        self.bump_walk_outcome_seq();
        self.walk_outcome_generation = generation;
        self.walk_outcome_request_id = request_id;
        self.walk_outcome_failed = false;
        self.walk_outcome_blocked = blocked;
        self.walk_outcome_no_path = false;
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        self.walk_outcome_x = to.x;
        self.walk_outcome_z = to.z;
        self.walk_outcome_level = to.level;
        self.walk_outcome_radius = radius;
        self.walk_outcome_allow_teleports = allow_teleports;
        self.native_walk_blocked = None;
        // The request arm clears stale detail. Keep this route's host detail
        // for its correlated terminal receipt.
        self.walk_missing_carry.clear();
        self.walk_live_refusal_id = 0;
    }

    pub(crate) fn clear_walk_outcome(&mut self) {
        // AbortWalk is a release of the current operation, not a script-run
        // boundary. Preserve its published UserInput terminal until an
        // isolate observes it.
        if self.walk_outcome_cancel_reason == script::native::WalkCancelReason::UserInput {
            return;
        }
        self.reset_walk_outcome();
    }

    fn reset_walk_outcome(&mut self) {
        self.bump_walk_outcome_seq();
        self.walk_outcome_failed = false;
        self.walk_outcome_blocked = false;
        self.walk_outcome_no_path = false;
        self.walk_outcome_generation = self.route_generation;
        self.walk_outcome_request_id = 0;
        self.walk_outcome_x = 0;
        self.walk_outcome_z = 0;
        self.walk_outcome_level = 0;
        self.walk_outcome_radius = 0;
        self.route_compat_tile_intent = false;
        self.walk_outcome_allow_teleports = false;
        self.native_walk_blocked = None;
        self.walk_outcome_detail = None;
        self.walk_live_refusal_id = 0;
        self.walk_outcome_cancel_reason = script::native::WalkCancelReason::None;
        // The family posts a present empty vector: a routed outcome names no
        // short, and the clear is never omitted.
        self.walk_missing_carry.clear();
    }

    pub(crate) fn walking_decision_is_current(&self, observed_seq: u64) -> bool {
        observed_seq >= self.manual_takeover_watermark
    }

    /// The cancel reason a compiled card observes for the latest walk
    /// outcome. A manual takeover always moves the sequence, but it publishes
    /// `UserInput` only for a correlated request (`cancel_for_manual_input`);
    /// the takeover of a walk that already arrived leaves the posted reason
    /// `None`. Its own outcome is still the watermark, so the compiled side
    /// reads `UserInput` for it. The posted Load reason is unchanged.
    pub(crate) fn compiled_walk_cancel_reason(&self) -> script::native::WalkCancelReason {
        let takeover_outcome = self.manual_takeover_watermark != 0
            && self.walk_outcome_seq == self.manual_takeover_watermark;
        if takeover_outcome
            || self.walk_outcome_cancel_reason == script::native::WalkCancelReason::UserInput
        {
            script::native::WalkCancelReason::UserInput
        } else {
            script::native::WalkCancelReason::None
        }
    }

    /// Cancel active follow/work without sending anything over the human move.
    /// Route generation fences every late route and bank completion.
    pub(crate) fn cancel_for_manual_input(&mut self) {
        let current = self
            .requested_route
            // A live outer family may outlast an already-settled route leg.
            .filter(|_| {
                self.walk_request_id != 0 && self.walk_outcome_request_id != self.walk_request_id
            })
            .map(|(to, radius, teleports, _, _, _)| {
                (
                    self.walk_request_id,
                    to,
                    radius,
                    teleports,
                    self.route_generation,
                )
            });
        let carried = self.carried_walk.as_deref().and_then(|walk| {
            let (request_id, to, radius, allow_teleports) = match &walk.request {
                script::interact::InteractReq::Walk {
                    x,
                    z,
                    level,
                    allow_teleports,
                    request_id,
                    ..
                } => (
                    *request_id,
                    WorldTile {
                        x: *x,
                        z: *z,
                        level: *level,
                    },
                    0,
                    *allow_teleports,
                ),
                script::interact::InteractReq::WalkNear {
                    x,
                    z,
                    level,
                    radius,
                    allow_teleports,
                    request_id,
                    ..
                } => (
                    *request_id,
                    WorldTile {
                        x: *x,
                        z: *z,
                        level: *level,
                    },
                    *radius,
                    *allow_teleports,
                ),
                _ => return None,
            };
            Some((
                request_id,
                to,
                radius,
                allow_teleports,
                walk.route_generation,
            ))
        });
        let identity = current.or(carried);
        let native_owner = self.native_walk.is_some();
        super::script_walk::abort_walk_on_bot_with_end(self, script::native::WalkEnd::UserInput);
        // Route-less walking families still advance the dispatch fence, but
        // cannot manufacture a correlated receipt for legacy request id zero.
        self.bump_walk_outcome_seq();
        self.manual_takeover_watermark = self.walk_outcome_seq;
        if let Some((request_id, to, radius, teleports, generation)) =
            identity.filter(|(request_id, ..)| *request_id != 0)
        {
            self.walk_outcome_generation = generation;
            self.walk_outcome_request_id = request_id;
            self.walk_outcome_failed = true;
            self.walk_outcome_blocked = false;
            self.walk_outcome_no_path = false;
            self.walk_outcome_cancel_reason = script::native::WalkCancelReason::UserInput;
            self.walk_outcome_x = to.x;
            self.walk_outcome_z = to.z;
            self.walk_outcome_level = to.level;
            self.walk_outcome_radius = radius;
            self.walk_outcome_allow_teleports = teleports;
            // Native terminals travel directly to their typed owner; this
            // isolate-only guard has no compiled-slot release path.
            self.walk_live_refusal_id = if native_owner { 0 } else { request_id };
        }
        self.manual_walk_cancelled_detail = true;
    }

    /// Whether a script walk is armed, in flight or following.
    pub(crate) fn script_walk_armed(&self) -> bool {
        self.compat_walk.is_some()
            || self.has_route()
            || self.bank_fetch.is_some()
            || self.route_work_pending()
            || self.requested_route.is_some()
            || self.walk_request_id != 0
    }

    /// Record the shopping list of the failure this attempt published. Only
    /// the outcome that is live when the diagnosis lands carries one: a
    /// superseded worker (stale generation) and a refusal `note_failure`
    /// declined to publish (legacy request id) both leave the list they never
    /// named cleared rather than attaching it to another failure's page.
    pub(crate) fn note_missing_carry(
        &mut self,
        generation: u64,
        request_id: u64,
        missing: Vec<MissingCarry>,
    ) {
        if self.route_generation != generation
            || !self.walk_outcome_failed
            || self.walk_outcome_generation != generation
            || self.walk_outcome_request_id != request_id
        {
            return;
        }
        self.walk_missing_carry = missing;
    }

    pub(crate) fn publish_route(
        &mut self,
        generation: u64,
        request_id: u64,
        allow_teleports: bool,
        outcome: RouteOutcome,
    ) {
        // Superseded workers and aborted/restarted runs keep a newer
        // route_generation. A late NoPath for the same dest must not publish.
        if self.route_generation != generation {
            log_walk_arm_bot(|| {
                format!(
                    "publish_route discard-stale-generation published={generation} \
                     live={} request_id={request_id} outcome={}",
                    self.route_generation,
                    walk_arm_outcome_tag(&outcome)
                )
            });
            return;
        }
        let (route, pending) = match outcome {
            RouteOutcome::Routed(route) => {
                log_walk_arm_bot(|| {
                    format!(
                        "publish_route Routed request_id={request_id} walk_request_id={} \
                         route_dest={:?}",
                        self.walk_request_id, route.dest
                    )
                });
                (Arc::new(route), None)
            }
            RouteOutcome::BankSession { pending, route } => {
                log_walk_arm_bot(|| {
                    format!(
                        "publish_route BankSession request_id={request_id} walk_request_id={} \
                         route_dest={:?} session_steps={} session_dest={:?}",
                        self.walk_request_id,
                        route.dest,
                        pending.steps.len(),
                        pending.dest
                    )
                });
                (Arc::new(route), Some(pending))
            }
            outcome @ (RouteOutcome::NoPath | RouteOutcome::IncompleteSearch { .. }) => {
                log_walk_arm_bot(|| {
                    let search_result = match &outcome {
                        RouteOutcome::NoPath => RouteSearchResultKind::NoPath,
                        RouteOutcome::IncompleteSearch { search_result } => *search_result,
                        RouteOutcome::Routed(_) | RouteOutcome::BankSession { .. } => {
                            unreachable!()
                        }
                    };
                    format!(
                        "publish_route search_result={search_result} request_id={request_id} \
                         walk_request_id={} may_publish={}",
                        self.walk_request_id,
                        self.armed_outcome_may_publish(request_id)
                    )
                });
                if let Some((to, radius, allow_teleports, ..)) = self.requested_route {
                    if self.armed_outcome_may_publish(request_id) {
                        self.note_no_path(generation, request_id, to, radius, allow_teleports);
                    }
                }
                // The retained route belongs to the previous request. A later
                // request for this failed destination must be allowed to retry.
                self.requested_route = None;
                return;
            }
        };
        self.traveller.clear();
        self.poison_hold = None;
        self.route = Some(route);
        self.compact_route = None;
        self.map_route_generation = crate::walk_map::next_map_route_generation();
        self.route_request_id = request_id;
        self.bank_fetch = pending;
        self.allow_teleports = allow_teleports;
    }
}

/// End the session's navigation: every route, find, bank-fetch session,
/// inspect and bank pick of the slot, a walk a reconnect was carrying, and
/// the duel offer its accept gate validated. When `terminal_generation` is
/// present, the same lifecycle receipt resets this state only once. Returns
/// whether it reset the navigation, so the caller that owns the status rows
/// can retire the published script walk of the same run.
pub(crate) fn reset_script_nav(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    terminal_generation: Option<u64>,
) -> bool {
    let mut navs = navs.lock().unwrap();
    let Some(nav) = navs.get_mut(name) else {
        return false;
    };
    if terminal_generation.is_some_and(|generation| {
        nav.terminal_nav_reset_generation
            .is_some_and(|last| last >= generation)
    }) {
        return false;
    }
    end_route_follow(nav);
    nav.reset_walk_outcome();
    route_inspect::reset_inspect(nav);
    nav.bank_pick.reset();
    nav.carried_walk = None;
    nav.duel_offer_partner = None;
    if let Some(generation) = terminal_generation {
        nav.terminal_nav_reset_generation = Some(generation);
    }
    true
}

/// Keep the pending script receipt identity when watchdog nav replaces its route.
/// This reuses the rare carry allocation but never grants recovery a resend.
///
/// The reconstructed request payload is only a receipt placeholder: it does
/// not retain the original walk mode or exclusions and must never be replayed.
pub(super) fn preserve_recovery_walk_identity(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) {
    let mut bots = navs.lock().unwrap();
    let Some(bot) = bots.get_mut(name) else {
        return;
    };
    if bot.native_walk.is_some() {
        return;
    }
    if bot.carried_walk.is_some()
        || bot.walk_request_id == 0
        || bot.walk_outcome_request_id == bot.walk_request_id
    {
        return;
    }
    let Some((to, radius, allow_teleports, allow_wilderness, allow_bank_fetch, _)) =
        bot.requested_route
    else {
        return;
    };
    bot.carried_walk = Some(Box::new(CarriedWalk {
        runtime_generation: None,
        route_generation: bot.route_generation,
        request: script::interact::InteractReq::WalkNear {
            x: to.x,
            z: to.z,
            level: to.level,
            radius,
            allow_teleports,
            allow_wilderness,
            compat_tile_intent: bot.route_compat_tile_intent,
            allow_bank_fetch,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id: bot.walk_request_id,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
        },
    }));
}

/// A reconnect the slot relogs through with its Load script's work held
/// (`SlotScript::reconnect_session_work`). The connection's route follow
/// ends as in [`reset_script_nav`]; what the held script still waits on
/// stays: the published walk outcome, and the route-inspect and bank-pick
/// workers with their results (pure computations, valid on any session).
///
/// With `carry` (the script run's `runtime_generation`), the walk the
/// script had armed is kept and re-armed on the relogged session under its
/// own request id ([`take_carried_walk`]), so the held walk wait settles on
/// it. Frozen resumes the paused `WalkExecutor.walkTo` itself
/// (`AutoRelogin.ts:159-163`), which repaths from wherever the player
/// stands when its follow sees a deviation or a stall
/// (`WalkExecutor.ts:916-918`, `1097-1099`). A typed native walk is never
/// carried as a legacy request: its follow ends `Cancelled` to its owner,
/// which revalidates and re-walks after Resume or the relog.
pub(crate) fn hold_script_nav(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    carry: Option<u64>,
) {
    if let Some(nav) = navs.lock().unwrap().get_mut(name) {
        let route_generation = nav.route_generation;
        // A duel's screens belong to the dropped connection.
        nav.duel_offer_partner = None;
        let armed = nav.has_route() || nav.route_work_pending() || nav.bank_fetch.is_some();
        let picking = nav.bank_pick.walking(nav.route_generation);
        if let (Some(runtime_generation), true, true) = (carry, picking, !armed) {
            // A nearest-bank walk still choosing its bank: re-ask for it.
            nav.carried_walk = Some(Box::new(CarriedWalk {
                runtime_generation: Some(runtime_generation),
                route_generation,
                request: script::interact::InteractReq::WalkNearestBank,
            }));
        } else if let (Some(runtime_generation), true, Some(requested), None) =
            (carry, armed, nav.requested_route, &nav.native_walk)
        {
            let (to, radius, allow_teleports, allow_wilderness, allow_bank_fetch, _) = requested;
            let request_id = nav.walk_request_id;
            let track_door_crossing = nav.track_door_crossing;
            let (allow_prereq_dialogue, allow_quest_start) = nav
                .compat_walk
                .as_ref()
                .and_then(|walk| walk.outer.as_ref())
                .map_or((None, None), |outer| {
                    (
                        Some(outer.prereq_allow.dialogue),
                        Some(outer.prereq_allow.quest_start),
                    )
                });
            let (avoid, cross) = nav.requested_exclusions.as_deref().map_or_else(
                || (Vec::new(), Vec::new()),
                |exclusions| {
                    (
                        exclusions.avoid_wire.clone(),
                        exclusions
                            .cross
                            .iter()
                            .map(|name| name.to_string())
                            .collect(),
                    )
                },
            );
            let request = if radius > 0 {
                script::interact::InteractReq::WalkNear {
                    x: to.x,
                    z: to.z,
                    level: to.level,
                    radius,
                    compat_tile_intent: nav.route_compat_tile_intent,
                    allow_teleports,
                    allow_wilderness,
                    allow_bank_fetch,
                    allow_prereq_dialogue,
                    allow_quest_start,
                    request_id,
                    track_door_crossing,
                    avoid,
                    cross,
                }
            } else {
                script::interact::InteractReq::Walk {
                    x: to.x,
                    z: to.z,
                    level: to.level,
                    allow_teleports,
                    allow_wilderness,
                    allow_bank_fetch,
                    allow_prereq_dialogue,
                    allow_quest_start,
                    request_id,
                    track_door_crossing,
                    avoid,
                    cross,
                }
            };
            nav.carried_walk = Some(Box::new(CarriedWalk {
                runtime_generation: Some(runtime_generation),
                route_generation,
                request,
            }));
        }
        end_route_follow(nav);
    }
}

/// The walk a reconnect carried for the script run `runtime_generation`,
/// once: the caller dispatches it ahead of the run's own requests.
pub(crate) fn take_carried_walk(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    runtime_generation: u64,
) -> Option<script::interact::InteractReq> {
    let carried = navs.lock().unwrap().get_mut(name)?.carried_walk.take()?;
    (carried.runtime_generation == Some(runtime_generation)).then_some(carried.request)
}

fn end_route_follow(nav: &mut NavBot) {
    if nav.bank_pick.walking(nav.route_generation) {
        nav.bank_pick.reset();
    }
    nav.supersede_walk_route_work();
    nav.route_generation = nav.route_generation.wrapping_add(1);
    // The host ends the slot's follow and its advisory work together. A live
    // advisory is answered with one refusal; a revoked one is dropped.
    nav.cancel_advisory_route_work(
        "Advisory route was cancelled when the host ended route work; the script may ask again",
    );
    nav.requested_route = None;
    nav.door_crossing = None;
    nav.track_door_crossing = false;
    nav.crossing_tracker = Default::default();
    nav.traveller.clear();
    nav.clear_route();
    nav.bank_fetch = None;
    nav.walk_request_id = 0;
    nav.route_quest_evidence = None;
    super::script_walk::owe_walk_guard_off(nav);
    nav.end_native_walk(script::native::WalkEnd::Cancelled);
    nav.admission_pending = false;
    nav.walk_protected_items = None;
    // A finished advisory answer of a live owner still awaits delivery.
    if nav
        .assess_result
        .as_ref()
        .is_some_and(|result| !result.0.live())
    {
        nav.assess_result = None;
    }
    nav.risk_refusal = None;
    if nav
        .admission
        .as_deref()
        .and_then(|admission| admission.escape)
        .is_none_or(|escape| !crate::admission::escape_live(escape))
    {
        nav.admission = None;
        nav.assessment = None;
        nav.route_basis = None;
    }
}
