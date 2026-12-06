//! T1-owned neutral render reservation protocol (D12 / §23 §2).
//!
//! This service owns bounded reservation metadata and per-head retained-scene
//! handles only. It creates no render thread and never borrows a `Client` or
//! world. Composition and the fork-local backend map the typed identities to
//! opaque scalar values at the client edge. The independent monotonic pump
//! must remain live while heads are attached; it calls [`RenderService::pump`]
//! at the returned deadline even if a slot is not requesting frames.

use std::fmt;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{
    Deadline, Fence, IdentityError, IdentityKind, Notice, Notifier, Publication, PublishSequence,
};

use self::protocol::{publish_scene_locked, release_frame, retire_inner, unregister_pump_inner};

mod identity;
mod protocol;
mod service;

pub use identity::{
    HeadGeneration, HeadIdentity, HeadSnapshot, RenderError, RenderFault, RenderFaultKind,
    RenderFaultStats, RenderRefusal, RequestOutcome, ReservationId, ReservationIdentity,
    ReservationState, SceneHandle,
};
pub use service::RenderService;
#[cfg(feature = "render-test-hooks")]
pub(crate) use service::{
    arc_allocation_bytes, head_cell_arc_allocation_bytes, service_arc_allocation_bytes,
};

/// Whether one head's paint tick may draw a scene and whether the slot is
/// render-focused; the fair admission loop applies both each tick.
pub struct SceneEligibility {
    pub can_scene: bool,
    pub focused: bool,
}

/// Maximum number of simultaneously attached render heads.
///
/// The launch admission ceiling is 128. The M3-qualified supported head count
/// is q = 10; the ceiling is not a resource qualification for larger fleets.
pub const RENDER_HEAD_CAP: usize = 128;

/// Notices one service call may queue. Every call except
/// [`RenderService::unregister_pump`] publishes at most
/// [`CALL_NOTICE_BOUND`] (a due expiry, its own transition and one grant),
/// so the per-call stack batch stays small at any head cap.
const NOTICE_BATCH_CAP: usize = 4;

/// The most notices a call other than unregister publishes; debug builds
/// assert it on every push.
const CALL_NOTICE_BOUND: usize = 3;

/// Unregister retires every attached head in one atomic pass, so its one
/// batch holds a notice per head.
const UNREGISTER_NOTICE_CAP: usize = RENDER_HEAD_CAP + 4;

fn log_fault(fault: RenderFault) {
    host_log!(
        Category::Lifecycle,
        Level::Warn,
        "render fault #{} {:?} reservation={:?} active={} detected_at={:?}",
        fault.sequence,
        fault.kind,
        fault.reservation,
        fault.active,
        fault.detected_at
    );
}

/// The independent process/window deadline pump's registration lease.
///
/// Dropping or unregistering it invalidates every attached head. It is
/// non-Clone so a stale composition cannot keep a pump registered.
pub struct RenderPumpLease {
    service: Arc<ServiceInner>,
    active: bool,
}
impl fmt::Debug for RenderPumpLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderPumpLease")
            .field("active", &self.active)
            .finish()
    }
}

impl Drop for RenderPumpLease {
    fn drop(&mut self) {
        if self.active {
            let _ = unregister_pump_inner(&self.service);
            self.active = false;
        }
    }
}

/// A non-Clone attached head lease carrying `(SlotKey, head_generation)`.
///
/// It owns no `Client`, world borrow, frame, or render closure. Dropping an
/// active lease retires its demand as a fail-safe detach.
pub struct HeadLease {
    service: Arc<ServiceInner>,
    cell: Arc<HeadCell>,
    identity: HeadIdentity,
    active: bool,
}
impl fmt::Debug for HeadLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeadLease")
            .field("identity", &self.identity)
            .field("active", &self.active)
            .finish()
    }
}

impl HeadLease {
    /// The complete slot/head generation identity.
    pub const fn identity(&self) -> HeadIdentity {
        self.identity
    }

    /// Read the latest published snapshot without advancing the deadline pump.
    pub fn snapshot(&self) -> (PublishSequence, HeadSnapshot) {
        self.cell
            .publication
            .read(|sequence, snapshot| (sequence, *snapshot))
    }
}

impl Drop for HeadLease {
    fn drop(&mut self) {
        if self.active {
            let _ = retire_inner(&self.service, &self.identity, &self.cell, Instant::now());
            self.active = false;
        }
    }
}

/// The non-Clone exclusive ownership token for the one shared scene workspace.
///
/// The caller borrows its live `Client` only for the synchronous work guarded by
/// this token. Drop and [`finish`](Self::finish) release only this reservation.
pub struct FrameLease {
    service: Arc<ServiceInner>,
    cell: Arc<HeadCell>,
    identity: ReservationIdentity,
    active: bool,
}
impl fmt::Debug for FrameLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameLease")
            .field("identity", &self.identity)
            .field("active", &self.active)
            .finish()
    }
}

impl FrameLease {
    /// The full identity this workspace token owns.
    pub const fn identity(&self) -> ReservationIdentity {
        self.identity
    }
    /// Publish a successfully completed scene only while this head generation
    /// and consumed reservation are still current. Publication never wraps.
    pub fn publish_retained_scene(&self, scene: SceneHandle) -> Result<(), RenderError> {
        if !self.active {
            return Err(RenderError::Cancelled);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.service.state);
            publish_scene_locked(&mut state, self.identity, &self.cell, scene, &mut notices)
        };
        notices.dispatch();
        result
    }

    /// Explicitly release at `now`; useful to make fake-clock protocol tests
    /// deterministic. Normal unwinding/drop follows the identical path with
    /// the process monotonic clock.
    ///
    /// # Errors
    ///
    /// Returns a typed error if publication cannot advance without wrapping or
    /// a pending grant's expiry cannot be represented by the monotonic clock.
    pub fn finish(mut self, now: Instant) -> Result<(), RenderError> {
        let result = release_frame(&self.service, self.identity, &self.cell, now);
        self.active = false;
        result
    }
}

impl Drop for FrameLease {
    fn drop(&mut self) {
        if self.active {
            let _ = release_frame(&self.service, self.identity, &self.cell, Instant::now());
            self.active = false;
        }
    }
}

struct ServiceInner {
    grant_ttl: Duration,
    state: Mutex<ServiceState>,
}

struct ServiceState {
    heads: [Option<HeadEntry>; RENDER_HEAD_CAP],
    workspace: Option<WorkspaceOwner>,
    pump_registered: bool,
    configuration_locked: bool,
    consumed_quantum: Option<Duration>,
    faults: RenderFaultStats,
    next_fault_sequence: Option<NonZeroU64>,
    next_head_generation: Option<NonZeroU64>,
    next_reservation_id: Option<NonZeroU64>,
    next_insertion_sequence: Option<NonZeroU64>,
}

impl ServiceState {
    fn new() -> Self {
        Self {
            heads: std::array::from_fn(|_| None),
            workspace: None,
            pump_registered: false,
            configuration_locked: false,
            consumed_quantum: None,
            faults: RenderFaultStats::default(),
            next_fault_sequence: NonZeroU64::new(1),
            next_head_generation: NonZeroU64::new(1),
            next_reservation_id: NonZeroU64::new(1),
            next_insertion_sequence: NonZeroU64::new(1),
        }
    }
}

struct HeadCell {
    publication: Publication<HeadSnapshot>,
}

struct HeadEntry {
    identity: HeadIdentity,
    fence: Fence<HeadIdentity>,
    cell: Arc<HeadCell>,
    notifier: Arc<dyn Notifier>,
    request: RequestState,
    focused: bool,
    resource_fault_logged: bool,
    retained_scene: Option<SceneHandle>,
}

#[derive(Debug, Clone, Copy)]
enum RequestState {
    Idle,
    Pending {
        identity: ReservationIdentity,
        due_at: Deadline,
        insertion_sequence: NonZeroU64,
    },
    Granted {
        identity: ReservationIdentity,
        due_at: Deadline,
        granted_at: Instant,
        expires_at: Deadline,
    },
    Consumed {
        identity: ReservationIdentity,
        due_at: Deadline,
        granted_at: Instant,
        expires_at: Deadline,
    },
    Expired {
        identity: ReservationIdentity,
        due_at: Deadline,
        granted_at: Instant,
        expires_at: Deadline,
    },
    Cancelled(Option<ReservationIdentity>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceOwner {
    Granted(ReservationIdentity),
    Consumed {
        identity: ReservationIdentity,
        consumed_at: Instant,
        overdue_reported: bool,
    },
}

impl HeadEntry {
    fn snapshot(&self) -> HeadSnapshot {
        match self.request {
            RequestState::Idle => HeadSnapshot {
                identity: self.identity,
                state: ReservationState::Idle,
                reservation: None,
                due_at: None,
                granted_at: None,
                expires_at: None,
                retained_scene: self.retained_scene,
            },
            RequestState::Pending {
                identity, due_at, ..
            } => HeadSnapshot {
                identity: self.identity,
                state: ReservationState::Pending,
                reservation: Some(identity),
                due_at: Some(due_at),
                granted_at: None,
                expires_at: None,
                retained_scene: self.retained_scene,
            },
            RequestState::Granted {
                identity,
                due_at,
                granted_at,
                expires_at,
                ..
            } => HeadSnapshot {
                identity: self.identity,
                state: ReservationState::Granted,
                reservation: Some(identity),
                due_at: Some(due_at),
                granted_at: Some(granted_at),
                expires_at: Some(expires_at),
                retained_scene: self.retained_scene,
            },
            RequestState::Consumed {
                identity,
                due_at,
                granted_at,
                expires_at,
            } => HeadSnapshot {
                identity: self.identity,
                state: ReservationState::Consumed,
                reservation: Some(identity),
                due_at: Some(due_at),
                granted_at: Some(granted_at),
                expires_at: Some(expires_at),
                retained_scene: self.retained_scene,
            },
            RequestState::Expired {
                identity,
                due_at,
                granted_at,
                expires_at,
            } => HeadSnapshot {
                identity: self.identity,
                state: ReservationState::Expired,
                reservation: Some(identity),
                due_at: Some(due_at),
                granted_at: Some(granted_at),
                expires_at: Some(expires_at),
                retained_scene: self.retained_scene,
            },
            RequestState::Cancelled(identity) => HeadSnapshot {
                identity: self.identity,
                state: ReservationState::Cancelled,
                reservation: identity,
                due_at: None,
                granted_at: None,
                expires_at: None,
                retained_scene: self.retained_scene,
            },
        }
    }
}

struct NoticeBatch<const N: usize = NOTICE_BATCH_CAP> {
    entries: [Option<PendingNotice>; N],
    len: usize,
    fault_log: Option<RenderFault>,
}

impl<const N: usize> NoticeBatch<N> {
    fn new() -> Self {
        Self {
            entries: std::array::from_fn(|_| None),
            len: 0,
            fault_log: None,
        }
    }

    fn push(&mut self, notifier: Arc<dyn Notifier>, notice: Notice) {
        assert!(self.len < N, "render transition notice bound");
        debug_assert!(
            N > NOTICE_BATCH_CAP || self.len < CALL_NOTICE_BOUND,
            "a render service call published more than {CALL_NOTICE_BOUND} notices"
        );
        self.entries[self.len] = Some(PendingNotice { notifier, notice });
        self.len += 1;
    }

    fn log_fault(&mut self, fault: RenderFault) {
        debug_assert!(
            self.fault_log.is_none(),
            "one consumed workspace per service"
        );
        self.fault_log = Some(fault);
    }

    fn dispatch(&mut self) {
        for entry in self.entries[..self.len].iter_mut() {
            if let Some(pending) = entry.take() {
                pending.notifier.notify(pending.notice);
            }
        }
        self.len = 0;
        if let Some(fault) = self.fault_log.take() {
            log_fault(fault);
        }
    }
}

struct PendingNotice {
    notifier: Arc<dyn Notifier>,
    notice: Notice,
}

#[derive(Default)]
struct CaptureNotice(Mutex<Option<Notice>>);

impl Notifier for CaptureNotice {
    fn notify(&self, notice: Notice) {
        *lock_unpoisoned(&self.0) = Some(notice);
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn take_next(
    next: &mut Option<NonZeroU64>,
    exhausted: RenderError,
) -> Result<NonZeroU64, RenderError> {
    let current = next.take().ok_or(exhausted)?;
    *next = current.get().checked_add(1).and_then(NonZeroU64::new);
    Ok(current)
}

fn require_head(state: &ServiceState, head: &HeadLease) -> Result<usize, RenderError> {
    if !head.active {
        return Err(RenderError::StaleHead);
    }
    let index = state
        .heads
        .iter()
        .position(|entry| entry_is_attached_head(entry, head.identity, &head.cell))
        .ok_or(RenderError::StaleHead)?;
    state.heads[index]
        .as_ref()
        .expect("found render head")
        .fence
        .admit(head.identity)
        .map(|_| index)
        .map_err(|_| RenderError::StaleHead)
}

fn require_head_mut<'a>(
    state: &'a mut ServiceState,
    head: &HeadLease,
) -> Result<&'a mut HeadEntry, RenderError> {
    let index = require_head(state, head)?;
    state.heads[index].as_mut().ok_or(RenderError::StaleHead)
}

fn ensure_publication_capacity(entry: &HeadEntry, publications: u64) -> Result<(), RenderError> {
    let available = u64::MAX - entry.cell.publication.sequence().get();
    if available < publications {
        Err(IdentityError::Exhausted(IdentityKind::PublishSequence).into())
    } else {
        Ok(())
    }
}

fn publish_entry<const N: usize>(
    entry: &HeadEntry,
    notices: &mut NoticeBatch<N>,
) -> Result<(), RenderError> {
    ensure_publication_capacity(entry, 1)?;
    let capture = CaptureNotice::default();
    entry.cell.publication.publish(entry.snapshot(), &capture)?;
    let notice = lock_unpoisoned(&capture.0)
        .take()
        .expect("Publication calls its notifier exactly once");
    notices.push(Arc::clone(&entry.notifier), notice);
    Ok(())
}

fn entry_is_head(entry: &Option<HeadEntry>, identity: HeadIdentity) -> bool {
    entry
        .as_ref()
        .is_some_and(|entry| entry.identity == identity)
}

fn entry_is_attached_head(
    entry: &Option<HeadEntry>,
    identity: HeadIdentity,
    cell: &Arc<HeadCell>,
) -> bool {
    entry
        .as_ref()
        .is_some_and(|entry| entry.identity == identity && Arc::ptr_eq(&entry.cell, cell))
}

fn find_entry(state: &ServiceState, identity: HeadIdentity) -> Option<usize> {
    state
        .heads
        .iter()
        .position(|entry| entry_is_head(entry, identity))
}

fn next_deadline(state: &ServiceState) -> Option<Deadline> {
    match state.workspace {
        Some(WorkspaceOwner::Granted(identity)) => {
            let index = find_entry(state, identity.head)?;
            match state.heads[index].as_ref()?.request {
                RequestState::Granted { expires_at, .. } => Some(expires_at),
                _ => None,
            }
        }
        Some(WorkspaceOwner::Consumed {
            consumed_at,
            overdue_reported: false,
            ..
        }) => state
            .consumed_quantum
            .and_then(|quantum| consumed_at.checked_add(quantum))
            .map(Deadline::at),
        Some(WorkspaceOwner::Consumed {
            overdue_reported: true,
            ..
        }) => None,
        None => state
            .heads
            .iter()
            .flatten()
            .filter_map(|entry| match entry.request {
                RequestState::Pending { due_at, .. } => Some(due_at),
                _ => None,
            })
            .min(),
    }
}
