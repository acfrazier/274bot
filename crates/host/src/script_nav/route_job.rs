use super::*;
use api::identity::PublishSequence;
use api::identity::WorkIdentity;
use api::work::InputRevision;
use nav_planner::bank_fetch::BankFetchCursor;
use nav_planner::bank_fetch::BankFetchPlan;
use nav_planner::bank_fetch::FetchableEdgeCursor;
use nav_planner::bank_fetch::FetchableStateCursor;
use nav_planner::bank_fetch::PlanningRowsCursor;
use nav_planner::contract::AvoidRect;
use nav_planner::contract::NavLease;
use nav_planner::producer::OwnerResultReservation;
use nav_planner::router::CompactRoute;
use nav_planner::router::MissingRequirements;
use nav_planner::router::SearchCursor;
use std::future::Future;
use std::pin::Pin;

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
    /// The fallback route search after [`Self::Unresolved`] named gates the
    /// evidence leaves `Unknown`: it admits those gates, so the walk tries the
    /// crossing and the server decides.
    UnknownGates,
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

#[path = "route_job/job_finish.rs"]
mod job_finish;
#[path = "route_job/job_planning.rs"]
mod job_planning;
#[path = "route_job/job_search.rs"]
mod job_search;
#[path = "route_job/job_search_request.rs"]
mod job_search_request;
#[path = "route_job/job_setup.rs"]
mod job_setup;

#[path = "route_job/cooperative.rs"]
mod cooperative;
