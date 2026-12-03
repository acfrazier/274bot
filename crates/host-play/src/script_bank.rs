use crate::admission::{self, Admission};
use crate::walk_permissions::DangerDecision;
use api::identity::{Cancellation, PublishSequence, Scope, Settlement, WorkIdentity};
use api::interact::Driver;
use api::named_banks::{BankPreferences, NamedBankFacts};
use api::process_condition::ProcessConditions;
use api::quest_progress::EvidenceStamp;
use api::snapshot::{GameSnapshot, WorldTile};
use api::work::{
    BankPickPhase, Checkpoint, CooperativeJob, InputRevision, RetainedState, StepContext,
    StepOutcome, SubmissionRefusal, WorkAdmission, WorkCharge, WorkFamily, WorkFamilySpec,
    WorkTicket,
};
use nav_planner::bank_fetch::SAME_BANK;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use nav_planner::router::{find_first_with, find_many_with_avoid_bounded, find_with};
use nav_planner::router::{
    AvoidRect, CursorStep, FindOptions, GateRelaxation, RouteError, SearchCursor, SearchOutcome,
    SearchPreflight, SearchRequest, SearchRequestShape, BANK_TARGET_BUDGET, FIRST_TARGET_BUDGET,
    NODE_BUDGET,
};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use script::bank::ops;
use script::combat::risk::{self, RouteAssessment, UnknownWhy};
use script::native::snapshot_source::BankSelectionInput;
use script::native::{HostAuthority, WalkAllow, WalkDenial, WalkRefusal};
use script::native_bank::{
    AccessKind as NativeAccessKind, BankPickOutcome, BankPickReceipt as NativeBankPickReceipt,
    BankPickRequest as NativeBankPickRequest, BankStandAccess, PickKind as NativePickKind,
    SelectedBank, ServiceFacts, ServicePickOutcome, ServicePickReceipt, ServicePickRequest,
};
use script::work_admission::cancellation::WorkCancellation;
use script::work_admission::WorkService;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

// Host-worker ranking has a wall-time bound, not an observed-tick budget.
// Per-frame polls signal admitted work's fallback without PLAYER_INFO.
// Unadmitted native picks publish their timeout at the same deadline.
// `Select` counts its receipt deadline from the same window.
const BANK_SELECTION_WINDOW: Duration =
    Duration::from_millis(script::native_bank::BANK_PICK_HOST_WINDOW_MS);
const BANK_SELECTION_TIMEOUT_DETAIL: &str = "bank selection timed out";
const BANK_RETURN_FAILURE_DETAIL: &str = "bank return route unavailable";

const BANK_PICK_JOB_BYTES: usize = 192 * 1024 * 1024;
const BANK_PICK_FAILURE_BYTES: usize =
    2 * std::mem::size_of::<usize>() + "bank selection failed: BudgetExhausted".len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickKind {
    NearShortcut = 1,
    Reachable = 2,
    AirFallback = 3,
    NoCandidate = 4,
}
pub(super) struct NativeBankPickInput {
    pub(super) request: NativeBankPickRequest,
    pub(super) authority: HostAuthority,
    pub(super) evidence: EvidenceStamp,
}

pub(super) struct NativeServicePickInput {
    pub(super) request: ServicePickRequest,
    pub(super) authority: HostAuthority,
    pub(super) evidence: EvidenceStamp,
    /// The slot's session walk permissions, admitted with the request.
    pub(super) session_permissions: Option<script::native::WalkPermissions>,
}

#[derive(Default)]
enum HostPickReceipt {
    #[default]
    None,
    Bank(HostAuthority, NativeBankPickReceipt),
    Service(HostAuthority, EvidenceStamp, ServicePickOutcome),
}
/// Selection completion is independent of movement. Each slot retains only
/// its latest bounded owner demand while shared WorkAdmission is full.
#[derive(Default)]
pub(crate) struct BankPickState {
    generation: u64,
    last_id: u64,
    current: Option<ActivePick>,
    pending_cancel: Option<(WorkCancellation<BankPickSpec>, Cancellation)>,
    // Owner-result pressure retains one payload only while publication waits.
    pending_inline: Option<Box<PendingInlinePick>>,
    owner_result: Option<Arc<nav_planner::producer::OwnerResult<PickResult>>>,
    retired_owner: Option<Arc<nav_planner::producer::OwnerResult<PickResult>>>,
    pub(crate) posted: BankSelectionInput,
    pick_receipt: HostPickReceipt,
    #[cfg(test)]
    facts: Option<Arc<NamedBankFacts>>,
}

impl BankPickState {
    pub(super) fn walk_grant(
        &self,
        assessment: &Arc<RouteAssessment>,
        run: api::selected::RunKey,
        nav: nav_planner::contract::NavIdentity,
        target: WorldTile,
    ) -> Option<BankWalkGrant> {
        let result = self.owner_result.as_ref()?.value();
        let grant = result.grant?;
        (grant.run == run
            && grant.nav == nav
            && result.access_tile == Some(target)
            && result
                .assessment
                .as_ref()
                .is_some_and(|saved| Arc::ptr_eq(saved, assessment)))
        .then_some(grant)
    }

    /// A `walk-nearest-bank` pick for the route of `route_generation` is
    /// still being resolved (its walk not armed yet).
    pub(crate) fn walking(&self, route_generation: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|active| active.job.request.walk_generation == Some(route_generation))
    }

    pub(crate) fn take_service_receipt(&mut self) -> Option<(HostAuthority, ServicePickReceipt)> {
        match std::mem::replace(&mut self.pick_receipt, HostPickReceipt::None) {
            HostPickReceipt::Service(authority, evidence, outcome) => {
                let request_id = authority.request_id().get();
                authority.live().then_some((
                    authority,
                    ServicePickReceipt {
                        request_id,
                        evidence,
                        outcome,
                    },
                ))
            }
            other => {
                self.pick_receipt = other;
                None
            }
        }
    }
    pub(crate) fn take_native_receipt(&mut self) -> Option<(HostAuthority, NativeBankPickReceipt)> {
        match std::mem::replace(&mut self.pick_receipt, HostPickReceipt::None) {
            HostPickReceipt::Bank(authority, receipt) => Some((authority, receipt)),
            other => {
                self.pick_receipt = other;
                None
            }
        }
    }

    #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
    pub(crate) fn work_observation_for_test(&self) -> Option<BankPickWorkObservation> {
        let active = self.current.as_ref()?;
        if let Some(ticket) = active.ticket {
            return Some(BankPickWorkObservation::Accepted {
                identity: ticket.identity,
                revision: ticket.revision,
            });
        }
        let pending = active.pending_job.as_ref()?;
        if active.submitting || active.last_submission_refusal != Some(SubmissionRefusal::Full) {
            return None;
        }
        Some(BankPickWorkObservation::Full {
            revision: pending.inner.input.revision,
            capacity_sequence: active.capacity_sequence?,
            charge: pending.inner.input.charge,
        })
    }

    #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
    pub(crate) fn query_inputs_match_for_test(&self, other: &Self) -> bool {
        let (Some(left), Some(right)) = (&self.current, &other.current) else {
            return false;
        };
        let left = &left.job.request;
        let right = &right.job.request;
        left.lease.identity() == right.lease.identity()
            && left.facts.as_deref().map(NamedBankFacts::banks)
                == right.facts.as_deref().map(NamedBankFacts::banks)
            && left.from == right.from
            && left.opts == right.opts
            && left.state == right.state
            && left.target_count == right.target_count
            && left.walk_generation.is_some() == right.walk_generation.is_some()
            && left.native.is_some() == right.native.is_some()
            && left.native.as_ref().map(|native| native.prereq_allow)
                == right.native.as_ref().map(|native| native.prereq_allow)
            && left.allow_air_fallback() == right.allow_air_fallback()
            && left.order.len() == right.order.len()
            && left
                .order
                .iter()
                .zip(&right.order)
                .all(|(left, right)| left.index == right.index && left.access == right.access)
    }
}

#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BankPickWorkObservation {
    Accepted {
        identity: WorkIdentity,
        revision: InputRevision,
    },
    Full {
        revision: InputRevision,
        capacity_sequence: PublishSequence,
        charge: WorkCharge,
    },
}

struct ActivePick {
    job: BankPickJob,
    scope: Scope,
    deadline: Option<Instant>,
    ticket: Option<BankPickTicketRef>,
    cancellation: Option<WorkCancellation<BankPickSpec>>,
    pending_job: Option<Box<AdmittedBankPickJob>>,
    submitting: bool,
    capacity_sequence: Option<PublishSequence>,
    owner_result_full: bool,
    #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
    last_submission_refusal: Option<SubmissionRefusal>,
}

#[derive(Clone)]
struct BankPickJob {
    generation: u64,
    request: Arc<BankPickRequest>,
    deadline: Option<Instant>,
}

struct PendingInlinePick {
    generation: u64,
    request_id: u64,
    scope: Scope,
    job: Option<BankPickJob>,
    ticket: Option<BankPickTicketRef>,
    result: PickResult,
    posted: Option<BankSelectionInput>,
    pick_receipt: Option<HostPickReceipt>,
}
struct PickCommit {
    generation: u64,
    request_id: u64,
    scope: Scope,
    job: Option<BankPickJob>,
    ticket: Option<BankPickTicketRef>,
    posted: Option<BankSelectionInput>,
    pick_receipt: Option<HostPickReceipt>,
}
impl BankPickState {
    fn advance_generation(&mut self) -> Option<u64> {
        self.generation = self.generation.checked_add(1)?;
        Some(self.generation)
    }

    pub(crate) fn reset(&mut self) {
        let _ = self.advance_generation();
        self.cancel_active(Cancellation::ScopeInvalidated);
        self.clear_selection();
    }

    pub(crate) fn reset_for_route_replacement(&mut self) {
        let _ = self.advance_generation();
        self.cancel_active(Cancellation::Superseded);
        if let Some((mut cancellation, _)) = self.pending_cancel.take() {
            let _ = cancellation.abandon(Cancellation::Superseded);
        }
        self.clear_selection();
    }

    fn clear_selection(&mut self) {
        self.pending_inline = None;
        self.last_id = 0;
        if let Some(owner) = self.owner_result.take() {
            debug_assert!(self.retired_owner.is_none());
            self.retired_owner = Some(owner);
        }
        self.posted = BankSelectionInput::default();
        self.pick_receipt = HostPickReceipt::None;
    }

    fn cancel_active(&mut self, reason: Cancellation) {
        if let Some(mut active) = self.current.take() {
            if let Some(cancellation) = active.cancellation.take() {
                debug_assert!(self.pending_cancel.is_none());
                self.pending_cancel = Some((cancellation, reason));
            } else {
                debug_assert!(active.ticket.is_none());
            }
        }
    }
}

#[derive(Clone)]
struct NativePickContext {
    authority: HostAuthority,
    evidence: EvidenceStamp,
    allow_air_fallback: bool,
    return_to: Option<WorldTile>,
    prereq_allow: script::native::PrereqAllow,
    admission: Admission,
    world: Arc<NavWorld>,
}

#[derive(Clone)]
struct NativeServicePickContext {
    request: ServicePickRequest,
    authority: HostAuthority,
    evidence: EvidenceStamp,
}

struct BankCandidate {
    index: usize,
    access: Option<(Vec<WorldTile>, BankStandAccess)>,
}
struct BankCandidates {
    order: Vec<BankCandidate>,
    target_count: usize,
}

/// The request fields every admitted pick shares: where it plans from, its
/// options and the frozen gating state.
struct PickFrame {
    from: WorldTile,
    opts: FindOptions,
    state: Arc<WorldState>,
}

/// What only a bank pick request carries beyond the shared frame.
struct BankPickOrigin {
    walk_generation: Option<u64>,
    native: Option<NativePickContext>,
    allow_mage_wilderness: bool,
}

/// What only a service pick request carries beyond the shared frame.
struct ServicePickParts {
    service_rows: ServiceRows,
    service: NativeServicePickContext,
    exclusions: Option<Arc<super::script_nav::ScriptRouteExclusions>>,
}

/// The slot one bank admission runs for: its navigation owner and this
/// frame's gating facts.
#[derive(Clone, Copy)]
pub(super) struct BankSlot<'a> {
    pub(super) navs: &'a Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    pub(super) name: &'a str,
    pub(super) scope: Scope,
    pub(super) world: &'a Option<Arc<NavWorld>>,
    pub(super) state: Option<&'a Arc<WorldState>>,
    pub(super) snapshot: &'a GameSnapshot,
}

/// How one admission asks for its pick.
struct BankQueue {
    from: WorldTile,
    opts: FindOptions,
    admission: Option<Admission>,
    request_id: u64,
    preferences: BankPreferences,
    fishing_base: Option<i32>,
    walking: bool,
}

/// One completed pick awaiting consumption: the job, its ticket and result size.
struct CompletedPick {
    job: BankPickJob,
    ticket: WorkTicket<BankPickSpec>,
    bytes: usize,
}

/// What a service pick keeps beside its candidate rows. Banks and shops keep
/// nothing: their access rings are borrowed from facts the request holds.
#[derive(Default)]
struct ServiceRows {
    /// Eligible rows whose stand coverage is unknown. They are not judged, so
    /// no result over this pick proves an absence or the cheapest row.
    unjudged: u16,
    /// The shared stand tiles of a ground pick; one `Arc` for every bot.
    ground_stands: Option<Arc<nav_planner::service_pick::RowStands>>,
}

struct BankPickRequest {
    request_id: u64,
    lease: nav_planner::contract::NavLease,
    facts: Option<Arc<NamedBankFacts>>,
    from: WorldTile,
    opts: FindOptions,
    state: Arc<WorldState>,
    timeout_fallback: AtomicBool,
    order: Vec<BankCandidate>,
    target_count: usize,
    mage_order: Option<usize>,
    walk_generation: Option<u64>,
    native: Option<NativePickContext>,
    service: Option<NativeServicePickContext>,
    exclusions: Option<Arc<super::script_nav::ScriptRouteExclusions>>,
    service_rows: ServiceRows,
}
pub(super) struct CompactPlan {
    pub(super) lease: nav_planner::contract::RoutePlanLease,
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
struct LegacyPickResult {
    index: Option<usize>,
    access_tile: Option<WorldTile>,
    kind: PickKind,
    route: Option<nav_planner::router::Route>,
}

pub(super) struct PickResult {
    index: Option<usize>,
    access_tile: Option<WorldTile>,
    kind: PickKind,
    route: Option<nav_planner::router::CompactRoute>,
    nav_lease: Option<nav_planner::contract::NavLease>,
    plan: Option<CompactPlan>,
    service_outcome: Option<ServicePickOutcome>,
    prereq_gates: Option<Arc<[api::prereq_steps::ActionableGate]>>,
    failure_detail: Option<Arc<str>>,
    assessment: Option<Arc<RouteAssessment>>,
    refusal: Option<WalkRefusal>,
    grant: Option<BankWalkGrant>,
}

#[derive(Clone, Copy)]
pub(super) struct BankWalkGrant {
    pub(super) decision: DangerDecision,
    run: api::selected::RunKey,
    nav: nav_planner::contract::NavIdentity,
}

impl PickResult {
    fn plain(index: Option<usize>, access_tile: Option<WorldTile>, kind: PickKind) -> Self {
        Self {
            index,
            access_tile,
            kind,
            route: None,
            nav_lease: None,
            plan: None,
            service_outcome: None,
            prereq_gates: None,
            failure_detail: None,
            assessment: None,
            refusal: None,
            grant: None,
        }
    }

    fn service(outcome: ServicePickOutcome) -> Self {
        Self {
            index: None,
            access_tile: None,
            kind: PickKind::NoCandidate,
            route: None,
            nav_lease: None,
            plan: None,
            service_outcome: Some(outcome),
            prereq_gates: None,
            failure_detail: None,
            assessment: None,
            refusal: None,
            grant: None,
        }
    }

    fn incomplete(detail: impl Into<Arc<str>>, nodes_settled: Option<usize>) -> Self {
        let mut result = Self::plain(None, None, PickKind::NoCandidate);
        result.failure_detail = Some(detail.into());
        result.refusal = Some(WalkRefusal::SearchIncomplete { nodes_settled });
        result
    }

    fn retained_bytes(&self) -> Option<usize> {
        let route = self
            .route
            .as_ref()
            .map_or(Some(0), nav_planner::producer::compact_route_storage_bytes)?;
        let service = match &self.service_outcome {
            Some(ServicePickOutcome::NoPath {
                unresolved: Some(gates),
                ..
            }) => arc_slice_heap_bytes::<api::selected::QuestGate>(gates.len())?,
            _ => 0,
        };
        let gates = self.prereq_gates.as_ref().map_or(Some(0), |gates| {
            std::mem::size_of_val(gates.as_ref()).checked_add(2 * std::mem::size_of::<usize>())
        })?;
        let detail = self.failure_detail.as_ref().map_or(Some(0), |detail| {
            detail.len().checked_add(2 * std::mem::size_of::<usize>())
        })?;
        let assessment = self
            .assessment
            .as_deref()
            .map_or(Some(0), bank_assessment_bytes)?;
        route
            .checked_add(service)?
            .checked_add(gates)?
            .checked_add(detail)?
            .checked_add(assessment)
    }

    fn owner_result_bytes(&self) -> Option<usize> {
        nav_planner::producer::OwnerResultLedger::owner_result_bytes::<Self>(self.retained_bytes()?)
    }

    fn into_owner_result(
        mut self,
        identity: WorkIdentity,
        revision: InputRevision,
        reservation: nav_planner::producer::OwnerResultReservation,
    ) -> Arc<nav_planner::producer::OwnerResult<Self>> {
        if let Some(route) = self.route.take() {
            let lease = self
                .nav_lease
                .take()
                .expect("a routed bank pick retains its navigation lease");
            self.plan = Some(CompactPlan {
                lease: nav_planner::producer::publish_compact_route(
                    &lease,
                    identity,
                    revision,
                    route,
                    reservation.clone(),
                ),
            });
        }
        reservation.hold(self)
    }
}

fn bank_assessment_bytes(assessment: &RouteAssessment) -> Option<usize> {
    arc_slice_heap_bytes::<RouteAssessment>(1)?
        .checked_add(arc_slice_heap_bytes::<u8>(assessment.reason.len())?)?
        .checked_add(std::mem::size_of_val(assessment.plan.intervals.as_ref()))?
        .checked_add(std::mem::size_of_val(assessment.plan.crossings.as_ref()))?
        .checked_add(std::mem::size_of_val(assessment.crossings.as_ref()))?
        .checked_add(std::mem::size_of_val(assessment.supplies.as_ref()))
}

type BankAssessment = (Option<Arc<RouteAssessment>>, Option<WalkRefusal>);
type BankAssessmentFuture = Pin<Box<dyn Future<Output = BankAssessment> + Send>>;

/// Own the compact route while sampling it. Neither a copy nor a route lease
/// is returned to the seat: its walk must be judged from fresh observations.
async fn assess_bank_route(
    world: Arc<NavWorld>,
    lease: nav_planner::contract::NavLease,
    admission: Admission,
    route: Option<nav_planner::router::CompactRoute>,
) -> BankAssessment {
    if admission.escape.is_some_and(admission::escape_live) {
        return (None, Some(WalkRefusal::EscapeInProgress));
    }
    let route = route.as_ref().expect("assessment owns the winning route");
    let Ok(view) = nav_planner::producer::compact_route_view(&lease, route) else {
        let assessment = admission::unknown_assessment(
            UnknownWhy::NavIdentity,
            "Bank route assessment unknown: navigation lease identity unavailable",
            &admission,
        );
        return (
            Some(assessment),
            Some(WalkRefusal::Unknown(UnknownWhy::NavIdentity)),
        );
    };
    let assessment = admission::assess_view_cooperative(
        view,
        &world,
        &admission,
        &mut admission::route_yield_unit,
    )
    .await;
    let refusal = (!admission::permits_view(view, &world, &admission, &assessment))
        .then(|| admission::verdict_refusal(assessment.verdict));
    (Some(assessment), refusal)
}

struct BankAssessmentWork {
    future: BankAssessmentFuture,
    retained_bytes: usize,
    index: usize,
    access_tile: WorldTile,
    ticks: f64,
}

fn arc_slice_heap_bytes<T>(length: usize) -> Option<usize> {
    let payload = std::alloc::Layout::array::<T>(length).ok()?;
    let (layout, _) = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(payload)
        .ok()?;
    Some(layout.pad_to_align().size())
}

#[derive(Clone, Copy)]
struct BankPickInput {
    revision: InputRevision,
    charge: WorkCharge,
    base_input_bytes: usize,
    assessment_scratch_bytes: usize,
}

struct BankPickSpec;

const _: () = {
    fn assert_send_sync<T: Send + Sync>() {}
    let _ = assert_send_sync::<BankPickSpec>;
    let _ = assert_send_sync::<WorkCancellation<BankPickSpec>>;
};

impl WorkFamilySpec for BankPickSpec {
    const FAMILY: WorkFamily = WorkFamily::BankPick;
    type Input = BankPickInput;
    type Output = PickResult;
    type Error = std::convert::Infallible;
    type Phase = BankPickPhase;

    fn revision(input: &Self::Input) -> InputRevision {
        input.revision
    }

    fn charge(input: &Self::Input) -> WorkCharge {
        input.charge
    }

    fn map_cancellation(reason: Cancellation) -> Cancellation {
        reason
    }
}

// Keep only scalar ticket data in seam state. The WorkTicket marker contains
// a function pointer, so reconstruct its exact type for each service operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BankPickTicketRef {
    identity: WorkIdentity,
    revision: InputRevision,
}

impl BankPickTicketRef {
    fn from_ticket(ticket: WorkTicket<BankPickSpec>) -> Self {
        Self {
            identity: ticket.identity(),
            revision: ticket.revision(),
        }
    }

    fn ticket(self) -> WorkTicket<BankPickSpec> {
        WorkTicket::new(self.identity, self.revision)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BankPickStage {
    StartSearch,
    MaterializeTargets,
    Search,
    ResolveFirst,
    Assess,
    ResolveManyBest,
    ResolveMany,
    AfterRanking,
    Finish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BankPickSearchKind {
    Single,
    Many,
    First,
    Mage,
    UnresolvedQuestGates,
    Journal,
    Return,
}
type BankPickTargetResult =
    Result<nav_planner::router::TargetCost, nav_planner::router::TargetError>;

struct BankPickSearchPreflight {
    kind: BankPickSearchKind,
    token: SearchPreflight,
}

struct BankPickPreflights {
    primary: Option<BankPickSearchPreflight>,
    mage: Option<SearchPreflight>,
    fallback: Option<SearchPreflight>,
    diagnosis: Option<SearchPreflight>,
    journal: Option<SearchPreflight>,
    return_route: Option<SearchPreflight>,
}

struct CooperativeBankPickJob {
    job: BankPickJob,
    input: BankPickInput,
    lease: Option<nav_planner::contract::NavLease>,
    stage: BankPickStage,
    search_kind: Option<BankPickSearchKind>,
    search_preflights: BankPickPreflights,
    search_request: Option<SearchRequest>,
    target_buffer: Option<Vec<WorldTile>>,
    build_order: usize,
    build_access: usize,
    cursor: Option<SearchCursor>,
    scan_order: usize,
    scan_target: usize,
    best_scan: usize,
    best_cost: f64,
    first_target: Option<usize>,
    first_access_tile: Option<WorldTile>,
    first_order: usize,
    first_access: usize,
    first_service_cost: Option<(api::service_pick::RouteCost, i32)>,
    pending_route: Option<nav_planner::router::CompactRoute>,
    pending_many_results: Option<Box<[BankPickTargetResult]>>,
    result: Option<PickResult>,
    assessing: Option<BankAssessmentWork>,
    #[cfg(test)]
    assessment_elapsed: Duration,
    fallback_started: bool,
}
impl CooperativeBankPickJob {
    fn new(job: BankPickJob, input: BankPickInput, preflights: BankPickPreflights) -> Self {
        let search_kind = preflights.primary.as_ref().map(|primary| primary.kind);
        Self {
            lease: Some(job.request.lease.clone()),
            job,
            input,
            stage: BankPickStage::StartSearch,
            search_kind,
            search_preflights: preflights,
            search_request: None,
            target_buffer: None,
            build_order: 0,
            build_access: 0,
            cursor: None,
            scan_order: 0,
            scan_target: 0,
            best_scan: 0,
            best_cost: f64::INFINITY,
            first_target: None,
            first_access_tile: None,
            first_order: 0,
            first_service_cost: None,
            first_access: 0,
            pending_route: None,
            pending_many_results: None,
            result: None,
            assessing: None,
            #[cfg(test)]
            assessment_elapsed: Duration::ZERO,
            fallback_started: false,
        }
    }

    fn record_result(
        &mut self,
        index: Option<usize>,
        access_tile: Option<WorldTile>,
        kind: PickKind,
        route: Option<nav_planner::router::CompactRoute>,
    ) -> PickResult {
        let mut result = PickResult::plain(index, access_tile, kind);
        result.route = route;
        result
    }

    fn assess_candidate(&mut self, index: usize, route: nav_planner::router::CompactRoute) {
        let native = self.job.request.native.as_ref().expect("native First");
        let access_tile = route.destination();
        let ticks = route.ticks();
        let route_bytes = nav_planner::producer::compact_route_storage_bytes(&route)
            .expect("preflight bounds the compact route");
        let future = assess_bank_route(
            Arc::clone(&native.world),
            self.job.request.lease.clone(),
            native.admission,
            Some(route),
        );
        self.assessing = Some(BankAssessmentWork {
            retained_bytes: route_bytes
                + std::mem::size_of_val(&future)
                + self.input.assessment_scratch_bytes,
            future: Box::pin(future),
            index,
            access_tile,
            ticks,
        });
        self.stage = BankPickStage::Assess;
    }

    fn finish_assessment(
        &mut self,
        assessment: Option<Arc<RouteAssessment>>,
        refusal: Option<WalkRefusal>,
    ) {
        let work = self.assessing.take().expect("completed assessment");
        if refusal.is_some() {
            // A separately ranked Mage bank must not replace an admitted bank
            // with a refusal, or replace the first refusal with a different one.
            if self
                .result
                .as_ref()
                .is_none_or(|result| result.grant.is_none() && result.refusal.is_none())
            {
                let mut result = PickResult::plain(None, None, PickKind::NoCandidate);
                result.assessment = assessment;
                result.refusal = refusal;
                self.result = Some(result);
            }
        } else {
            let request = &self.job.request;
            let native = request.native.as_ref().expect("native First");
            let mut result = PickResult::plain(
                Some(work.index),
                Some(work.access_tile),
                PickKind::Reachable,
            );
            result.assessment = assessment;
            result.grant = Some(BankWalkGrant {
                decision: native.admission.decision,
                run: native.evidence.run,
                nav: request.lease.identity(),
            });
            self.best_cost = work.ticks;
            self.result = Some(result);
            if let Some(return_to) = request.return_target() {
                self.start_return_search(work.access_tile, return_to);
                return;
            }
        }
        self.stage = BankPickStage::AfterRanking;
    }

    fn release_search_storage(&mut self, keep_fallback: bool) {
        self.cursor = None;
        self.search_request = None;
        self.target_buffer = None;
        self.search_preflights.primary = None;
        self.search_preflights.mage = None;
        self.search_preflights.diagnosis = None;
        if !keep_fallback {
            self.search_preflights.fallback = None;
            self.search_preflights.journal = None;
            self.search_preflights.return_route = None;
        }
    }

    fn start_return_search(&mut self, from: WorldTile, to: WorldTile) {
        let preflight = self.search_preflights.return_route.take();
        self.release_search_storage(false);
        self.search_preflights.return_route = preflight;
        self.search_kind = Some(BankPickSearchKind::Return);
        self.search_request = Some(SearchRequest::Single {
            from,
            to,
            options: self.job.request.return_options(),
            avoid: Box::default(),
            max_settles: NODE_BUDGET,
        });
        self.stage = BankPickStage::StartSearch;
    }

    fn start_fallback_search(&mut self) {
        self.fallback_started = true;
        self.release_search_storage(true);
        self.pending_route = None;
        self.pending_many_results = None;
        self.result = None;
        self.first_target = None;
        self.first_access_tile = None;
        self.search_kind = Some(BankPickSearchKind::Single);
        self.search_request = self.job.request.single_search_request();
        if self.search_request.is_some() {
            self.stage = BankPickStage::StartSearch;
        } else {
            self.search_preflights.fallback = None;
            let index = self.job.request.first();
            self.result = Some(self.record_result(
                index,
                None,
                if index.is_some() {
                    PickKind::AirFallback
                } else {
                    PickKind::NoCandidate
                },
                None,
            ));
            self.stage = BankPickStage::Finish;
        }
    }
    fn start_service_diagnosis(&mut self) {
        let diagnosis = self.search_preflights.diagnosis.take();
        self.release_search_storage(false);
        self.search_preflights.diagnosis = diagnosis;
        self.pending_route = None;
        self.pending_many_results = None;
        self.first_target = None;
        self.first_access_tile = None;
        self.build_order = 0;
        self.build_access = 0;
        self.search_kind = Some(BankPickSearchKind::UnresolvedQuestGates);
        self.stage = BankPickStage::StartSearch;
    }

    fn start_journal_search(&mut self) {
        self.release_search_storage(true);
        self.search_kind = Some(BankPickSearchKind::Journal);
        self.stage = BankPickStage::StartSearch;
    }

    fn start_timeout_fallback(&mut self) {
        self.assessing = None;
        if self.job.request.service.is_some() {
            self.fallback_started = true;
            self.release_search_storage(false);
            self.pending_route = None;
            self.pending_many_results = None;
            self.first_target = None;
            self.first_access_tile = None;
            self.search_kind = None;
            self.result = Some(PickResult::service(ServicePickOutcome::NotSettled));
            self.stage = BankPickStage::Finish;
            return;
        }
        if self.search_kind == Some(BankPickSearchKind::Journal) {
            // Strict routing already proved NoPath. The computation window
            // may stop diagnosis, but cannot replace its retained failure or
            // completed NeedsStep with a bank that routing did not admit.
            self.fallback_started = true;
            self.release_search_storage(false);
            self.search_kind = None;
            self.stage = BankPickStage::Finish;
            return;
        }
        if self.job.request.native.is_some() {
            self.fallback_started = true;
            self.release_search_storage(false);
            self.pending_route = None;
            self.pending_many_results = None;
            self.first_target = None;
            self.first_access_tile = None;
            self.search_kind = None;
            if self
                .result
                .as_ref()
                .is_none_or(|result| result.refusal.is_none())
            {
                self.result = Some(PickResult::incomplete(BANK_SELECTION_TIMEOUT_DETAIL, None));
            }
            self.stage = BankPickStage::Finish;
            return;
        }
        if self.job.request.walk_generation.is_some() {
            self.start_fallback_search();
            return;
        }
        self.fallback_started = true;
        self.release_search_storage(false);
        self.pending_route = None;
        self.pending_many_results = None;
        self.first_target = None;
        self.first_access_tile = None;
        self.search_kind = None;
        self.result =
            Some(self.record_result(self.job.request.first(), None, PickKind::AirFallback, None));
        self.stage = BankPickStage::Finish;
    }

    fn timeout_fallback_due(&self, now: Instant) -> bool {
        !self.fallback_started
            && (self.timeout_fallback_signaled()
                || self.job.deadline.is_some_and(|deadline| now >= deadline))
    }

    fn timeout_fallback_signaled(&self) -> bool {
        !self.fallback_started && self.job.request.timeout_fallback.load(Ordering::Acquire)
    }

    fn accept_mage_route(&mut self, route: nav_planner::router::CompactRoute) {
        if route.ticks() >= self.best_cost {
            return;
        }
        let request = &self.job.request;
        let index = request
            .mage_candidate()
            .expect("Mage search has a target")
            .index;
        let access_tile = request.native.is_some().then(|| route.destination());
        let walk_route = request.walk_generation.is_some().then_some(route);
        self.result =
            Some(self.record_result(Some(index), access_tile, PickKind::Reachable, walk_route));
    }

    fn search_error(&mut self, kind: BankPickSearchKind) {
        if kind == BankPickSearchKind::Mage {
            self.cursor = None;
            self.search_request = None;
            self.search_preflights.mage = None;
            self.stage = BankPickStage::AfterRanking;
            return;
        }
        if self.job.request.service.is_some() {
            self.release_search_storage(false);
            self.search_kind = None;
            self.result = Some(PickResult::service(ServicePickOutcome::NotSettled));
            self.stage = BankPickStage::Finish;
            return;
        }
        self.release_search_storage(
            matches!(kind, BankPickSearchKind::Many) && self.job.request.walk_generation.is_some(),
        );
        self.search_kind = (kind == BankPickSearchKind::Journal).then_some(kind);
        match kind {
            BankPickSearchKind::Journal => {
                // The strict NoPath and its detail remain the failure outcome.
                self.stage = BankPickStage::Finish;
            }
            BankPickSearchKind::Return | BankPickSearchKind::First => {
                let detail = if kind == BankPickSearchKind::Return {
                    BANK_RETURN_FAILURE_DETAIL
                } else {
                    "bank selection search did not complete"
                };
                self.result = Some(PickResult::incomplete(detail, None));
                self.stage = BankPickStage::Finish;
            }
            BankPickSearchKind::Many if self.job.request.walk_generation.is_some() => {
                self.start_fallback_search();
            }
            BankPickSearchKind::Many | BankPickSearchKind::Single => {
                let index = self.job.request.first();
                self.result = Some(self.record_result(
                    index,
                    None,
                    if index.is_some() {
                        PickKind::AirFallback
                    } else {
                        PickKind::NoCandidate
                    },
                    None,
                ));
                self.stage = BankPickStage::Finish;
            }
            BankPickSearchKind::Mage | BankPickSearchKind::UnresolvedQuestGates => {
                unreachable!("the specialized bank search error was handled");
            }
        }
    }

    fn checkpoint(
        &mut self,
        checkpoint: Checkpoint,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        match checkpoint {
            Checkpoint::Continue => None,
            Checkpoint::Yield => Some(StepOutcome::Yielded),
            Checkpoint::Cancel(_) => {
                self.assessing = None;
                self.release_search_storage(false);
                self.pending_route = None;
                self.pending_many_results = None;
                self.result = None;
                self.first_target = None;
                self.first_access_tile = None;
                self.search_kind = None;
                self.lease = None;
                Some(StepOutcome::Yielded)
            }
        }
    }

    fn consume_unit(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        self.checkpoint(ctx.consume_unit())
    }

    fn begin_search_materialization(
        &mut self,
        kind: BankPickSearchKind,
    ) -> Result<(), BankPickSearchKind> {
        match kind {
            BankPickSearchKind::Single => {
                self.search_request = self.job.request.single_search_request();
                if self.search_request.is_none() {
                    return Err(kind);
                }
                Ok(())
            }
            BankPickSearchKind::Mage => {
                self.search_request = Some(self.job.request.mage_search_request().ok_or(kind)?);
                Ok(())
            }
            BankPickSearchKind::Return => Err(kind),
            BankPickSearchKind::Many
            | BankPickSearchKind::First
            | BankPickSearchKind::UnresolvedQuestGates
            | BankPickSearchKind::Journal => {
                let mut targets = Vec::new();
                targets
                    .try_reserve_exact(self.job.request.target_count)
                    .map_err(|_| kind)?;
                self.target_buffer = Some(targets);
                self.build_order = 0;
                self.build_access = 0;
                self.stage = BankPickStage::MaterializeTargets;
                Ok(())
            }
        }
    }

    fn materialize_target_or_row(&mut self, kind: BankPickSearchKind) -> Result<(), ()> {
        let request = &self.job.request;
        let target = match kind {
            BankPickSearchKind::Many => {
                let Some(candidate) = request.order.get(self.build_order) else {
                    return Ok(());
                };
                self.build_order += 1;
                request.bank_facts().banks()[candidate.index]
                    .routable
                    .then_some(request.bank_facts().banks()[candidate.index].tile)
            }
            BankPickSearchKind::First
            | BankPickSearchKind::UnresolvedQuestGates
            | BankPickSearchKind::Journal => {
                let Some(candidate) = request.order.get(self.build_order) else {
                    return Ok(());
                };
                match request.candidate_access(candidate) {
                    Some(tiles) if self.build_access < tiles.len() => {
                        let target = tiles[self.build_access];
                        self.build_access += 1;
                        Some(target)
                    }
                    _ => {
                        self.build_order += 1;
                        self.build_access = 0;
                        None
                    }
                }
            }
            BankPickSearchKind::Single | BankPickSearchKind::Mage | BankPickSearchKind::Return => {
                unreachable!("single searches have no target array")
            }
        };
        if let Some(target) = target {
            let targets = self
                .target_buffer
                .as_mut()
                .expect("target array is being built");
            if targets.len() >= request.target_count {
                return Err(());
            }
            targets.push(target);
        }
        Ok(())
    }

    fn finish_target_materialization(&mut self, kind: BankPickSearchKind) -> Result<(), ()> {
        let targets = self
            .target_buffer
            .as_ref()
            .expect("target array is being built");
        if targets.len() != self.job.request.target_count {
            return Err(());
        }
        let targets = self
            .target_buffer
            .take()
            .expect("target array is being built")
            .into_boxed_slice();
        self.search_request = Some(match kind {
            BankPickSearchKind::Many => SearchRequest::Many {
                from: self.job.request.from,
                targets,
                options: self.job.request.opts,
                avoid: Box::default(),
                max_settles: BANK_TARGET_BUDGET,
                reconstruct_best: self.job.request.walk_generation.is_some(),
            },
            BankPickSearchKind::First => {
                if let Some(service) = &self.job.request.service {
                    let mut request = nav_planner::service_pick::routed_request(
                        self.job.request.from,
                        targets,
                        self.job.request.opts,
                        self.job
                            .request
                            .service_avoid_rects()
                            .to_vec()
                            .into_boxed_slice(),
                        FIRST_TARGET_BUDGET,
                    );
                    if let SearchRequest::First { options, .. } = &mut request {
                        options.prefer_target_order = service.request.prefer_order;
                    }
                    request
                } else {
                    let mut options = self.job.request.opts;
                    options.allow_teleports = false;
                    if self.job.request.return_target().is_some() {
                        options.allow_bank_fetch = false;
                    }
                    SearchRequest::First {
                        from: self.job.request.from,
                        targets,
                        fallback: Box::default(),
                        options,
                        avoid: Box::default(),
                        max_settles: self.job.request.target_budget(),
                    }
                }
            }
            BankPickSearchKind::UnresolvedQuestGates => {
                let mut options = self.job.request.opts;
                options.allow_teleports = false;
                options.allow_bank_fetch = false;
                SearchRequest::UnresolvedQuestGates {
                    from: self.job.request.from,
                    targets,
                    options,
                    avoid: self
                        .job
                        .request
                        .service_avoid_rects()
                        .to_vec()
                        .into_boxed_slice(),
                    max_settles: NODE_BUDGET,
                }
            }
            BankPickSearchKind::Journal => {
                let mut options = self.job.request.opts;
                options.allow_teleports = false;
                SearchRequest::ActionableQuestGates {
                    from: self.job.request.from,
                    targets,
                    options,
                    avoid: Box::default(),
                    max_settles: self.job.request.target_budget(),
                    relaxation: GateRelaxation::UnknownOnly,
                }
            }
            BankPickSearchKind::Single | BankPickSearchKind::Mage | BankPickSearchKind::Return => {
                unreachable!("single searches have no target array")
            }
        });
        Ok(())
    }

    fn current_preflight(&mut self) -> Option<SearchPreflight> {
        if self.search_kind == Some(BankPickSearchKind::Return) {
            self.search_preflights.return_route.take()
        } else if self.search_kind == Some(BankPickSearchKind::UnresolvedQuestGates) {
            self.search_preflights.diagnosis.take()
        } else if self.search_kind == Some(BankPickSearchKind::Journal) {
            self.search_preflights.journal.take()
        } else if self.search_kind == Some(BankPickSearchKind::Mage) {
            self.search_preflights.mage.take()
        } else if self.fallback_started {
            self.search_preflights.fallback.take()
        } else {
            self.search_preflights
                .primary
                .take()
                .map(|primary| primary.token)
        }
    }
}

impl CooperativeJob for CooperativeBankPickJob {
    type Output = PickResult;
    type Error = std::convert::Infallible;
    type Phase = BankPickPhase;

    fn retained(&self) -> RetainedState {
        let mut retained = self.input.base_input_bytes;
        let target_bytes = self.target_buffer.as_ref().map_or(0, |targets| {
            targets
                .capacity()
                .saturating_mul(std::mem::size_of::<WorldTile>())
        });
        let request_bytes = self.search_request.as_ref().map_or(0, |request| {
            request.retained_input_bytes().unwrap_or(usize::MAX)
        });
        let cursor_bytes = self.cursor.as_ref().map_or(0, |cursor| {
            cursor
                .input_bytes()
                .saturating_add(cursor.future_layout_bytes())
                .saturating_add(cursor.retained_bytes())
        });
        let route_bytes = self.pending_route.as_ref().map_or(0, |route| {
            nav_planner::producer::compact_route_storage_bytes(route).unwrap_or(usize::MAX)
        });
        let result_bytes = self
            .result
            .as_ref()
            .map_or(0, |result| result.retained_bytes().unwrap_or(usize::MAX));
        let many_result_bytes = self.pending_many_results.as_ref().map_or(0, |results| {
            results
                .len()
                .saturating_mul(std::mem::size_of::<BankPickTargetResult>())
        });
        for bytes in [
            target_bytes,
            request_bytes,
            cursor_bytes,
            route_bytes,
            result_bytes,
            many_result_bytes,
            self.assessing
                .as_ref()
                .map_or(0, |work| work.retained_bytes),
        ] {
            retained = retained.saturating_add(bytes);
        }
        RetainedState::clean(retained)
    }

    fn step(
        &mut self,
        ctx: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
            return outcome;
        }
        if self.timeout_fallback_due(Instant::now()) {
            self.start_timeout_fallback();
        }
        loop {
            if self.timeout_fallback_signaled() {
                self.start_timeout_fallback();
                continue;
            }
            match self.stage {
                BankPickStage::StartSearch => {
                    if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
                        return outcome;
                    }
                    if self.search_request.is_none() {
                        let Some(kind) = self.search_kind else {
                            self.search_error(BankPickSearchKind::Single);
                            continue;
                        };
                        if let Err(kind) = self.begin_search_materialization(kind) {
                            self.search_error(kind);
                            continue;
                        }
                        if self.stage == BankPickStage::MaterializeTargets {
                            if let Some(outcome) = self.consume_unit(ctx) {
                                return outcome;
                            }
                            continue;
                        }
                    }
                    let Some(request) = self.search_request.take() else {
                        self.search_error(self.search_kind.unwrap_or(BankPickSearchKind::Single));
                        continue;
                    };
                    let kind = self
                        .search_kind
                        .expect("prepared bank search retains its kind");
                    let Some(preflight) = self.current_preflight() else {
                        drop(request);
                        self.search_error(kind);
                        continue;
                    };
                    match SearchCursor::new_preflighted(
                        request,
                        self.job.request.lease.clone(),
                        Arc::clone(&self.job.request.state),
                        preflight,
                    ) {
                        Ok(cursor) => {
                            self.cursor = Some(cursor);
                            self.stage = BankPickStage::Search;
                            if let Some(outcome) = self.consume_unit(ctx) {
                                return outcome;
                            }
                        }
                        Err(_) => {
                            self.search_error(kind);
                        }
                    }
                }
                BankPickStage::MaterializeTargets => {
                    if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
                        return outcome;
                    }
                    let kind = self
                        .search_kind
                        .expect("materializing search retains its shape kind");
                    if self.build_order >= self.job.request.order.len() {
                        if self.finish_target_materialization(kind).is_err() {
                            self.search_error(kind);
                            continue;
                        }
                        self.stage = BankPickStage::StartSearch;
                    } else if self.materialize_target_or_row(kind).is_err() {
                        self.search_error(kind);
                        continue;
                    }
                    if let Some(outcome) = self.consume_unit(ctx) {
                        return outcome;
                    }
                }
                BankPickStage::Search => {
                    let step = self
                        .cursor
                        .as_mut()
                        .expect("active bank-pick search retains its cursor")
                        .advance(ctx);
                    match step {
                        CursorStep::Yielded => {
                            return self
                                .checkpoint(ctx.checkpoint())
                                .unwrap_or(StepOutcome::Yielded);
                        }
                        CursorStep::Cancelled(reason) => {
                            return self
                                .checkpoint(Checkpoint::Cancel(reason))
                                .unwrap_or(StepOutcome::Yielded);
                        }
                        CursorStep::Failed(_) => {
                            let kind = self
                                .search_kind
                                .expect("active bank-pick search retains its shape kind");
                            self.search_error(kind);
                        }
                        CursorStep::Complete(completion) => {
                            let forward_settled = completion.forward_settled();
                            if self.timeout_fallback_due(Instant::now()) {
                                drop(completion);
                                self.start_timeout_fallback();
                                continue;
                            }
                            self.cursor = None;
                            let (outcome, state) = completion.into_parts();
                            drop(state);
                            match outcome {
                                SearchOutcome::Single { route }
                                    if self.search_kind == Some(BankPickSearchKind::Mage) =>
                                {
                                    if let Ok(route) = route {
                                        self.accept_mage_route(route);
                                    }
                                    self.stage = BankPickStage::AfterRanking;
                                }
                                SearchOutcome::Single { route }
                                    if self.search_kind == Some(BankPickSearchKind::Return) =>
                                {
                                    if let Err(error) = route {
                                        self.result = Some(match error {
                                            RouteError::NoPath => {
                                                let mut result = PickResult::plain(
                                                    None,
                                                    None,
                                                    PickKind::NoCandidate,
                                                );
                                                result.failure_detail =
                                                    Some(Arc::from(BANK_RETURN_FAILURE_DETAIL));
                                                result
                                            }
                                            RouteError::BudgetExhausted => PickResult::incomplete(
                                                BANK_RETURN_FAILURE_DETAIL,
                                                Some(forward_settled),
                                            ),
                                        });
                                    }
                                    self.stage = BankPickStage::Finish;
                                }
                                SearchOutcome::Single { route } => {
                                    let index = self.job.request.first();
                                    self.result = Some(match route {
                                        Ok(route) => self.record_result(
                                            index,
                                            None,
                                            PickKind::AirFallback,
                                            Some(route),
                                        ),
                                        Err(_) => self.record_result(
                                            index,
                                            None,
                                            PickKind::AirFallback,
                                            None,
                                        ),
                                    });
                                    self.stage = BankPickStage::Finish;
                                }
                                SearchOutcome::First { search }
                                    if self.search_kind == Some(BankPickSearchKind::Mage) =>
                                {
                                    let (route, _) = search.into_routes();
                                    self.stage = BankPickStage::AfterRanking;
                                    if let Ok(route) = route {
                                        if route.ticks() < self.best_cost {
                                            let index = self
                                                .job
                                                .request
                                                .mage_candidate()
                                                .expect("Mage search has a target")
                                                .index;
                                            self.assess_candidate(index, route);
                                        }
                                    }
                                }
                                SearchOutcome::First { search } => {
                                    let is_service = self.job.request.service.is_some();
                                    let (route, _) = search.into_routes();
                                    match route {
                                        Ok(route) if is_service => {
                                            let access_tile = route.destination();
                                            const COINS: i32 = 995;
                                            let inv = &self.job.request.state.inv;
                                            let held = inv.get(&COINS).copied().unwrap_or(0);
                                            let fare = route.item_consumed(COINS, held);
                                            let cost = service_route_cost(&route).zip(fare);
                                            drop(route);
                                            if let Some(cost) = cost {
                                                self.first_access_tile = Some(access_tile);
                                                self.first_service_cost = Some(cost);
                                                self.first_order = 0;
                                                self.first_access = 0;
                                                self.stage = BankPickStage::ResolveFirst;
                                            } else {
                                                self.result = Some(PickResult::service(
                                                    ServicePickOutcome::NotSettled,
                                                ));
                                                self.stage = BankPickStage::Finish;
                                            }
                                        }
                                        Ok(route) => {
                                            let access_tile = route.destination();
                                            self.pending_route = Some(route);
                                            self.first_access_tile = Some(access_tile);
                                            self.first_order = 0;
                                            self.first_access = 0;
                                            self.stage = BankPickStage::ResolveFirst;
                                        }
                                        Err(error) if is_service => {
                                            if let Some(outcome) = service_first_route_error(error)
                                            {
                                                self.result = Some(PickResult::service(outcome));
                                                self.stage = BankPickStage::Finish;
                                            } else {
                                                self.start_service_diagnosis();
                                            }
                                        }
                                        Err(error) => {
                                            api::host_log!(
                                                api::hostlog::Category::NavEvent,
                                                api::hostlog::Level::Warn,
                                                "bank selection search refused: reason=first-access-route error={error:?} from={:?} candidates={} targets={} settled={forward_settled} budget={}",
                                                self.job.request.from,
                                                self.job.request.order.len(),
                                                self.job.request.target_count,
                                                self.job.request.target_budget(),
                                            );
                                            let mut result = self.record_result(
                                                None,
                                                None,
                                                PickKind::NoCandidate,
                                                None,
                                            );
                                            result.failure_detail = Some(Arc::from(match error {
                                                RouteError::NoPath => {
                                                    "bank selection failed: NoPath"
                                                }
                                                RouteError::BudgetExhausted => {
                                                    "bank selection failed: BudgetExhausted"
                                                }
                                            }));
                                            if error != RouteError::NoPath {
                                                self.search_preflights.journal = None;
                                                self.search_preflights.mage = None;
                                                result.refusal =
                                                    Some(WalkRefusal::SearchIncomplete {
                                                        nodes_settled: Some(forward_settled),
                                                    });
                                            }
                                            self.result = Some(result);
                                            self.stage = BankPickStage::AfterRanking;
                                        }
                                    }
                                }
                                SearchOutcome::Many { results, best } => {
                                    if let Some((target, route)) = best {
                                        drop(results);
                                        self.best_cost = route.ticks();
                                        self.first_target = Some(target);
                                        self.pending_route = Some(route);
                                        self.scan_order = 0;
                                        self.scan_target = 0;
                                        self.stage = BankPickStage::ResolveMany;
                                    } else if self.job.request.walk_generation.is_some() {
                                        drop(results);
                                        self.stage = BankPickStage::AfterRanking;
                                    } else {
                                        self.pending_many_results = Some(results);
                                        self.best_scan = 0;
                                        self.best_cost = f64::INFINITY;
                                        self.first_target = None;
                                        self.stage = BankPickStage::ResolveManyBest;
                                    }
                                }
                                SearchOutcome::UnresolvedQuestGates(gates) => {
                                    self.result =
                                        Some(PickResult::service(ServicePickOutcome::NoPath {
                                            unresolved: gates.map(Arc::from),
                                            unjudged: self.job.request.service_rows.unjudged,
                                        }));
                                    self.stage = BankPickStage::Finish;
                                }
                                SearchOutcome::ActionableQuestGates(gates) => {
                                    if let Some(gates) = gates {
                                        self.result
                                            .as_mut()
                                            .expect("journal diagnosis retains the strict failure")
                                            .prereq_gates = Some(gates.into());
                                    }
                                    self.stage = BankPickStage::Finish;
                                }
                                SearchOutcome::MissingItemReqs(_)
                                | SearchOutcome::MissingItemReqsForRoute { .. }
                                | SearchOutcome::BlockingZones(_)
                                | SearchOutcome::EntranceRequirements(_) => {
                                    unreachable!("bank-pick search returns a route outcome")
                                }
                            }
                            if forward_settled > 0 {
                                ctx.publish_progress(
                                    BankPickPhase::Search,
                                    u32::try_from(forward_settled)
                                        .expect("bank search settlement counts fit u32"),
                                    None,
                                );
                            }
                            if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
                                return outcome;
                            }
                        }
                    }
                }
                BankPickStage::ResolveFirst => {
                    let is_service = self.job.request.service.is_some();
                    let Some(target) = self.first_access_tile else {
                        self.result = Some(if is_service {
                            PickResult::service(ServicePickOutcome::NotSettled)
                        } else {
                            self.record_result(None, None, PickKind::NoCandidate, None)
                        });
                        self.stage = BankPickStage::Finish;
                        continue;
                    };
                    if self.first_order >= self.job.request.order.len() {
                        self.result = Some(if is_service {
                            PickResult::service(ServicePickOutcome::NotSettled)
                        } else {
                            self.record_result(None, Some(target), PickKind::Reachable, None)
                        });
                        self.stage = BankPickStage::Finish;
                        continue;
                    }
                    let candidate = &self.job.request.order[self.first_order];
                    match self.job.request.candidate_access(candidate) {
                        Some(tiles) if self.first_access < tiles.len() => {
                            let access_tile = tiles[self.first_access];
                            self.first_access += 1;
                            if access_tile == target {
                                if !is_service {
                                    let route =
                                        self.pending_route.take().expect("native First route");
                                    self.assess_candidate(candidate.index, route);
                                    continue;
                                }
                                self.result = Some(
                                    match (
                                        u16::try_from(candidate.index).ok(),
                                        self.first_service_cost,
                                    ) {
                                        (Some(index), Some((cost, coins_spent))) => {
                                            PickResult::service(ServicePickOutcome::Routed {
                                                index,
                                                access_tile,
                                                cost,
                                                coins_spent,
                                                unjudged: self.job.request.service_rows.unjudged,
                                            })
                                        }
                                        _ => PickResult::service(ServicePickOutcome::NotSettled),
                                    },
                                );
                                self.stage = BankPickStage::AfterRanking;
                            }
                        }
                        _ => {
                            self.first_order += 1;
                            self.first_access = 0;
                        }
                    }
                    if let Some(outcome) = self.consume_unit(ctx) {
                        return outcome;
                    }
                }
                BankPickStage::Assess => {
                    let work = self.assessing.as_mut().expect("active bank assessment");
                    #[cfg(test)]
                    let started = Instant::now();
                    let poll = work
                        .future
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()));
                    #[cfg(test)]
                    {
                        self.assessment_elapsed += started.elapsed();
                    }
                    match poll {
                        Poll::Ready((assessment, refusal)) => {
                            self.finish_assessment(assessment, refusal)
                        }
                        Poll::Pending => {
                            if let Some(outcome) = self.consume_unit(ctx) {
                                return outcome;
                            }
                        }
                    }
                }
                BankPickStage::ResolveManyBest => {
                    let result_count = self
                        .pending_many_results
                        .as_ref()
                        .expect("non-reconstructing many search retains its bounded results")
                        .len();
                    if self.best_scan >= result_count {
                        self.pending_many_results = None;
                        if self.first_target.is_some() {
                            self.scan_order = 0;
                            self.scan_target = 0;
                            self.stage = BankPickStage::ResolveMany;
                        } else {
                            self.result = Some(self.record_result(
                                self.job.request.first(),
                                None,
                                PickKind::AirFallback,
                                None,
                            ));
                            self.stage = BankPickStage::AfterRanking;
                        }
                        continue;
                    }
                    let ticks = self
                        .pending_many_results
                        .as_ref()
                        .expect("non-reconstructing many search retains its bounded results")
                        .get(self.best_scan)
                        .and_then(|result| result.as_ref().ok())
                        .map(|result| result.ticks);
                    if let Some(ticks) = ticks {
                        if ticks < self.best_cost {
                            self.best_cost = ticks;
                            self.first_target = Some(self.best_scan);
                        }
                    }
                    self.best_scan += 1;
                    if let Some(outcome) = self.consume_unit(ctx) {
                        return outcome;
                    }
                }
                BankPickStage::ResolveMany => {
                    let Some(target) = self.first_target else {
                        unreachable!("settled many-target outcome retains its target index");
                    };
                    if self.scan_order >= self.job.request.order.len() {
                        unreachable!("many-target index maps to a bank candidate");
                    }
                    let candidate = &self.job.request.order[self.scan_order];
                    self.scan_order += 1;
                    if self.job.request.bank_facts().banks()[candidate.index].routable {
                        let flat = self.scan_target;
                        self.scan_target += 1;
                        if flat == target {
                            let route = if self.job.request.walk_generation.is_some() {
                                Some(
                                    self.pending_route
                                        .take()
                                        .expect("walk search reconstructs its selected route"),
                                )
                            } else {
                                self.pending_route = None;
                                None
                            };
                            let result = self.record_result(
                                Some(candidate.index),
                                None,
                                PickKind::Reachable,
                                route,
                            );
                            self.result = Some(result);
                            self.stage = BankPickStage::AfterRanking;
                        }
                    }
                    if let Some(outcome) = self.consume_unit(ctx) {
                        return outcome;
                    }
                }
                BankPickStage::AfterRanking => {
                    // Search with the broader policy only against the Mage
                    // bank's own access tiles. It cannot qualify another bank.
                    if self.search_preflights.mage.is_some() {
                        self.search_kind = Some(BankPickSearchKind::Mage);
                        self.stage = BankPickStage::StartSearch;
                    } else if self.result.is_none() {
                        self.start_fallback_search();
                    } else if self.search_preflights.journal.is_some()
                        && self.result.as_ref().is_some_and(|result| {
                            result.kind == PickKind::NoCandidate && result.refusal.is_none()
                        })
                    {
                        self.start_journal_search();
                    } else {
                        self.stage = BankPickStage::Finish;
                    }
                }
                BankPickStage::Finish => {
                    if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
                        return outcome;
                    }
                    let _ = self
                        .result
                        .as_ref()
                        .expect("completed bank pick has a result");
                    ctx.publish_progress(BankPickPhase::Post, 1, Some(1));
                    if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
                        return outcome;
                    }
                    if self.timeout_fallback_due(Instant::now()) {
                        self.start_timeout_fallback();
                        continue;
                    }
                    self.search_preflights.primary = None;
                    self.search_preflights.fallback = None;
                    self.search_preflights.journal = None;
                    self.search_preflights.return_route = None;
                    self.search_kind = None;
                    self.search_request = None;
                    self.target_buffer = None;
                    let mut result = self
                        .result
                        .take()
                        .expect("completed bank pick retains its result");
                    if result.route.is_some() && result.nav_lease.is_none() {
                        result.nav_lease = self.lease.take();
                    }
                    return StepOutcome::Completed(result);
                }
            }
        }
    }
}

struct BankPickWorkerJob<J> {
    inner: J,
    thread_name: String,
    #[cfg(test)]
    gate: Option<BankPickStepGate>,
}

type AdmittedBankPickJob = BankPickWorkerJob<CooperativeBankPickJob>;

impl<J> BankPickWorkerJob<J> {
    fn new(name: &str, inner: J) -> Self {
        let mut thread_name = String::with_capacity("bank-pick-".len() + name.len());
        thread_name.push_str("bank-pick-");
        thread_name.push_str(name);
        Self {
            inner,
            thread_name,
            #[cfg(test)]
            gate: None,
        }
    }
}

#[cfg(test)]
struct BankPickStepGate {
    entered: std::sync::mpsc::SyncSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

impl<J> CooperativeJob for BankPickWorkerJob<J>
where
    J: CooperativeJob<Output = PickResult, Error = std::convert::Infallible, Phase = BankPickPhase>,
{
    type Output = PickResult;
    type Error = std::convert::Infallible;
    type Phase = BankPickPhase;

    fn request_thread(&self) -> Option<api::work::RequestThread<'_>> {
        Some(api::work::RequestThread::new(&self.thread_name))
    }

    fn retained(&self) -> RetainedState {
        self.inner.retained()
    }

    fn step(
        &mut self,
        context: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        let outcome = self.inner.step(context);
        #[cfg(test)]
        if let Some(gate) = self.gate.take() {
            gate.entered
                .send(())
                .expect("bank-pick worker gate receiver remains alive");
            gate.release
                .recv_timeout(Duration::from_secs(4))
                .expect("bank-pick worker gate is released before its bound");
        }
        outcome
    }
}

impl BankPickWorkerJob<CooperativeBankPickJob> {
    fn for_job(
        name: &str,
        job: BankPickJob,
        input: BankPickInput,
        preflights: BankPickPreflights,
    ) -> Self {
        Self::new(name, CooperativeBankPickJob::new(job, input, preflights))
    }
}

impl BankPickRequest {
    fn bank_facts(&self) -> &NamedBankFacts {
        self.facts
            .as_deref()
            .expect("bank request retains named-bank facts")
    }
    fn return_target(&self) -> Option<WorldTile> {
        self.native.as_ref().and_then(|native| native.return_to)
    }

    fn return_options(&self) -> FindOptions {
        let mut options = self.opts;
        options.allow_teleports = false;
        options.allow_bank_fetch = false;
        options
    }

    fn mage_candidate(&self) -> Option<&BankCandidate> {
        self.order.get(self.mage_order?)
    }

    fn options_for_bank(&self, index: usize) -> FindOptions {
        FindOptions {
            allow_wilderness: self.opts.allow_wilderness
                || self
                    .mage_candidate()
                    .is_some_and(|mage| mage.index == index),
            ..self.opts
        }
    }

    fn mage_search_options(&self) -> FindOptions {
        FindOptions {
            allow_wilderness: true,
            allow_teleports: self.native.is_none() && self.opts.allow_teleports,
            ..self.opts
        }
    }

    fn mage_search_request(&self) -> Option<SearchRequest> {
        let mage = self.mage_candidate()?;
        let options = self.mage_search_options();
        if self.native.is_some() {
            let access = self.candidate_access(mage)?;
            let mut targets = Vec::new();
            targets.try_reserve_exact(access.len()).ok()?;
            targets.extend_from_slice(access);
            Some(SearchRequest::First {
                from: self.from,
                targets: targets.into_boxed_slice(),
                fallback: Box::default(),
                options,
                avoid: Box::default(),
                max_settles: self.target_budget(),
            })
        } else {
            Some(SearchRequest::Single {
                from: self.from,
                to: self.bank_facts().banks()[mage.index].tile,
                options,
                avoid: Box::default(),
                max_settles: BANK_TARGET_BUDGET,
            })
        }
    }

    fn mage_search_shape(&self) -> Option<SearchRequestShape> {
        let mage = self.mage_candidate()?;
        let options = self.mage_search_options();
        if self.native.is_some() {
            let access = self.candidate_access(mage)?;
            (!access.is_empty()).then_some(SearchRequestShape::First {
                target_capacity: access.len(),
                fallback_capacity: 0,
                options,
                avoid_capacity: 0,
                max_settles: self.target_budget(),
            })
        } else {
            self.bank_facts().banks()[mage.index]
                .routable
                .then_some(SearchRequestShape::Single {
                    options,
                    avoid_capacity: 0,
                    max_settles: BANK_TARGET_BUDGET,
                })
        }
    }

    fn single_search_request(&self) -> Option<SearchRequest> {
        let index = self.first()?;
        let facts = self.facts.as_deref()?;
        Some(SearchRequest::Single {
            from: self.from,
            to: facts.banks()[index].tile,
            options: self.options_for_bank(index),
            avoid: Box::default(),
            max_settles: NODE_BUDGET,
        })
    }

    fn single_search_shape(&self) -> Option<SearchRequestShape> {
        let index = self.first()?;
        Some(SearchRequestShape::Single {
            options: self.options_for_bank(index),
            avoid_capacity: 0,
            max_settles: NODE_BUDGET,
        })
    }

    fn search_shape(&self, route_only: bool) -> Option<(BankPickSearchKind, SearchRequestShape)> {
        if route_only {
            return Some((BankPickSearchKind::Single, self.single_search_shape()?));
        }
        if let Some(service) = &self.service {
            let mut options = self.opts;
            options.allow_teleports = false;
            options.allow_bank_fetch = false;
            options.prefer_target_order = service.request.prefer_order;
            return Some((
                BankPickSearchKind::First,
                SearchRequestShape::First {
                    target_capacity: self.target_count,
                    fallback_capacity: 0,
                    options,
                    avoid_capacity: self.service_avoid_rects().len(),
                    max_settles: FIRST_TARGET_BUDGET,
                },
            ));
        }
        if self.native.is_some() {
            let mut options = self.opts;
            options.allow_teleports = false;
            if self.return_target().is_some() {
                options.allow_bank_fetch = false;
            }
            return Some((
                BankPickSearchKind::First,
                SearchRequestShape::First {
                    target_capacity: self.target_count,
                    fallback_capacity: 0,
                    options,
                    avoid_capacity: 0,
                    max_settles: self.target_budget(),
                },
            ));
        }
        if self.target_count == 0 {
            return if self.walk_generation.is_some() {
                Some((BankPickSearchKind::Single, self.single_search_shape()?))
            } else {
                None
            };
        }
        Some((
            BankPickSearchKind::Many,
            SearchRequestShape::Many {
                target_capacity: self.target_count,
                options: self.opts,
                avoid_capacity: 0,
                max_settles: BANK_TARGET_BUDGET,
                reconstruct_best: self.walk_generation.is_some(),
            },
        ))
    }

    fn work_input(
        &self,
        revision: u64,
        route_only: bool,
        name: &str,
    ) -> Option<(BankPickInput, BankPickPreflights)> {
        let (kind, shape) = self.search_shape(route_only)?;
        let primary = SearchCursor::preflight(shape, &self.lease, &self.state)?;
        let mage = match kind {
            BankPickSearchKind::First | BankPickSearchKind::Many => {
                match self.mage_search_shape() {
                    Some(shape) => Some(SearchCursor::preflight(shape, &self.lease, &self.state)?),
                    None => None,
                }
            }
            _ => None,
        };
        let fallback = if self.walk_generation.is_some() {
            let fallback_shape = self.single_search_shape()?;
            Some(SearchCursor::preflight(
                fallback_shape,
                &self.lease,
                &self.state,
            )?)
        } else {
            None
        };
        let return_route = if self.return_target().is_some() {
            Some(SearchCursor::preflight(
                SearchRequestShape::Single {
                    options: self.return_options(),
                    avoid_capacity: 0,
                    max_settles: NODE_BUDGET,
                },
                &self.lease,
                &self.state,
            )?)
        } else {
            None
        };
        let diagnosis = if self.service.is_some() {
            let mut options = self.opts;
            options.allow_teleports = false;
            options.allow_bank_fetch = false;
            SearchCursor::preflight(
                SearchRequestShape::UnresolvedQuestGates {
                    target_capacity: self.target_count,
                    options,
                    avoid_capacity: self.service_avoid_rects().len(),
                    max_settles: NODE_BUDGET,
                },
                &self.lease,
                &self.state,
            )
        } else {
            None
        };
        let journal = if self.native.is_some()
            && !route_only
            && self.return_target().is_none()
            && self
                .state
                .establishable
                .as_ref()
                .is_some_and(|windows| !windows.is_empty())
        {
            let mut options = self.opts;
            options.allow_teleports = false;
            Some(SearchCursor::preflight(
                SearchRequestShape::ActionableQuestGates {
                    target_capacity: self.target_count,
                    options,
                    avoid_capacity: 0,
                    max_settles: self.target_budget(),
                    relaxation: GateRelaxation::UnknownOnly,
                },
                &self.lease,
                &self.state,
            )?)
        } else {
            None
        };

        let mut base_input_bytes = std::mem::size_of::<Self>()
            .checked_add(std::mem::size_of::<ActivePick>())?
            .checked_add(std::mem::size_of::<AdmittedBankPickJob>())?
            .checked_add("bank-pick-".len().checked_add(name.len())?)?
            .checked_add(2 * std::mem::size_of::<usize>())?
            .checked_add(
                self.order
                    .capacity()
                    .checked_mul(std::mem::size_of::<BankCandidate>())?,
            )?
            .checked_add(self.state.try_shared_retained_bytes()?)?;
        if let Some(service) = &self.service {
            base_input_bytes = base_input_bytes.checked_add(
                service
                    .request
                    .eligible
                    .len()
                    .checked_mul(std::mem::size_of::<u16>())?,
            )?;
        }
        for candidate in &self.order {
            if let Some((tiles, access)) = &candidate.access {
                base_input_bytes = base_input_bytes
                    .checked_add(
                        tiles
                            .capacity()
                            .checked_mul(std::mem::size_of::<WorldTile>())?,
                    )?
                    .checked_add(access.name.as_ref().map_or(0, |name| {
                        name.len().saturating_add(2 * std::mem::size_of::<usize>())
                    }))?
                    .checked_add(access.choose.as_ref().map_or(0, |choose| {
                        choose
                            .len()
                            .saturating_add(2 * std::mem::size_of::<usize>())
                    }))?;
            }
        }

        // The preflight peak includes the co-live search, backtrace, and
        // result heap. `result_bytes` is an output bound, not another charge.
        let failure_bytes = if self.native.is_some() {
            BANK_PICK_FAILURE_BYTES
        } else {
            0
        };
        let phase_charge =
            |preflight: &SearchPreflight, retained_route: usize| -> Option<WorkCharge> {
                let reservation = preflight.reservation();
                let input_bytes = base_input_bytes
                    .checked_add(preflight.input_bytes())?
                    .checked_add(reservation.future_layout_bytes)?;
                Some(WorkCharge::new(
                    input_bytes,
                    reservation
                        .peak_bytes
                        .checked_add(failure_bytes)?
                        .checked_add(retained_route)?,
                    0,
                    0,
                ))
            };
        let primary_charge = phase_charge(&primary, 0)?;
        let assessment = if self.native.is_some() {
            Some(risk::assessment_heap_bounds()?)
        } else {
            None
        };
        let retained_assessment = assessment.as_ref().map_or(0, |bound| bound.retained_bytes);
        // A raw bank walk keeps the best strict route while ranking Mage.
        let mage_charge = match mage.as_ref() {
            Some(preflight) => {
                let retained_route = if self.walk_generation.is_some() {
                    primary.reservation().result_bytes
                } else {
                    retained_assessment
                };
                Some(phase_charge(preflight, retained_route)?)
            }
            None => None,
        };
        let fallback_charge = match fallback.as_ref() {
            Some(preflight) => Some(phase_charge(preflight, 0)?),
            None => None,
        };
        let diagnosis_charge = match diagnosis.as_ref() {
            Some(preflight) => Some(phase_charge(preflight, 0)?),
            None => None,
        };
        let return_charge = match return_route.as_ref() {
            Some(preflight) => Some(phase_charge(preflight, retained_assessment)?),
            None => None,
        };
        let journal_charge = match journal.as_ref() {
            Some(preflight) => {
                let reservation = preflight.reservation();
                // The strict failure stays live during diagnosis. Box-to-Arc
                // conversion also briefly retains both gate result allocations.
                let conversion_bytes = reservation
                    .result_bytes
                    .checked_mul(2)?
                    .checked_add(2 * std::mem::size_of::<usize>())?;
                Some(WorkCharge::new(
                    base_input_bytes
                        .checked_add(preflight.input_bytes())?
                        .checked_add(reservation.future_layout_bytes)?,
                    reservation
                        .peak_bytes
                        .max(conversion_bytes)
                        .checked_add(failure_bytes)?,
                    0,
                    0,
                ))
            }
            None => None,
        };
        let mut charge = primary_charge;
        let mut assessment_scratch_bytes = 0;
        if let Some((native, risk)) = self.native.as_ref().zip(assessment) {
            assessment_scratch_bytes = admission::risk_tables_build_peak_bytes(&native.world)?
                .checked_add(risk.peak_bytes)?;
            let future = assess_bank_route(
                Arc::clone(&native.world),
                self.lease.clone(),
                native.admission,
                None,
            );
            let route_bytes = primary.reservation().result_bytes.max(
                mage.as_ref()
                    .map_or(0, |preflight| preflight.reservation().result_bytes),
            );
            let peak = route_bytes
                .checked_add(std::mem::size_of_val(&future))?
                .checked_add(assessment_scratch_bytes)?
                .checked_add(if mage.is_some() {
                    risk.retained_bytes
                } else {
                    0
                })?;
            let assessment_charge = WorkCharge::new(base_input_bytes, peak, 0, 0);
            if assessment_charge.total_bytes()? > charge.total_bytes()? {
                charge = assessment_charge;
            }
        }
        for additional in [
            mage_charge,
            fallback_charge,
            diagnosis_charge,
            journal_charge,
            return_charge,
        ]
        .into_iter()
        .flatten()
        {
            if additional.total_bytes()? > charge.total_bytes()? {
                charge = additional;
            }
        }
        if charge.total_bytes()? > BANK_PICK_JOB_BYTES {
            return None;
        }
        Some((
            BankPickInput {
                revision: InputRevision::new(revision),
                charge,
                base_input_bytes,
                assessment_scratch_bytes,
            },
            BankPickPreflights {
                primary: Some(BankPickSearchPreflight {
                    kind,
                    token: primary,
                }),
                mage,
                fallback,
                diagnosis,
                journal,
                return_route,
            },
        ))
    }
}

impl BankPickJob {
    fn result(&self, index: Option<usize>, kind: PickKind) -> BankSelectionInput {
        BankSelectionInput {
            generation: self.generation,
            request_id: self.request.request_id,
            bank_index: index.map_or(-1, |i| i as i32),
            kind: kind as u8,
        }
    }
}
impl BankPickJob {
    fn pending_inline(self, scope: Scope, mut result: PickResult) -> PendingInlinePick {
        let selected = self
            .request
            .native
            .as_ref()
            .and_then(|_| self.request.selected(&result));
        if self.request.native.is_some()
            && selected.is_none()
            && result.refusal.is_none()
            && result.failure_detail.is_none()
        {
            result.failure_detail = Some(Arc::from("bank selection found no candidate"));
        }
        let posted = (self.request.walk_generation.is_none()
            && self.request.native.is_none()
            && self.request.service.is_none())
        .then(|| self.result(result.index, result.kind));
        let pick_receipt = if let Some(native) = &self.request.native {
            native.authority.live().then(|| {
                HostPickReceipt::Bank(
                    native.authority.clone(),
                    NativeBankPickReceipt {
                        request_id: native.authority.request_id().get(),
                        evidence: native.evidence,
                        outcome: if let Some(gates) = &result.prereq_gates {
                            BankPickOutcome::NeedsStep {
                                gates: Arc::clone(gates),
                                allow: native.prereq_allow,
                            }
                        } else if let Some(selected) = selected {
                            BankPickOutcome::Selected(selected)
                        } else if let Some(reason) = &result.refusal {
                            BankPickOutcome::Refused {
                                denial: WalkDenial {
                                    reason: reason.clone(),
                                    detail: result
                                        .assessment
                                        .as_ref()
                                        .map(|assessment| Arc::clone(&assessment.reason))
                                        .or_else(|| result.failure_detail.clone()),
                                },
                                assessment: result.assessment.clone(),
                            }
                        } else {
                            BankPickOutcome::NoCandidate {
                                detail: Arc::clone(result.failure_detail.as_ref().expect(
                                    "native no-candidate outcome retains its failure detail",
                                )),
                            }
                        },
                    },
                )
            })
        } else {
            self.request
                .service
                .as_ref()
                .and_then(|service| service_pick_receipt(service, &result))
        };
        PendingInlinePick {
            generation: self.generation,
            request_id: self.request.request_id,
            scope,
            job: Some(self),
            ticket: None,
            result,
            posted,
            pick_receipt,
        }
    }
}

fn service_pick_receipt(
    service: &NativeServicePickContext,
    result: &PickResult,
) -> Option<HostPickReceipt> {
    service.authority.live().then(|| {
        HostPickReceipt::Service(
            service.authority.clone(),
            service.evidence,
            result
                .service_outcome
                .clone()
                .unwrap_or(ServicePickOutcome::NotSettled),
        )
    })
}
fn service_pick_context(input: NativeServicePickInput) -> NativeServicePickContext {
    NativeServicePickContext {
        request: input.request,
        authority: input.authority,
        evidence: input.evidence,
    }
}
fn service_first_route_error(error: nav_planner::router::RouteError) -> Option<ServicePickOutcome> {
    match error {
        nav_planner::router::RouteError::NoPath => None,
        nav_planner::router::RouteError::BudgetExhausted => {
            Some(ServicePickOutcome::BudgetExhausted)
        }
    }
}

/// The route's cost in half ticks. The router charges half a tick for a run
/// step and whole ticks for a transport, so the sum is a whole count of half
/// ticks and `ceil` only guards the float conversion (nav-planner `router.rs`
/// module doc, checked on the real pack by `every_transport_cost_is_whole_half_ticks`).
fn service_route_cost(
    route: &nav_planner::router::CompactRoute,
) -> Option<api::service_pick::RouteCost> {
    route_cost_from_ticks(route.ticks())
}

fn route_cost_from_ticks(ticks: f64) -> Option<api::service_pick::RouteCost> {
    let half_ticks = ticks * 2.0;
    if !half_ticks.is_finite() || !(0.0..=f64::from(u32::MAX)).contains(&half_ticks) {
        return None;
    }
    Some(api::service_pick::RouteCost::from_half_ticks(
        half_ticks.ceil() as u32,
    ))
}

fn pending_service_pick(
    generation: u64,
    request_id: u64,
    scope: Scope,
    service: NativeServicePickContext,
    outcome: ServicePickOutcome,
) -> PendingInlinePick {
    let result = PickResult::service(outcome);
    let pick_receipt = service_pick_receipt(&service, &result);
    PendingInlinePick {
        generation,
        request_id,
        scope,
        job: None,
        ticket: None,
        result,
        posted: None,
        pick_receipt,
    }
}

impl BankPickRequest {
    fn allow_air_fallback(&self) -> bool {
        self.native
            .as_ref()
            .is_some_and(|native| native.allow_air_fallback)
    }

    fn target_budget(&self) -> usize {
        if self.allow_air_fallback() {
            BANK_TARGET_BUDGET
        } else {
            NODE_BUDGET
        }
    }

    fn first(&self) -> Option<usize> {
        self.order.first().map(|candidate| candidate.index)
    }
    fn service_avoid_rects(&self) -> &[AvoidRect] {
        self.exclusions
            .as_deref()
            .map_or(&[], |exclusions| exclusions.avoid.as_slice())
    }
    fn candidate_access<'a>(&'a self, candidate: &'a BankCandidate) -> Option<&'a [WorldTile]> {
        match self.service.as_ref().map(|service| &service.request.facts) {
            Some(ServiceFacts::ShopKeeper(facts)) => {
                facts.rows().get(candidate.index).map(|row| row.access())
            }
            Some(ServiceFacts::GroundSpawn(_)) => {
                let stands = self.service_rows.ground_stands.as_ref()?;
                Some(stands.access(u16::try_from(candidate.index).ok()?))
            }
            Some(ServiceFacts::Bank(_)) | None => {
                candidate.access.as_ref().map(|(tiles, _)| tiles.as_slice())
            }
        }
    }

    fn route_key(
        &self,
        index: usize,
    ) -> (
        WorldTile,
        i32,
        bool,
        bool,
        bool,
        nav_planner::zones::ZoneExempt,
    ) {
        (
            self.bank_facts().banks()[index].tile,
            0,
            self.opts.allow_teleports,
            self.options_for_bank(index).allow_wilderness,
            self.opts.allow_bank_fetch,
            self.opts.zones,
        )
    }

    fn route_target(&self, index: usize) -> WorldTile {
        self.order
            .iter()
            .find(|candidate| candidate.index == index)
            .and_then(|candidate| {
                candidate.access.as_ref().and_then(|(tiles, _)| {
                    // Timeout fallback remains candidate order, not a
                    // reachability claim. Normal native ranking routes all tiles.
                    tiles.iter().copied().min_by_key(|tile| {
                        (
                            *tile != self.bank_facts().banks()[index].tile,
                            tile.level != self.from.level,
                            bank_air_distance(self.from, *tile),
                            tile.x,
                            tile.z,
                        )
                    })
                })
            })
            .unwrap_or(self.bank_facts().banks()[index].tile)
    }

    fn selected(&self, result: &PickResult) -> Option<SelectedBank> {
        let candidate = result
            .index
            .and_then(|index| self.order.iter().find(|candidate| candidate.index == index))?;
        let kind = result.kind;
        let access_tile = result.access_tile;
        let index = candidate.index;
        let bank_index = u16::try_from(index).ok()?;
        if bank_index == u16::MAX {
            return None;
        }
        if kind == PickKind::AirFallback {
            if !self.allow_air_fallback() {
                return None;
            }
            return Some(SelectedBank {
                bank_index,
                access_tile: self.bank_facts().banks()[index].air_tile(),
                kind: NativePickKind::AirFallback,
                access: None,
                assessment: None,
            });
        }
        let (tiles, access) = candidate.access.as_ref()?;
        let access_tile = match (kind, access_tile) {
            (PickKind::Reachable, Some(tile)) if tiles.contains(&tile) => tile,
            (PickKind::NearShortcut, None) if self.allow_air_fallback() => self.route_target(index),
            _ => return None,
        };
        Some(SelectedBank {
            bank_index,
            access_tile,
            kind: match kind {
                PickKind::NearShortcut => NativePickKind::NearShortcut,
                PickKind::Reachable => NativePickKind::Reachable,
                PickKind::NoCandidate | PickKind::AirFallback => return None,
            },
            access: Some(Arc::new(access.clone())),
            assessment: result.assessment.clone(),
        })
    }
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
impl BankPickRequest {
    fn legacy_fallback(&self, world: &NavWorld) -> LegacyPickResult {
        let index = self.first();
        let mut route = None;
        if self.walk_generation.is_some() {
            if let Some(index) = index {
                route = find_with(
                    &world.collision,
                    &world.graph,
                    self.from,
                    self.bank_facts().banks()[index].tile,
                    self.opts,
                    &self.state,
                )
                .ok();
            }
        }
        LegacyPickResult {
            index,
            access_tile: None,
            kind: PickKind::AirFallback,
            route,
        }
    }

    fn legacy_calculate(&self, world: &NavWorld, route_only: bool) -> LegacyPickResult {
        if route_only {
            return self.legacy_fallback(world);
        }
        if self.native.is_some() {
            let targets: Vec<_> = self
                .order
                .iter()
                .filter_map(|candidate| candidate.access.as_ref())
                .flat_map(|(tiles, _)| tiles.iter().copied())
                .collect();
            let mut opts = self.opts;
            opts.allow_teleports = false;
            return match find_first_with(
                &world.collision,
                &world.graph,
                self.from,
                &targets,
                opts,
                &self.state,
            )
            .into_route()
            {
                Ok(route) => LegacyPickResult {
                    index: self.order.iter().find_map(|candidate| {
                        candidate.access.as_ref().and_then(|(tiles, _)| {
                            tiles.contains(&route.dest).then_some(candidate.index)
                        })
                    }),
                    access_tile: Some(route.dest),
                    kind: PickKind::Reachable,
                    route: None,
                },
                Err(_) => LegacyPickResult {
                    index: None,
                    access_tile: None,
                    kind: PickKind::NoCandidate,
                    route: None,
                },
            };
        }
        let routed: Vec<_> = self
            .order
            .iter()
            .filter(|candidate| self.bank_facts().banks()[candidate.index].routable)
            .map(|candidate| candidate.index)
            .collect();
        if routed.is_empty() {
            return self.legacy_fallback(world);
        }
        let targets: Vec<_> = routed
            .iter()
            .map(|&index| self.route_target(index))
            .collect();
        let routes = find_many_with_avoid_bounded(
            &world.collision,
            &world.graph,
            self.from,
            &targets,
            self.opts,
            &self.state,
            &[],
            BANK_TARGET_BUDGET,
        );
        let mut best = None;
        let mut cost = f64::INFINITY;
        for (i, result) in routes.results().iter().enumerate() {
            if let Ok(result) = result {
                if result.ticks < cost {
                    cost = result.ticks;
                    best = Some(i);
                }
            }
        }
        if let Some(target) = best {
            let route = self.walk_generation.map(|_| {
                routes
                    .route(target)
                    .expect("a settled target has a reconstructible route")
            });
            return LegacyPickResult {
                index: Some(routed[target]),
                access_tile: None,
                kind: PickKind::Reachable,
                route,
            };
        }
        drop(routes);
        self.legacy_fallback(world)
    }
}

fn bank_air_distance(from: WorldTile, to: WorldTile) -> i64 {
    let dx = i64::from(from.x) - i64::from(to.x);
    let dz = i64::from(from.z) - i64::from(to.z);
    dx * dx + dz * dz
}

fn near_bank(from: WorldTile, bank: WorldTile) -> bool {
    from.level == bank.level && from.x.abs_diff(bank.x).max(from.z.abs_diff(bank.z)) <= 4
}

fn native_bank_access(
    world: &NavWorld,
    bank: api::named_banks::NamedBank,
) -> Option<(Vec<WorldTile>, BankStandAccess)> {
    if let Some(definition) = bank.definition {
        if let Some(operation) = definition.open_first.or(definition.object) {
            return Some((
                vec![bank.tile],
                BankStandAccess {
                    bank,
                    // Catalog object tiles are walk stands; BankMachine resolves
                    // the live object row separately at that stand.
                    stand_tile: bank.tile,
                    kind: NativeAccessKind::Booth,
                    // Object operations are resolved against the live loc row
                    // by BankMachine immediately before dispatch.
                    stand_op: 0,
                    name: Some(Arc::from(operation.name)),
                    choose: definition.choose.map(Arc::from),
                },
            ));
        }
    }
    let definition_npc = bank.definition.and_then(|definition| definition.npc);
    let stand = world
        .banks()
        .iter()
        .filter(|stand| {
            stand.tile.level == bank.tile.level
                && (stand.tile.x - bank.tile.x)
                    .abs()
                    .max((stand.tile.z - bank.tile.z).abs())
                    <= SAME_BANK
                && definition_npc.is_none_or(|wanted| {
                    matches!(
                        &stand.access,
                        nav_planner::pack::BankAccess::Npc { name, .. }
                            if name.eq_ignore_ascii_case(wanted.name)
                    )
                })
        })
        .min_by_key(|stand| {
            let kind_order = match &stand.access {
                nav_planner::pack::BankAccess::Booth { .. } => 0,
                nav_planner::pack::BankAccess::Npc { .. } => 1,
            };
            (
                kind_order,
                bank_air_distance(bank.tile, stand.tile),
                stand.tile.x,
                stand.tile.z,
            )
        });
    let Some(stand) = stand else {
        let definition = bank.definition?;
        let npc = definition.npc?;
        // Declared teller access uses the shared live NPC opener. This is
        // an approach anchor, not fabricated packed stand geometry.
        return Some((
            vec![bank.tile],
            BankStandAccess {
                bank,
                stand_tile: definition.tile,
                kind: NativeAccessKind::Teller,
                stand_op: 0,
                name: Some(Arc::from(npc.name)),
                choose: definition.choose.map(Arc::from),
            },
        ));
    };
    let access_tiles: Vec<_> =
        nav_planner::bank_fetch::bank_access_tiles(&world.collision, stand).collect();
    if access_tiles.is_empty() {
        return None;
    }
    let (kind, stand_op, name, choose) = match &stand.access {
        nav_planner::pack::BankAccess::Booth { op } => (
            NativeAccessKind::Booth,
            *op,
            Some(Arc::from(stand.name.as_str())),
            None,
        ),
        nav_planner::pack::BankAccess::Npc { name, op, choose } => (
            NativeAccessKind::Teller,
            *op,
            Some(Arc::from(name.as_str())),
            choose.as_deref().map(Arc::from).or_else(|| {
                bank.definition
                    .and_then(|definition| definition.choose.map(Arc::from))
            }),
        ),
    };
    Some((
        access_tiles,
        BankStandAccess {
            bank,
            stand_tile: stand.tile,
            kind,
            stand_op,
            name,
            choose,
        },
    ))
}

fn bank_candidates(
    world: &NavWorld,
    facts: &NamedBankFacts,
    from: WorldTile,
    state: &WorldState,
    preferences: api::named_banks::BankPreferences,
    fishing_base: Option<i32>,
    native: Option<&NativeBankPickRequest>,
) -> BankCandidates {
    let mut target_count = 0usize;
    let mut order = Vec::new();
    if let Some(native) = native {
        for &candidate in native.eligible.iter() {
            let index = usize::from(candidate);
            if index >= facts.banks().len()
                || native
                    .explicit_bank
                    .is_some_and(|explicit| usize::from(explicit) != index)
                || (!facts.banks()[index].routable && !native.allow_air_fallback)
            {
                continue;
            }
            let access = facts.banks()[index]
                .routable
                .then(|| native_bank_access(world, facts.banks()[index]))
                .flatten();
            if let Some((tiles, _)) = &access {
                target_count = target_count.saturating_add(tiles.len());
            }
            if access.is_some() || native.allow_air_fallback {
                order.push(BankCandidate { index, access });
            }
        }
    } else {
        for index in 0..facts.banks().len() {
            if !facts.banks()[index].eligible(
                |id| if id == 10 { fishing_base } else { None },
                |quest| state.quests.contains(quest),
                preferences,
            ) {
                continue;
            }
            if facts.banks()[index].routable {
                target_count = target_count.saturating_add(1);
            }
            order.push(BankCandidate {
                index,
                access: None,
            });
        }
    }
    if !native.is_some_and(|native| native.allow_air_fallback) {
        order.sort_by_key(|candidate| {
            bank_air_distance(from, facts.banks()[candidate.index].air_tile())
        });
    }
    BankCandidates {
        order,
        target_count,
    }
}
/// Candidate rows over a ground stand pool, in `eligible` order. A row with no
/// stand tile gets no target. A row with `Unknown` coverage is counted: its
/// kept stands still route, but no result over the pick is proof, because a
/// stand may be missing (outside the bake, or dropped by the row cap).
/// Returns the count of target tiles and the count of unjudged rows.
fn ground_candidates(
    stands: &nav_planner::service_pick::RowStands,
    eligible: &[u16],
    order: &mut Vec<BankCandidate>,
) -> Result<(usize, u16), ServicePickOutcome> {
    let mut target_count = 0usize;
    let mut unjudged = 0u16;
    for &index in eligible {
        if usize::from(index) >= stands.rows() {
            return Err(ServicePickOutcome::NotSettled);
        }
        if stands.coverage(index) == nav_planner::service_pick::StandCoverage::Unknown {
            unjudged = unjudged.saturating_add(1);
        }
        let access = stands.access(index);
        if access.is_empty() {
            continue;
        }
        target_count = target_count
            .checked_add(access.len())
            .ok_or(ServicePickOutcome::NotSettled)?;
        order.push(BankCandidate {
            index: usize::from(index),
            access: None,
        });
    }
    Ok((target_count, unjudged))
}

/// The result of a service pick whose eligible rows gave no target tile. With
/// every row judged, no row is usable. A row of unknown stand coverage may be
/// usable, so the absence is not proven.
fn no_target_outcome(unjudged: u16) -> ServicePickOutcome {
    if unjudged == 0 {
        ServicePickOutcome::NoCandidate
    } else {
        ServicePickOutcome::NoPath {
            unresolved: None,
            unjudged,
        }
    }
}

fn service_candidates(
    world: &NavWorld,
    request: &ServicePickRequest,
) -> Result<(BankCandidates, ServiceRows), ServicePickOutcome> {
    if request.kind != request.facts.kind() {
        return Err(ServicePickOutcome::NotSettled);
    }
    let mut order = Vec::new();
    order
        .try_reserve_exact(request.eligible.len())
        .map_err(|_| ServicePickOutcome::NotSettled)?;
    let mut target_count = 0usize;
    let mut rows = ServiceRows::default();
    match &request.facts {
        ServiceFacts::Bank(facts) => {
            for &index in request.eligible.iter() {
                let bank_index = usize::from(index);
                let Some(bank) = facts.banks().get(bank_index) else {
                    return Err(ServicePickOutcome::NotSettled);
                };
                if !bank.routable {
                    continue;
                }
                let Some((tiles, access)) = native_bank_access(world, *bank) else {
                    continue;
                };
                target_count = target_count
                    .checked_add(tiles.len())
                    .ok_or(ServicePickOutcome::NotSettled)?;
                order.push(BankCandidate {
                    index: bank_index,
                    access: Some((tiles, access)),
                });
            }
        }
        ServiceFacts::ShopKeeper(facts) => {
            for &index in request.eligible.iter() {
                let row_index = usize::from(index);
                let Some(row) = facts.rows().get(row_index) else {
                    return Err(ServicePickOutcome::NotSettled);
                };
                if row.index != index {
                    return Err(ServicePickOutcome::NotSettled);
                }
                let access = row.access();
                if access.is_empty() {
                    continue;
                }
                target_count = target_count
                    .checked_add(access.len())
                    .ok_or(ServicePickOutcome::NotSettled)?;
                order.push(BankCandidate {
                    index: row_index,
                    access: None,
                });
            }
        }
        ServiceFacts::GroundSpawn(data) => {
            let stands = world.ground_stands(data);
            if stands.rows() != data.obj_spawns().len() {
                return Err(ServicePickOutcome::NotSettled);
            }
            (target_count, rows.unjudged) =
                ground_candidates(stands, &request.eligible, &mut order)?;
            rows.ground_stands = Some(Arc::clone(stands));
        }
    }
    Ok((
        BankCandidates {
            order,
            target_count,
        },
        rows,
    ))
}

fn make_bank_pick_request(
    request_id: u64,
    lease: nav_planner::contract::NavLease,
    facts: Arc<NamedBankFacts>,
    frame: PickFrame,
    candidates: BankCandidates,
    origin: BankPickOrigin,
) -> Arc<BankPickRequest> {
    let PickFrame { from, opts, state } = frame;
    let BankCandidates {
        order,
        target_count,
    } = candidates;
    let BankPickOrigin {
        walk_generation,
        native,
        allow_mage_wilderness,
    } = origin;
    let mage_order = if allow_mage_wilderness
        && !opts.allow_wilderness
        && native
            .as_ref()
            .is_none_or(|native| native.return_to.is_none())
    {
        order.iter().position(|candidate| {
            facts.banks()[candidate.index]
                .definition
                .is_some_and(|definition| definition.setting == Some("useMageBank"))
        })
    } else {
        None
    };
    Arc::new(BankPickRequest {
        request_id,
        lease,
        facts: Some(facts),
        from,
        opts,
        state,
        timeout_fallback: AtomicBool::new(false),
        order,
        target_count,
        mage_order,
        walk_generation,
        native,
        service: None,
        exclusions: None,
        service_rows: ServiceRows::default(),
    })
}
fn make_service_pick_request(
    request_id: u64,
    lease: nav_planner::contract::NavLease,
    facts: Option<Arc<NamedBankFacts>>,
    frame: PickFrame,
    candidates: BankCandidates,
    parts: ServicePickParts,
) -> Arc<BankPickRequest> {
    let PickFrame { from, opts, state } = frame;
    let BankCandidates {
        order,
        target_count,
    } = candidates;
    let ServicePickParts {
        service_rows,
        service,
        exclusions,
    } = parts;
    Arc::new(BankPickRequest {
        request_id,
        lease,
        facts,
        from,
        opts,
        state,
        timeout_fallback: AtomicBool::new(false),
        order,
        target_count,
        mage_order: None,
        walk_generation: None,
        native: None,
        service: Some(service),
        exclusions,
        service_rows,
    })
}

pub(super) fn queue_native_bank_pick_scoped(
    slot: BankSlot<'_>,
    input: NativeBankPickInput,
    session_permissions: Option<script::native::WalkPermissions>,
) {
    let BankSlot { navs, name, .. } = slot;
    let from = input.request.from;
    let preferences = input.request.preferences;
    let request_id = input.authority.request_id().get();
    let prereq_allow = super::walk_permissions::native_prereq_allow(
        navs,
        name,
        input.request.options,
        session_permissions,
    );
    let (opts, decision) = super::walk_permissions::native_admission(
        navs,
        name,
        script::native::WalkOptions {
            allow_teleports: script::native::WalkBit::Forbid,
            ..input.request.options
        },
        session_permissions,
        false,
    );
    let (condition, off_debt, compat_v1, escape) = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .map_or((None, false, false, None), |bot| {
            (
                bot.condition.current().copied(),
                bot.walk_guard_off.is_some(),
                bot.compat_v1,
                bot.slot_escape(),
            )
        });
    let mut allow = WalkAllow::default();
    allow.food =
        super::walk_permissions::walk_arms_danger_food_guard(decision, allow.food, compat_v1);
    let mut admission = Admission::from_decision(
        decision,
        allow,
        admission::capture_excluding(
            slot.snapshot,
            slot.state.is_some_and(|state| state.map_members),
            condition.as_ref(),
            off_debt,
            slot.world.as_deref(),
            input.authority.protected_items().unwrap_or(&[]),
        ),
        0,
        compat_v1,
    );
    admission.escape = escape;
    queue_bank(
        slot,
        BankQueue {
            from,
            opts,
            admission: Some(admission),
            request_id,
            preferences,
            fishing_base: None,
            walking: false,
        },
        Some(input),
        Some(prereq_allow),
        None,
    );
}

pub(super) fn queue_native_service_pick_scoped(slot: BankSlot<'_>, input: NativeServicePickInput) {
    let BankSlot { navs, name, .. } = slot;
    if !input.authority.live() {
        return;
    }
    let from = input.request.from;
    let request_id = input.authority.request_id().get();
    let session_permissions = input.session_permissions;
    let mut options = super::walk_permissions::native_admission(
        navs,
        name,
        script::native::WalkOptions {
            allow_teleports: script::native::WalkBit::Forbid,
            ..input.request.options
        },
        session_permissions,
        false,
    )
    .0;
    options.allow_teleports = false;
    options.allow_bank_fetch = false;
    options.prefer_target_order = input.request.prefer_order;
    queue_bank(
        slot,
        BankQueue {
            from,
            opts: options,
            admission: None,
            request_id,
            preferences: BankPreferences::default(),
            fishing_base: None,
            walking: false,
        },
        None,
        None,
        Some(input),
    );
}

/// The raw native bank walk uses the slot's observed bank eligibility.
pub(super) fn queue_bank_walk_scoped(
    slot: BankSlot<'_>,
    from: WorldTile,
    fishing_base: Option<i32>,
) -> bool {
    queue_bank(
        slot,
        BankQueue {
            from,
            opts: FindOptions::default(),
            admission: None,
            request_id: 0,
            preferences: BankPreferences::default(),
            fishing_base,
            walking: true,
        },
        None,
        None,
        None,
    )
}

/// `state` borrows the observe frame's immutable gating facts.
/// Requests share that backing when no service-evidence patch is needed.
/// A patch uses a fallible private copy and never changes the cached base.
/// Allocation refusal follows the existing no-candidate admission path.
fn queue_bank(
    slot: BankSlot<'_>,
    queue: BankQueue,
    native: Option<NativeBankPickInput>,
    prereq_allow: Option<script::native::PrereqAllow>,
    mut service: Option<NativeServicePickInput>,
) -> bool {
    let BankSlot {
        navs,
        name,
        scope,
        world,
        state,
        snapshot,
    } = slot;
    let BankQueue {
        from,
        mut opts,
        admission,
        request_id,
        preferences,
        fishing_base,
        walking,
    } = queue;
    let queued_at = Instant::now();
    drain_bank_pick_cancellation(navs, name);
    drain_bank_pick_retired_owner(navs, name);
    let lease = match world.as_ref() {
        Some(world) => match nav_planner::producer::lease(world) {
            Ok(lease) => Some(lease),
            Err(error) => {
                api::host_log!(
                    api::hostlog::Category::NavEvent,
                    api::hostlog::Level::Error,
                    slot = name,
                    "bank pick navigation lease refused: {error}"
                );
                if service.is_none() && native.is_none() {
                    return false;
                }
                None
            }
        },
        None => None,
    };
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let bot = all.entry(name.to_string()).or_default();
    if walking {
        if bot.bank_fetch.is_some() {
            return false;
        }
        if let Some(active) = &bot.bank_pick.current {
            match active.job.request.walk_generation {
                None => return false,
                Some(generation) if generation == bot.route_generation => return true,
                Some(_) => {}
            }
        }
    } else if native.is_none() && (request_id == 0 || request_id <= bot.bank_pick.last_id) {
        return false;
    }
    let preferences = if walking {
        bot.bank_preferences
    } else {
        preferences
    };
    let service_exclusions = service
        .as_ref()
        .and_then(|_| bot.requested_exclusions.clone());

    let pick = &mut bot.bank_pick;
    let Some(generation) = pick.advance_generation() else {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Error,
            slot = name,
            "bank pick generation exhausted"
        );
        return false;
    };
    pick.cancel_active(Cancellation::Superseded);
    pick.pending_inline = None;
    if let Some(owner) = pick.owner_result.take() {
        debug_assert!(pick.retired_owner.is_none());
        pick.retired_owner = Some(owner);
    }
    if !walking && native.is_none() {
        pick.last_id = request_id;
    }
    pick.pick_receipt = HostPickReceipt::None;
    let facts = if let Some(native) = &native {
        Some(Arc::clone(&native.request.facts))
    } else if let Some(service) = &service {
        match &service.request.facts {
            ServiceFacts::Bank(facts) => Some(Arc::clone(facts)),
            ServiceFacts::ShopKeeper(_) | ServiceFacts::GroundSpawn(_) => None,
        }
    } else {
        world
            .as_ref()
            .and_then(|world| world.named_bank_facts().cloned())
    };
    #[cfg(test)]
    let facts = if native.is_none() && service.is_none() {
        pick.facts.clone().or(facts)
    } else {
        facts
    };
    if let Some(input) = service.as_ref() {
        if input.request.kind != input.request.facts.kind()
            || world.is_none()
            || lease.is_none()
            || state.is_none()
        {
            let service = service_pick_context(service.take().expect("service input is present"));
            pick.pending_inline = Some(Box::new(pending_service_pick(
                generation,
                request_id,
                scope,
                service,
                ServicePickOutcome::NotSettled,
            )));
            drop(all);
            poll_bank_pick(navs, name, queued_at);
            return false;
        }
    }
    let admitted = world.as_ref().zip(lease.as_ref()).and_then(|(world, _)| {
        if service.is_none() && facts.is_none() {
            return None;
        }
        let state = state
            .cloned()
            .unwrap_or_else(|| Arc::new(WorldState::empty()));
        let evidence = super::script_nav::captured_service_quests(
            bot.quest_context.as_ref(),
            snapshot,
            native.as_ref().map(|native| native.evidence),
        );
        let patched = if native.is_some() {
            super::script_nav::patch_bank_quest_evidence(
                state,
                evidence,
                bot.quest_context.as_ref(),
            )
        } else {
            super::script_nav::patch_route_quest_evidence(state, evidence).and_then(|state| {
                let reserve = service
                    .as_ref()
                    .map_or(0, |input| input.authority.route_coin_reserve());
                super::script_nav::patch_route_coin_reserve(state, reserve)
            })
        };
        patched.ok().map(|state| (world, state))
    });
    let Some((world, state)) = admitted else {
        if let Some(input) = service.take() {
            pick.pending_inline = Some(Box::new(pending_service_pick(
                generation,
                request_id,
                scope,
                service_pick_context(input),
                ServicePickOutcome::NotSettled,
            )));
            drop(all);
            poll_bank_pick(navs, name, queued_at);
            return false;
        }
        let detail: Option<Arc<str>> = native
            .as_ref()
            .map(|_| Arc::from("bank selection input unavailable"));
        let mut result = PickResult::plain(None, None, PickKind::NoCandidate);
        result.failure_detail.clone_from(&detail);
        let reason = WalkRefusal::Unknown(UnknownWhy::MissingFacts);
        result.refusal = native.as_ref().map(|_| reason.clone());
        let pick_receipt = native.as_ref().and_then(|native| {
            native.authority.live().then(|| {
                HostPickReceipt::Bank(
                    native.authority.clone(),
                    NativeBankPickReceipt {
                        request_id,
                        evidence: native.evidence,
                        outcome: BankPickOutcome::Refused {
                            denial: WalkDenial {
                                reason: reason.clone(),
                                detail: detail.clone(),
                            },
                            assessment: None,
                        },
                    },
                )
            })
        });
        let posted = (native.is_none() && !walking).then_some(BankSelectionInput {
            request_id,
            generation,
            kind: PickKind::NoCandidate as u8,
            ..Default::default()
        });
        pick.pending_inline = Some(Box::new(PendingInlinePick {
            generation,
            request_id,
            scope,
            job: None,
            ticket: None,
            result,
            posted,
            pick_receipt,
        }));
        drop(all);
        poll_bank_pick(navs, name, queued_at);
        return false;
    };
    let Some(lease) = lease else {
        unreachable!("service requests with no navigation lease were settled inline");
    };
    let from = service.as_ref().map_or_else(
        || native.as_ref().map_or(from, |native| native.request.from),
        |s| s.request.from,
    );
    let candidates = service
        .as_ref()
        .map(|service| service_candidates(world, &service.request));
    let (
        BankCandidates {
            order,
            target_count,
        },
        service_rows,
    ) = match candidates {
        Some(Ok((candidates, rows))) => (candidates, rows),
        Some(Err(outcome)) => {
            let service = service_pick_context(service.take().expect("service input is present"));
            pick.pending_inline = Some(Box::new(pending_service_pick(
                generation, request_id, scope, service, outcome,
            )));
            drop(all);
            poll_bank_pick(navs, name, queued_at);
            return false;
        }
        None => (
            bank_candidates(
                world,
                facts
                    .as_deref()
                    .expect("bank requests retain named-bank facts"),
                from,
                &state,
                preferences,
                fishing_base,
                native.as_ref().map(|native| &native.request),
            ),
            ServiceRows::default(),
        ),
    };
    opts.essence = bot.traveller.essence();
    let first = order.first().map(|candidate| candidate.index);
    let generation = pick.generation;
    let walk_generation = if walking && first.is_some() {
        bot.route_generation = bot.route_generation.wrapping_add(1);
        bot.walk_request_id = 0;
        bot.supersede_walk_route_work();
        Some(bot.route_generation)
    } else {
        None
    };
    let allow_mage_wilderness = if walking {
        preferences.use_mage_bank
    } else {
        native
            .as_ref()
            .is_some_and(|input| input.request.allow_mage_wilderness)
    };
    let native_context = native.map(|native| NativePickContext {
        authority: native.authority,
        evidence: native.evidence,
        allow_air_fallback: native.request.allow_air_fallback,
        return_to: native.request.return_to,
        prereq_allow: prereq_allow
            .expect("native admission captures its original prerequisite grants"),
        admission: Admission {
            generation,
            ..admission.expect("native bank request retains its risk admission")
        },
        world: Arc::clone(world),
    });
    let request = if let Some(input) = service {
        opts.allow_teleports = false;
        opts.allow_bank_fetch = false;
        opts.prefer_target_order = input.request.prefer_order;
        make_service_pick_request(
            request_id,
            lease,
            facts,
            PickFrame { from, opts, state },
            BankCandidates {
                order,
                target_count,
            },
            ServicePickParts {
                service_rows,
                service: service_pick_context(input),
                exclusions: service_exclusions,
            },
        )
    } else {
        make_bank_pick_request(
            request_id,
            lease,
            facts.expect("bank requests retain named-bank facts"),
            PickFrame { from, opts, state },
            BankCandidates {
                order,
                target_count,
            },
            BankPickOrigin {
                walk_generation,
                native: native_context,
                allow_mage_wilderness,
            },
        )
    };
    let near_index = if request.allow_air_fallback() {
        request
            .order
            .iter()
            .find(|candidate| candidate.access.is_some())
            .map(|candidate| candidate.index)
    } else {
        first
    };
    let near = request.service.is_none()
        && (request.native.is_none()
            || request.native.as_ref().is_some_and(|native| {
                native.allow_air_fallback && !native.admission.decision.enforce
            }))
        && near_index.is_some_and(|index| near_bank(from, request.route_target(index)));
    let deadline =
        (request.service.is_some() || !near).then_some(queued_at + BANK_SELECTION_WINDOW);
    let job = BankPickJob {
        generation,
        request,
        deadline,
    };
    if let Some(escape) = job
        .request
        .native
        .as_ref()
        .and_then(|native| native.admission.escape)
        .filter(|escape| admission::escape_live(*escape))
    {
        let mut result = PickResult::plain(None, None, PickKind::NoCandidate);
        result.refusal = Some(WalkRefusal::EscapeInProgress);
        result.failure_detail = Some(Arc::from(admission::escape_reason(escape)));
        bot.bank_pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
        drop(all);
        poll_bank_pick(navs, name, queued_at);
        return false;
    }
    if job.request.service.is_some() && (first.is_none() || target_count == 0) {
        let outcome = no_target_outcome(job.request.service_rows.unjudged);
        bot.bank_pick.pending_inline = Some(Box::new(
            job.pending_inline(scope, PickResult::service(outcome)),
        ));
        drop(all);
        poll_bank_pick(navs, name, queued_at);
        return false;
    }
    let native_without_targets =
        job.request.native.is_some() && !job.request.allow_air_fallback() && target_count == 0;
    let inline_kind = if first.is_none() || native_without_targets {
        Some(PickKind::NoCandidate)
    } else if near && !walking {
        Some(PickKind::NearShortcut)
    } else if target_count == 0 && !walking {
        Some(PickKind::AirFallback)
    } else {
        None
    };
    if let Some(kind) = inline_kind {
        let index = match kind {
            PickKind::NoCandidate => None,
            PickKind::NearShortcut => near_index,
            _ => first,
        };
        bot.bank_pick.pending_inline = Some(Box::new(
            job.pending_inline(scope, PickResult::plain(index, None, kind)),
        ));
        drop(all);
        poll_bank_pick(navs, name, queued_at);
        return first.is_some();
    }
    if walking {
        bot.requested_route = first.map(|index| job.request.route_key(index));
    }
    let Some((input, preflights)) = job.request.work_input(generation, near, name) else {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Warn,
            slot = name,
            "bank pick request exceeds the bounded work charge"
        );
        let result = if job.request.service.is_some() {
            PickResult::service(ServicePickOutcome::NotSettled)
        } else if job.request.native.is_some() {
            PickResult::incomplete("bank selection work charge unavailable", None)
        } else {
            PickResult::plain(None, None, PickKind::NoCandidate)
        };
        bot.bank_pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
        drop(all);
        poll_bank_pick(navs, name, queued_at);
        return false;
    };
    bot.bank_pick.current = Some(ActivePick {
        job: job.clone(),
        scope,
        deadline,
        ticket: None,
        cancellation: None,
        pending_job: Some(Box::new(BankPickWorkerJob::for_job(
            name, job, input, preflights,
        ))),
        submitting: false,
        capacity_sequence: None,
        owner_result_full: false,
        #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
        last_submission_refusal: None,
    });
    drop(all);
    submit_pending_bank_pick(navs, name, scope, true)
}

pub(super) fn drain_bank_pick_cancellation(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
) {
    let pending = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get_mut(name)
        .and_then(|bot| bot.bank_pick.pending_cancel.take());
    if let Some((mut cancellation, reason)) = pending {
        let _ = cancellation.abandon(reason);
    }
}

pub(super) fn drain_bank_pick_retired_owner(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
) {
    let retired = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get_mut(name)
        .and_then(|bot| bot.bank_pick.retired_owner.take());
    drop(retired);
}

fn submit_pending_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    force: bool,
) -> bool {
    let Ok(shared) = WorkService::shared() else {
        return false;
    };
    submit_pending_bank_pick_with_service(navs, name, scope, force, &shared)
}

fn submit_pending_bank_pick_with_service(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    force: bool,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
) -> bool {
    drain_bank_pick_cancellation(navs, name);
    drain_bank_pick_retired_owner(navs, name);
    let observed_capacity = shared.lock().publications().capacity().sequence();
    let Some((generation, request_id, job)) = ({
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        let Some(bot) = all.get_mut(name) else {
            return false;
        };
        let Some(active) = bot.bank_pick.current.as_mut() else {
            return false;
        };
        if active.scope != scope
            || active.ticket.is_some()
            || active.submitting
            || active.pending_job.is_none()
            || (!force && active.capacity_sequence == Some(observed_capacity))
        {
            return false;
        }
        active.submitting = true;
        Some((
            active.job.generation,
            active.job.request.request_id,
            active.pending_job.take().expect("checked pending job"),
        ))
    }) else {
        return false;
    };

    enum Attempt {
        Accepted(WorkTicket<BankPickSpec>, WorkCancellation<BankPickSpec>),
        Refused(SubmissionRefusal, Box<AdmittedBankPickJob>, PublishSequence),
        IdentityFailed(Box<AdmittedBankPickJob>, api::identity::IdentityError),
    }
    let attempt = {
        let mut service = shared.lock();
        let before = service.publications().capacity().sequence();
        match service.mint_identity(scope, None) {
            Ok(identity) => {
                let conditions = ProcessConditions::new(service.incarnation());
                let input = job.inner.input;
                match service.try_submit::<BankPickSpec, _>(identity, &input, *job, &conditions) {
                    Ok(ticket) => {
                        let cancellation = service
                            .cancellation_handle(ticket)
                            .expect("a freshly accepted bank-pick ticket has cancellation custody");
                        Attempt::Accepted(ticket, cancellation)
                    }
                    Err(refused) => {
                        let (reason, job) = refused.into_parts();
                        Attempt::Refused(reason, Box::new(job), before)
                    }
                }
            }
            Err(error) => Attempt::IdentityFailed(job, error),
        }
    };

    let mut accepted_to_abandon: Option<WorkCancellation<BankPickSpec>> = None;
    let mut submission_ok = false;
    {
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        if let Some(bot) = all.get_mut(name) {
            let pick = &mut bot.bank_pick;
            let current = pick.current.as_mut().filter(|active| {
                active.job.generation == generation
                    && active.job.request.request_id == request_id
                    && active.scope == scope
                    && active.submitting
            });
            match attempt {
                Attempt::Accepted(ticket, cancellation) => {
                    if let Some(active) = current {
                        active.ticket = Some(BankPickTicketRef::from_ticket(ticket));
                        active.cancellation = Some(cancellation);
                        active.submitting = false;
                        active.capacity_sequence = None;
                        #[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
                        {
                            active.last_submission_refusal = None;
                        }
                        submission_ok = true;
                    } else {
                        accepted_to_abandon = Some(cancellation);
                    }
                }
                Attempt::Refused(reason, job, before) => {
                    if let Some(active) = current {
                        if reason == SubmissionRefusal::Full {
                            active.pending_job = Some(job);
                            active.submitting = false;
                            active.capacity_sequence = Some(before);
                            #[cfg(any(
                                test,
                                all(feature = "live-harness", feature = "test-support")
                            ))]
                            {
                                active.last_submission_refusal = Some(reason);
                            }
                            submission_ok = true;
                        } else {
                            let job = active.job.clone();
                            let result = if job.request.service.is_some() {
                                PickResult::service(ServicePickOutcome::NotSettled)
                            } else if job.request.native.is_some() {
                                PickResult::incomplete(reason.to_string(), None)
                            } else {
                                PickResult::plain(None, None, PickKind::NoCandidate)
                            };
                            pick.current = None;
                            pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
                            api::host_log!(
                                api::hostlog::Category::NavEvent,
                                api::hostlog::Level::Warn,
                                slot = name,
                                "bank pick work admission refused: {reason:?}"
                            );
                        }
                    }
                }
                Attempt::IdentityFailed(_job, error) => {
                    if let Some(active) = current {
                        let job = active.job.clone();
                        let result = if job.request.service.is_some() {
                            PickResult::service(ServicePickOutcome::NotSettled)
                        } else if job.request.native.is_some() {
                            PickResult::incomplete(error.to_string(), None)
                        } else {
                            PickResult::plain(None, None, PickKind::NoCandidate)
                        };
                        pick.current = None;
                        pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
                        api::host_log!(
                            api::hostlog::Category::NavEvent,
                            api::hostlog::Level::Warn,
                            slot = name,
                            "bank pick work identity refused: {error}"
                        );
                    }
                }
            }
        } else if let Attempt::Accepted(_, cancellation) = attempt {
            accepted_to_abandon = Some(cancellation);
        }
    }
    if let Some(mut cancellation) = accepted_to_abandon {
        let _ = cancellation.abandon(Cancellation::ScopeInvalidated);
    }
    drain_bank_pick_cancellation(navs, name);
    submission_ok
}

enum BankPickTerminal {
    Pending,
    Completed(usize),
    Failed,
    Cancelled,
    InvalidResultSize,
    LedgerError(api::work::LedgerError),
}

fn active_ticket_matches(
    active: &ActivePick,
    scope: Scope,
    generation: u64,
    request_id: u64,
    ticket: WorkTicket<BankPickSpec>,
) -> bool {
    active.scope == scope
        && active.job.generation == generation
        && active.job.request.request_id == request_id
        && active.ticket.map(BankPickTicketRef::ticket) == Some(ticket)
}

fn restore_pending_inline(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    pending: Box<PendingInlinePick>,
) {
    let mut pending = Some(pending);
    {
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        if let Some(bot) = all.get_mut(name) {
            let pick = &mut bot.bank_pick;
            if pick.generation
                == pending
                    .as_ref()
                    .expect("the pending result is not moved yet")
                    .generation
                && pick.pending_inline.is_none()
            {
                pick.pending_inline = pending.take();
            }
        }
    }
    drop(pending);
}

fn pending_owner_result(
    pending: PendingInlinePick,
    reservation: nav_planner::producer::OwnerResultReservation,
) -> (
    PickCommit,
    Arc<nav_planner::producer::OwnerResult<PickResult>>,
) {
    let PendingInlinePick {
        generation,
        request_id,
        scope,
        job,
        ticket,
        result,
        posted,
        pick_receipt,
    } = pending;
    let owner = match ticket {
        Some(ticket) => {
            let ticket = ticket.ticket();
            result.into_owner_result(ticket.identity(), ticket.revision(), reservation)
        }
        None => reservation.hold(result),
    };
    (
        PickCommit {
            generation,
            request_id,
            scope,
            job,
            ticket,
            posted,
            pick_receipt,
        },
        owner,
    )
}

fn set_active_owner_result_full(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    generation: u64,
    request_id: u64,
    ticket: WorkTicket<BankPickSpec>,
    full: bool,
) -> bool {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(active) = all
        .get_mut(name)
        .and_then(|bot| bot.bank_pick.current.as_mut())
        .filter(|active| active_ticket_matches(active, scope, generation, request_id, ticket))
    else {
        return false;
    };
    let first_refusal = full && !active.owner_result_full;
    active.owner_result_full = full;
    first_refusal
}

fn bank_pick_result_within_bound(bytes: usize) -> bool {
    bytes <= nav_planner::producer::OWNER_RESULT_MAX_BYTES
}

fn bank_pick_result_bytes(result: &PickResult) -> Option<usize> {
    result
        .owner_result_bytes()
        .filter(|&bytes| bank_pick_result_within_bound(bytes))
}

fn bank_pick_terminal(
    ticket: WorkTicket<BankPickSpec>,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
) -> Option<BankPickTerminal> {
    let service = shared.lock();
    Some(match service.borrow_terminal(&ticket) {
        Ok(None) => BankPickTerminal::Pending,
        Ok(Some(Settlement::Completed(result))) => bank_pick_result_bytes(result).map_or(
            BankPickTerminal::InvalidResultSize,
            BankPickTerminal::Completed,
        ),
        Ok(Some(Settlement::Failed(_))) => BankPickTerminal::Failed,
        Ok(Some(Settlement::Cancelled(_))) => BankPickTerminal::Cancelled,
        Err(error) => BankPickTerminal::LedgerError(error),
    })
}

fn publish_pending_inline(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
) {
    let pending = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get_mut(name)
        .and_then(|bot| bot.bank_pick.pending_inline.take());
    let Some(pending) = pending else {
        return;
    };
    let Some(bytes) = pending.result.owner_result_bytes() else {
        restore_pending_inline(navs, name, pending);
        return;
    };
    match nav_planner::producer::OwnerResultLedger::shared().try_reserve_bytes(bytes) {
        Ok(reservation) => {
            let (commit, owner) = pending_owner_result(*pending, reservation);
            apply_bank_pick_result(navs, name, commit, owner);
        }
        Err(nav_planner::producer::OwnerResultRefusal::Full { .. })
        | Err(nav_planner::producer::OwnerResultRefusal::TooLarge { .. })
        | Err(nav_planner::producer::OwnerResultRefusal::SizeOverflow) => {
            restore_pending_inline(navs, name, pending);
        }
    }
}

fn expire_bank_pick_deadline(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    now: Instant,
) {
    let mut all = navs.lock().expect("navigation state mutex is not poisoned");
    let Some(bot) = all.get_mut(name) else {
        return;
    };
    let pick = &mut bot.bank_pick;
    let Some(active) = pick.current.as_mut() else {
        return;
    };
    if active.deadline.is_some_and(|deadline| now >= deadline) {
        active.deadline = None;
        active
            .job
            .request
            .timeout_fallback
            .store(true, Ordering::Release);
        if active.ticket.is_none() && active.job.request.walk_generation.is_none() {
            let job = active.job.clone();
            let scope = active.scope;
            let result = if job.request.service.is_some() {
                PickResult::service(ServicePickOutcome::NotSettled)
            } else if job.request.native.is_some() {
                PickResult::incomplete(BANK_SELECTION_TIMEOUT_DETAIL, None)
            } else {
                let index = job.request.first();
                let kind = if index.is_none() {
                    PickKind::NoCandidate
                } else {
                    PickKind::AirFallback
                };
                PickResult::plain(index, None, kind)
            };
            pick.cancel_active(Cancellation::Superseded);
            pick.pending_inline = Some(Box::new(job.pending_inline(scope, result)));
        }
    }
}

fn apply_bank_pick_result(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    commit: PickCommit,
    owner: Arc<nav_planner::producer::OwnerResult<PickResult>>,
) {
    drain_bank_pick_retired_owner(navs, name);
    let mut completed_active = None;
    let mut retired_owner = None;
    let mut route_rejected = false;
    {
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        let Some(bot) = all.get_mut(name) else {
            return;
        };
        let current = {
            let pick = &bot.bank_pick;
            if pick.generation != commit.generation {
                return;
            }
            match commit.ticket {
                Some(ticket) => pick.current.as_ref().is_some_and(|active| {
                    active_ticket_matches(
                        active,
                        commit.scope,
                        commit.generation,
                        commit.request_id,
                        ticket.ticket(),
                    )
                }),
                None => pick.current.is_none(),
            }
        };
        if !current {
            return;
        }
        if let Some(job) = commit
            .job
            .as_ref()
            .filter(|job| job.request.walk_generation.is_some())
        {
            let route_generation = job
                .request
                .walk_generation
                .expect("the job was filtered to walking requests above");
            let route_is_current = route_generation == bot.route_generation
                && bot.walk_request_id == 0
                && bot.requested_route
                    == job
                        .request
                        .first()
                        .map(|index| job.request.route_key(index));
            if !route_is_current {
                route_rejected = true;
            } else {
                let applied = if let Some(plan) = owner.value().plan.as_ref() {
                    let Some(ticket_ref) = commit.ticket else {
                        return;
                    };
                    let ticket = ticket_ref.ticket();
                    let custody: Arc<dyn std::any::Any + Send + Sync> = owner.clone();
                    let route = crate::walk_plan::RoutePath::compact(
                        plan.lease.clone(),
                        job.request.lease.clone(),
                        Arc::clone(&custody),
                        None,
                    );
                    bot.publish_compact_route(
                        route_generation,
                        0,
                        ticket.identity(),
                        ticket.revision(),
                        job.request.opts.allow_teleports,
                        super::script_nav::CompactRouteHandover {
                            route,
                            pending: None,
                            custody,
                            quest_evidence: job.request.state.quest_evidence.clone(),
                        },
                    )
                } else {
                    bot.publish_route(
                        route_generation,
                        0,
                        job.request.opts.allow_teleports,
                        super::RouteOutcome::NoPath,
                    );
                    true
                };
                route_rejected = !applied;
            }
        }
        let pick = &mut bot.bank_pick;
        if let Some(ticket_ref) = commit.ticket {
            let ticket = ticket_ref.ticket();
            let matches = pick.current.as_ref().is_some_and(|active| {
                active_ticket_matches(
                    active,
                    commit.scope,
                    commit.generation,
                    commit.request_id,
                    ticket,
                )
            });
            if matches {
                completed_active = pick.current.take();
            } else {
                return;
            }
        }
        if !route_rejected {
            retired_owner = pick.owner_result.replace(Arc::clone(&owner));
            if let Some(posted) = commit.posted {
                pick.posted = posted;
            }
            if let Some(pick_receipt) = commit.pick_receipt {
                pick.pick_receipt = pick_receipt;
            }
        }
    }
    drop(completed_active);
    drop(retired_owner);
    if route_rejected {
        drop(owner);
        return;
    }
    if let Some((assessment, native)) = owner.value().assessment.as_deref().zip(
        commit
            .job
            .as_ref()
            .and_then(|job| job.request.native.as_ref()),
    ) {
        if native.authority.live() {
            admission::log(Some(name), assessment, native.admission.compat_v1);
        }
    }
    drain_bank_pick_cancellation(navs, name);
}

fn active_bank_pick_is_current(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    generation: u64,
    request_id: u64,
    ticket: WorkTicket<BankPickSpec>,
) -> bool {
    navs.lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .and_then(|bot| bot.bank_pick.current.as_ref())
        .is_some_and(|active| active_ticket_matches(active, scope, generation, request_id, ticket))
}

fn reserve_bank_pick_result(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    job: &BankPickJob,
    ticket: WorkTicket<BankPickSpec>,
    bytes: usize,
    ledger: &nav_planner::producer::OwnerResultLedger,
) -> Option<nav_planner::producer::OwnerResultReservation> {
    let generation = job.generation;
    let request_id = job.request.request_id;
    if !active_bank_pick_is_current(navs, name, scope, generation, request_id, ticket) {
        return None;
    }
    match ledger.try_reserve_bytes(bytes) {
        Ok(reservation) => {
            set_active_owner_result_full(navs, name, scope, generation, request_id, ticket, false);
            Some(reservation)
        }
        Err(nav_planner::producer::OwnerResultRefusal::Full { .. }) => {
            set_active_owner_result_full(navs, name, scope, generation, request_id, ticket, true);
            None
        }
        Err(nav_planner::producer::OwnerResultRefusal::TooLarge { .. })
        | Err(nav_planner::producer::OwnerResultRefusal::SizeOverflow) => {
            if retire_active_bank_pick(navs, name, scope, generation, request_id, ticket) {
                api::host_log!(
                    api::hostlog::Category::NavEvent,
                    api::hostlog::Level::Error,
                    slot = name,
                    "bank pick result exceeds its per-result bound or overflows size accounting"
                );
            }
            None
        }
    }
}

fn retire_active_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    generation: u64,
    request_id: u64,
    ticket: WorkTicket<BankPickSpec>,
) -> bool {
    let retired = {
        let mut all = navs.lock().expect("navigation state mutex is not poisoned");
        let Some(bot) = all.get_mut(name) else {
            return false;
        };
        if bot.bank_pick.current.as_ref().is_some_and(|active| {
            active_ticket_matches(active, scope, generation, request_id, ticket)
        }) {
            bot.bank_pick.current.take()
        } else {
            None
        }
    };
    let removed = retired.is_some();
    drop(retired);
    removed
}

fn publish_work_pick_result(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    job: BankPickJob,
    ticket: WorkTicket<BankPickSpec>,
    result: PickResult,
    reservation: nav_planner::producer::OwnerResultReservation,
) {
    let mut pending = job.pending_inline(scope, result);
    pending.ticket = Some(BankPickTicketRef::from_ticket(ticket));
    let (commit, owner) = pending_owner_result(pending, reservation);
    apply_bank_pick_result(navs, name, commit, owner);
}

fn publish_failed_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    job: BankPickJob,
    ticket: WorkTicket<BankPickSpec>,
    ledger: &nav_planner::producer::OwnerResultLedger,
) {
    let result = if job.request.service.is_some() {
        PickResult::service(ServicePickOutcome::NotSettled)
    } else if job.request.native.is_some() {
        PickResult::incomplete("bank selection work did not settle", None)
    } else {
        PickResult::plain(None, None, PickKind::NoCandidate)
    };
    let Some(bytes) = result.owner_result_bytes() else {
        return;
    };
    let Some(reservation) =
        reserve_bank_pick_result(navs, name, scope, &job, ticket, bytes, ledger)
    else {
        return;
    };
    publish_work_pick_result(navs, name, scope, job, ticket, result, reservation);
}

fn consume_failed_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    job: BankPickJob,
    ticket: WorkTicket<BankPickSpec>,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    ledger: &nav_planner::producer::OwnerResultLedger,
) {
    let is_service = job.request.service.is_some();
    let result = if is_service {
        PickResult::service(ServicePickOutcome::NotSettled)
    } else if job.request.native.is_some() {
        PickResult::incomplete("bank selection work did not settle", None)
    } else {
        PickResult::plain(None, None, PickKind::NoCandidate)
    };
    let Some(bytes) = result.owner_result_bytes() else {
        return;
    };
    let Some(reservation) =
        reserve_bank_pick_result(navs, name, scope, &job, ticket, bytes, ledger)
    else {
        return;
    };
    let settlement = {
        let mut service = shared.lock();
        service.consume(&ticket)
    };
    match settlement {
        Ok(Settlement::Failed(_)) => {
            publish_work_pick_result(navs, name, scope, job, ticket, result, reservation);
        }
        Ok(Settlement::Cancelled(_)) if is_service => {
            drop(reservation);
            let _ = retire_active_bank_pick(
                navs,
                name,
                scope,
                job.generation,
                job.request.request_id,
                ticket,
            );
        }
        Ok(Settlement::Cancelled(_)) => {
            publish_work_pick_result(navs, name, scope, job, ticket, result, reservation);
        }
        Ok(Settlement::Completed(_)) => {
            drop(reservation);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Error,
                slot = name,
                "bank pick terminal changed after failure observation"
            );
            let _ = retire_active_bank_pick(
                navs,
                name,
                scope,
                job.generation,
                job.request.request_id,
                ticket,
            );
        }
        Err(error) => {
            drop(reservation);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Warn,
                slot = name,
                "bank pick terminal could not be consumed: {error:?}"
            );
            let _ = retire_active_bank_pick(
                navs,
                name,
                scope,
                job.generation,
                job.request.request_id,
                ticket,
            );
        }
    }
}

fn consume_completed_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    scope: Scope,
    completed: CompletedPick,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    ledger: &nav_planner::producer::OwnerResultLedger,
) {
    let CompletedPick { job, ticket, bytes } = completed;
    let Some(reservation) =
        reserve_bank_pick_result(navs, name, scope, &job, ticket, bytes, ledger)
    else {
        return;
    };
    let settlement = {
        let mut service = shared.lock();
        service.consume(&ticket)
    };
    match settlement {
        Ok(Settlement::Completed(result)) if result.owner_result_bytes() == Some(bytes) => {
            publish_work_pick_result(navs, name, scope, job, ticket, result, reservation);
        }
        Ok(Settlement::Completed(_)) => {
            drop(reservation);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Error,
                slot = name,
                "bank pick result size changed between borrow and consume"
            );
            let _ = retire_active_bank_pick(
                navs,
                name,
                scope,
                job.generation,
                job.request.request_id,
                ticket,
            );
        }
        Ok(Settlement::Failed(_)) => {
            drop(reservation);
            publish_failed_bank_pick(navs, name, scope, job, ticket, ledger);
        }
        Ok(Settlement::Cancelled(_)) if job.request.service.is_some() => {
            drop(reservation);
            let _ = retire_active_bank_pick(
                navs,
                name,
                scope,
                job.generation,
                job.request.request_id,
                ticket,
            );
        }
        Ok(Settlement::Cancelled(_)) => {
            drop(reservation);
            publish_failed_bank_pick(navs, name, scope, job, ticket, ledger);
        }
        Err(error) => {
            drop(reservation);
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Warn,
                slot = name,
                "bank pick terminal could not be consumed: {error:?}"
            );
            let _ = retire_active_bank_pick(
                navs,
                name,
                scope,
                job.generation,
                job.request.request_id,
                ticket,
            );
        }
    }
}

pub(super) fn poll_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    now: Instant,
) -> BankSelectionInput {
    let shared = WorkService::shared().ok();
    poll_bank_pick_inner(navs, name, now, shared.as_ref())
}

fn poll_bank_pick_inner(
    navs: &Arc<crate::SharedMutex<HashMap<String, super::NavBot>>>,
    name: &str,
    now: Instant,
    shared: Option<&Arc<parking_lot::Mutex<WorkService>>>,
) -> BankSelectionInput {
    drain_bank_pick_cancellation(navs, name);
    drain_bank_pick_retired_owner(navs, name);
    expire_bank_pick_deadline(navs, name, now);
    drain_bank_pick_cancellation(navs, name);
    let scope = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .and_then(|bot| bot.bank_pick.current.as_ref())
        .map(|active| active.scope);
    if let (Some(scope), Some(shared)) = (scope, shared) {
        let _ = submit_pending_bank_pick_with_service(navs, name, scope, false, shared);
    }
    drain_bank_pick_cancellation(navs, name);
    publish_pending_inline(navs, name);
    let active = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .and_then(|bot| bot.bank_pick.current.as_ref())
        .map(|active| {
            (
                active.scope,
                active.job.clone(),
                active.ticket.map(BankPickTicketRef::ticket),
            )
        });
    if let (Some((scope, job, Some(ticket))), Some(shared)) = (active, shared) {
        match bank_pick_terminal(ticket, shared) {
            Some(BankPickTerminal::Pending) | None => {}
            Some(BankPickTerminal::Completed(bytes)) => {
                consume_completed_bank_pick(
                    navs,
                    name,
                    scope,
                    CompletedPick { job, ticket, bytes },
                    shared,
                    nav_planner::producer::OwnerResultLedger::shared(),
                );
            }
            Some(BankPickTerminal::Failed | BankPickTerminal::Cancelled) => {
                consume_failed_bank_pick(
                    navs,
                    name,
                    scope,
                    job,
                    ticket,
                    shared,
                    nav_planner::producer::OwnerResultLedger::shared(),
                );
            }
            Some(BankPickTerminal::InvalidResultSize) => {
                if retire_active_bank_pick(
                    navs,
                    name,
                    scope,
                    job.generation,
                    job.request.request_id,
                    ticket,
                ) {
                    api::host_log!(
                        api::hostlog::Category::NavEvent,
                        api::hostlog::Level::Error,
                        slot = name,
                        "bank pick result exceeds its per-result bound or overflows size accounting"
                    );
                }
            }
            Some(BankPickTerminal::LedgerError(error)) => {
                api::host_log!(
                    api::hostlog::Category::NavEvent,
                    api::hostlog::Level::Warn,
                    slot = name,
                    "bank pick terminal was stale: {error:?}"
                );
                let _ = retire_active_bank_pick(
                    navs,
                    name,
                    scope,
                    job.generation,
                    job.request.request_id,
                    ticket,
                );
            }
        }
    }
    navs.lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .map_or_else(BankSelectionInput::default, |bot| bot.bank_pick.posted)
}

pub(super) fn dispatch_observed_bank_op(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    inventory: Option<&[(i32, i32)]>,
    req: &script::interact::InteractReq,
) -> Option<script::slot::PendingBankOp> {
    use api::interact::{ActionSpec, Interactions, OpTarget, SendResult};
    use script::interact::InteractReq;
    use script::slot::{PendingBankOp, PendingBankOpKind};

    if snapshot.bank_component_id() < 0 || !snapshot.bank_loaded() {
        return None;
    }
    let generation = snapshot.bank_session_generation();
    let inventory_count = |id| {
        inventory.map_or(0, |items| {
            items
                .iter()
                .filter(|(item_id, _)| *item_id == id)
                .map(|(_, count)| *count)
                .sum()
        })
    };
    match req {
        InteractReq::Deposit { name, id } => {
            // A selected id names exactly one bank-side item type; a noted
            // stack and the unnoted food of the same name differ by id.
            let item = snapshot.bank_side().iter().find(|item| {
                id.is_none_or(|id| item.def.id == id)
                    && obj_names
                        .and_then(|names| names.name(item.def.id))
                        .is_some_and(|actual| actual.eq_ignore_ascii_case(name))
            })?;
            let op = ops::all_op_in(&item.actions)?;
            let before_count = snapshot
                .bank_side()
                .iter()
                .filter(|row| row.def.id == item.def.id)
                .map(|row| row.count)
                .sum();
            matches!(
                Interactions::new(snapshot, driver)
                    .interact(OpTarget::Item(item), ActionSpec::Operation(op)),
                SendResult::Sent { .. }
            )
            .then(|| {
                PendingBankOp::new(
                    PendingBankOpKind::Deposit,
                    item.def.id,
                    before_count,
                    inventory_count(item.def.id),
                    generation,
                )
            })
        }
        InteractReq::Withdraw { name, action } => {
            let item = snapshot.bank().iter().find(|item| {
                obj_names
                    .and_then(|names| names.name(item.def.id))
                    .is_some_and(|actual| actual.eq_ignore_ascii_case(name))
            })?;
            let op = ops::action_op_in(&item.actions, action)?;
            let kind = if open_only_withdraw_x(&item.actions, op) {
                PendingBankOpKind::WithdrawXAction
            } else {
                PendingBankOpKind::Withdraw
            };
            let before_count = snapshot
                .bank()
                .iter()
                .filter(|row| row.def.id == item.def.id)
                .map(|row| row.count)
                .sum();
            matches!(
                Interactions::new(snapshot, driver)
                    .interact(OpTarget::Item(item), ActionSpec::Operation(op)),
                SendResult::Sent { .. }
            )
            .then(|| {
                PendingBankOp::new(
                    kind,
                    item.def.id,
                    before_count,
                    inventory_count(item.def.id),
                    generation,
                )
            })
        }
        _ => None,
    }
}

/// Counted withdrawals share the host's fenced amount-dialog continuation,
/// regardless of whether a native or compatibility caller selected the op.
pub(super) fn dispatch_observed_withdraw_x(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    inventory: Option<&[(i32, i32)]>,
    req: &script::interact::InteractReq,
) -> Option<script::slot::PendingWithdrawX> {
    use api::interact::{ActionSpec, Interactions, OpTarget, SendResult};
    let script::interact::InteractReq::WithdrawX {
        name,
        count,
        bank_item_id,
        lands_as_id,
        action,
        bank_generation,
    } = req
    else {
        return None;
    };
    if *count <= 0
        || snapshot.bank_component_id() < 0
        || !snapshot.bank_loaded()
        || snapshot.count_dialog_open()
        || snapshot.bank_session_generation() != *bank_generation
    {
        return None;
    }
    let item = snapshot.bank().iter().find(|item| {
        item.def.id == *bank_item_id
            && obj_names
                .and_then(|names| names.name(item.def.id))
                .is_some_and(|actual| actual.eq_ignore_ascii_case(name))
    })?;
    let op = ops::action_op_in(&item.actions, action)?;
    if !matches!(
        Interactions::new(snapshot, driver)
            .interact(OpTarget::Item(item), ActionSpec::Operation(op)),
        SendResult::Sent { .. }
    ) {
        return None;
    }
    let before = inventory.map_or_else(
        || {
            snapshot
                .inventory()
                .iter()
                .filter(|held| held.def.id == *lands_as_id)
                .map(|held| held.count)
                .sum::<i32>()
        },
        |rows| {
            rows.iter()
                .filter(|(id, _)| *id == *lands_as_id)
                .map(|(_, count)| *count)
                .sum::<i32>()
        },
    );
    let pending = script::slot::PendingWithdrawX::waiting_dialog(
        *lands_as_id,
        *count,
        before,
        before.saturating_add((*count).min(item.count)),
        *bank_generation,
    );
    Some(
        if matches!(*count, 1 | 5 | 10)
            && ops::withdraw_count_op_in(&item.actions, *count) == Some(op)
        {
            pending.waiting_settlement()
        } else {
            pending
        },
    )
}

/// Whether the resolved bank op is the open-only `Withdraw X` label: it
/// opens the amount dialog and cannot move inventory on its own, so the
/// accepted send *is* the result (frozen `Bank.withdraw` returns
/// `Input.invButton` → `actions.menuAction`). Every other withdraw label
/// settles on the observed delta. Label decisions themselves are the
/// kernel's ([`ops::action_op_in`], [`ops::all_op_in`],
/// [`ops::fill_click_in`]).
fn open_only_withdraw_x(actions: &[Option<String>], op: i32) -> bool {
    let index = match usize::try_from(op) {
        Ok(index) if index >= 1 => index - 1,
        _ => return false,
    };
    actions
        .get(index)
        .and_then(|label| label.as_deref())
        .is_some_and(|label| ops::normalized_action_eq(label, "Withdraw X"))
}

/// Open the bank the player stands at, by the packed stands of the one
/// bank building ([`SAME_BANK`]) nearest `here`: a teller in the scene
/// first (its packed op), then that building's booths nearest `here`
/// first, so the booth the player stands at is the one used.
pub(crate) fn open_bank_at_here<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    here: Option<(i32, i32, i32)>,
    world: Option<&NavWorld>,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    use nav_planner::pack::BankAccess;
    if let Some(world) = world {
        if !world.banks().is_empty() {
            let mut stands: Vec<&nav_planner::pack::BankStand> = world.banks().iter().collect();
            if let Some((hx, hz, hl)) = here {
                stands.sort_by_key(|s| {
                    (
                        i32::from(s.tile.level != hl),
                        (s.tile.x - hx).abs().max((s.tile.z - hz).abs()),
                    )
                });
            }
            let nearest = stands[0];
            let cluster: Vec<&nav_planner::pack::BankStand> = stands
                .iter()
                .copied()
                .filter(|s| {
                    s.tile.level == nearest.tile.level
                        && (s.tile.x - nearest.tile.x)
                            .abs()
                            .max((s.tile.z - nearest.tile.z).abs())
                            <= SAME_BANK
                })
                .collect();
            for stand in cluster
                .iter()
                .filter(|s| matches!(s.access, BankAccess::Npc { .. }))
            {
                if let BankAccess::Npc { name, op, choose } = &stand.access {
                    if open_npc_bank_at_here(
                        driver,
                        snapshot,
                        here,
                        stand.tile,
                        name,
                        *op,
                        choose.as_deref(),
                    ) {
                        return true;
                    }
                }
            }
            // `cluster` keeps the nearest-`here` order of `stands`.
            for stand in cluster
                .iter()
                .filter(|s| matches!(s.access, BankAccess::Booth { .. }))
            {
                if open_booth_stand(driver, snapshot, stand) {
                    return true;
                }
            }
            return false;
        }
    }
    let mut ix = api::interact::Interactions::new(snapshot, driver);
    for loc in snapshot.locs() {
        if let Some(op) = ops::op_slot(loc, "Use-quickly", ops::LabelMatch::Normalized) {
            return matches!(
                ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(op)),
                SendResult::Sent { .. }
            );
        }
    }
    false
}

fn open_booth_stand<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    stand: &nav_planner::pack::BankStand,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let mut ix = api::interact::Interactions::new(snapshot, driver);
    ops::booth_at(snapshot.locs(), stand.tile, None)
        .and_then(|loc| {
            ops::op_slot(loc, "Use-quickly", ops::LabelMatch::Normalized).map(|slot| {
                matches!(
                    ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(slot)),
                    SendResult::Sent { .. }
                )
            })
        })
        .unwrap_or(false)
}

fn open_npc_bank_at_here<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    here: Option<(i32, i32, i32)>,
    stand: WorldTile,
    name: &str,
    op: i32,
    choose: Option<&str>,
) -> bool {
    use api::interact::{ActionSpec, OpTarget, SendResult};
    let mut ix = api::interact::Interactions::new(snapshot, driver);
    if let Some(want) = choose.map(str::trim).filter(|s| !s.is_empty()) {
        let want = want.to_lowercase();
        if let Some(option) = snapshot
            .chat_options()
            .iter()
            .position(|row| !row.text.is_empty() && row.text.to_lowercase().contains(&want))
        {
            return matches!(
                ix.answer_choice(i32::try_from(option + 1).unwrap_or(i32::MAX)),
                SendResult::Sent { .. }
            );
        }
        if snapshot.chat_continue_component_id() >= 0 {
            return matches!(ix.continue_dialog(None), SendResult::Sent { .. });
        }
    }
    let Some(npc) = teller_pick(snapshot.npcs(), here, stand, name) else {
        return false;
    };
    let slot =
        ops::packed_op(npc, op).or_else(|| ops::op_slot(npc, "Bank", ops::LabelMatch::Normalized));
    let Some(slot) = slot else {
        return false;
    };
    matches!(
        ix.interact(OpTarget::Npc(npc), ActionSpec::Operation(slot)),
        SendResult::Sent { .. }
    )
}

/// The host teller pick for an already nav-chosen `stand`: named `name`
/// (trimmed, ASCII-folded), within [`SAME_BANK`] of the stand or 10 of the
/// player's network path head (Chebyshev, with plane mismatches infinitely
/// far); the smallest `(d_stand, d_here, index)` key wins. This is
/// BankBudget's stand policy, not `bank::npc::banker_scan`'s scene-order
/// policy.
fn teller_pick<'a>(
    npcs: &'a [api::snapshot::NpcView],
    here: Option<(i32, i32, i32)>,
    stand: WorldTile,
    name: &str,
) -> Option<&'a api::snapshot::NpcView> {
    let wanted = name.trim();
    let here = here.map(|(x, z, level)| WorldTile { x, z, level });
    let key = |npc: &api::snapshot::NpcView| {
        let d_stand = api::query::chebyshev_to(npc.network, stand);
        let d_here = here
            .map(|here| api::query::chebyshev_to(npc.network, here))
            .unwrap_or(i32::MAX);
        (d_stand, d_here, npc.index)
    };
    npcs.iter()
        .filter(|npc| {
            npc.name
                .as_deref()
                .is_some_and(|got| got.trim().eq_ignore_ascii_case(wanted))
        })
        .filter(|npc| {
            let (d_stand, d_here, ..) = key(npc);
            d_stand <= SAME_BANK || d_here <= 10
        })
        .min_by_key(|npc| key(npc))
}

#[cfg(any(test, all(target_os = "linux", feature = "test-support")))]
#[path = "script_bank_harness.rs"]
pub(crate) mod harness;

#[cfg(test)]
#[path = "script_bank_admission_tests.rs"]
mod script_bank_admission_tests;
