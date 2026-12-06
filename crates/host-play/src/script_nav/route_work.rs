use super::*;
use api::identity::Cancellation;
use api::identity::RequestId;
use api::identity::WorkIdentity;
use api::quest_progress::EvidenceStamp;
use api::work::CooperativeJob;
use api::work::InputRevision;
use api::work::RetainedState;
use api::work::StepContext;
use api::work::StepOutcome;
use api::work::WorkTicket;
use nav_planner::router::AvoidRect;
use nav_planner::router::BlockerDiagnosis;
use nav_planner::router::SearchPreflight;
use nav_planner::router::FIRST_TARGET_BUDGET;
use script::work_admission::cancellation::WorkCancellation;

#[path = "route_work/route_budget.rs"]
mod route_budget;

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

struct TextByteCounter(usize);

impl std::fmt::Write for TextByteCounter {
    fn write_str(&mut self, value: &str) -> std::fmt::Result {
        self.0 = self.0.checked_add(value.len()).ok_or(std::fmt::Error)?;
        Ok(())
    }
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
