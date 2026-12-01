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
    Scope, SlotKey,
};
use thiserror::Error;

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

/// A render-head generation, distinct from the slot worker's [`SlotKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HeadGeneration(NonZeroU64);

impl HeadGeneration {
    /// The opaque scalar passed to a fork-local render backend.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// A head identity: one slot's current attachment to the render service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeadIdentity {
    slot: SlotKey,
    generation: HeadGeneration,
}

impl HeadIdentity {
    /// The slot worker lifetime that owns this head.
    pub const fn slot(self) -> SlotKey {
        self.slot
    }

    /// The generation that changes after detach/reattach or retirement.
    pub const fn generation(self) -> HeadGeneration {
        self.generation
    }
}

/// A process-unique render reservation number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReservationId(NonZeroU64);

impl ReservationId {
    /// The opaque scalar passed to a fork-local render backend.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// The complete identity checked when a grant is consumed or released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReservationIdentity {
    head: HeadIdentity,
    reservation_id: ReservationId,
}

impl ReservationIdentity {
    /// The slot and head generation reserved by this request.
    pub const fn head(self) -> HeadIdentity {
        self.head
    }

    /// The monotonically unique request number.
    pub const fn reservation_id(self) -> ReservationId {
        self.reservation_id
    }
}

/// A backend-owned, immutable retained 3D scene handle.
///
/// The neutral service stores this opaque scalar per head; the backend owns
/// the resource it names. Zero is a valid backend handle and is not a sentinel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SceneHandle(u64);

impl SceneHandle {
    /// Wrap an opaque backend handle without interpreting it.
    pub const fn from_opaque(raw: u64) -> Self {
        Self(raw)
    }

    /// The unchanged scalar supplied by the backend.
    pub const fn opaque(self) -> u64 {
        self.0
    }
}

/// The protocol state visible in a head's published cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservationState {
    /// Attached, with no due request.
    Idle,
    /// One metadata-only request waits for the shared workspace.
    Pending,
    /// The workspace is reserved until the published expiry deadline.
    Granted,
    /// The head owns the non-Clone frame lease.
    Consumed,
    /// A grant expired without being consumed; new demand is required.
    Expired,
    /// Cancellation, detach or retirement invalidated the request.
    Cancelled,
}

/// A bounded snapshot of one head's authoritative reservation and retained scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadSnapshot {
    identity: HeadIdentity,
    state: ReservationState,
    reservation: Option<ReservationIdentity>,
    due_at: Option<Deadline>,
    granted_at: Option<Instant>,
    expires_at: Option<Deadline>,
    retained_scene: Option<SceneHandle>,
}

impl HeadSnapshot {
    fn idle(identity: HeadIdentity) -> Self {
        Self {
            identity,
            state: ReservationState::Idle,
            reservation: None,
            due_at: None,
            granted_at: None,
            expires_at: None,
            retained_scene: None,
        }
    }

    /// The slot and head generation represented by this cell.
    pub const fn identity(self) -> HeadIdentity {
        self.identity
    }

    /// The current reservation state.
    pub const fn state(self) -> ReservationState {
        self.state
    }

    /// The current or most recently expired/cancelled request, if any.
    pub const fn reservation(self) -> Option<ReservationIdentity> {
        self.reservation
    }

    /// The original due time for the current or last request, if any.
    pub const fn due_at(self) -> Option<Deadline> {
        self.due_at
    }

    /// The grant instant, if a grant was issued.
    pub const fn granted_at(self) -> Option<Instant> {
        self.granted_at
    }

    /// The absolute grant expiry, if a grant was issued.
    pub const fn expires_at(self) -> Option<Deadline> {
        self.expires_at
    }

    /// The per-head retained scene. `None` is the explicit PendingScene/empty scene.
    pub const fn retained_scene(self) -> Option<SceneHandle> {
        self.retained_scene
    }
}

/// A typed reason a head or pump was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RenderRefusal {
    /// The bounded head table is full.
    #[error("render head cap of {cap} is full")]
    HeadCap {
        /// The finite configured head limit.
        cap: usize,
    },
    /// A slot already has an attached head.
    #[error("slot already has an attached render head")]
    SlotAlreadyAttached,
    /// The independent monotonic pump is not registered.
    #[error("no live render pump is registered")]
    NoLivePump,
    /// This service already has its one required independent pump.
    #[error("a render pump is already registered")]
    PumpAlreadyRegistered,
}

/// A typed render protocol error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RenderError {
    /// Admission refused for a named, closed reason.
    #[error("render admission refused: {0}")]
    Refused(#[from] RenderRefusal),
    /// The lease belongs to a different `RenderService` instance.
    #[error("render lease belongs to a different service")]
    WrongService,
    /// The head generation is no longer admitted by this service.
    #[error("render head lease is stale or retired")]
    StaleHead,
    /// The reservation identity does not match the head's current request.
    #[error("render reservation identity is stale")]
    StaleReservation,
    /// A grant reached its exact expiry before consumption.
    #[error("render grant expired before consumption")]
    Expired,
    /// The request was explicitly cancelled or its head was retired.
    #[error("render reservation was cancelled")]
    Cancelled,
    /// Another caller already consumed this grant.
    #[error("render grant was already consumed")]
    AlreadyConsumed,
    /// The request is still pending and has no workspace grant.
    #[error("render reservation has not been granted")]
    NotGranted,
    /// The same head already owns an active `FrameLease`.
    #[error("render head already owns a frame lease")]
    FrameInProgress,
    /// A zero-length grant lifetime cannot provide an observable grant.
    #[error("render grant lifetime must be positive")]
    ZeroGrantTtl,
    /// The consumed-scene quantum must be positive.
    #[error("render consumed quantum must be positive")]
    ZeroQuantum,
    /// The consumed quantum is already configured or render ownership has begun.
    #[error("render service configuration is locked")]
    ConfigurationLocked,
    /// A deadline cannot be represented by the monotonic clock.
    #[error("render deadline exceeds the monotonic clock range")]
    DeadlineOverflow,
    /// The service exhausted its monotonically increasing fault incident sequence.
    #[error("render fault sequence space exhausted")]
    FaultSequenceExhausted,
    /// The requested incident sequence has not been issued by this service.
    #[error("render fault sequence is unknown")]
    UnknownFaultSequence,
    /// The service refused to reuse an exhausted head-generation value.
    #[error("render head-generation space exhausted")]
    HeadGenerationExhausted,
    /// The service refused to reuse an exhausted reservation identity.
    #[error("render reservation-id space exhausted")]
    ReservationIdExhausted,
    /// The service refused to reuse an exhausted queue insertion sequence.
    #[error("render insertion-sequence space exhausted")]
    InsertionSequenceExhausted,
    /// The publication's identity sequence could not advance without reuse.
    #[error("render publication failed: {0}")]
    Publication(#[from] IdentityError),
}

/// The outcome of posting demand for a scene workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestOutcome {
    /// The returned identity is now granted and may be passed to `try_consume`.
    Granted(ReservationIdentity),
    /// The request is published as pending; no scene lease was issued.
    Busy(ReservationIdentity),
}

/// The kind of a latched render-service fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderFaultKind {
    /// A nonblocking scene-lock attempt failed while the workspace was consumed.
    LockContention,
    /// A consumed workspace remained held for at least its configured quantum.
    ConsumedOverdue,
    /// A bounded render resource refused the current scene.
    ResourceLimit,
}

/// One immutable render-fault incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderFault {
    sequence: u64,
    reservation: ReservationIdentity,
    kind: RenderFaultKind,
    detected_at: Instant,
    active: bool,
}

impl RenderFault {
    /// The monotonically increasing incident sequence.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The recorded fault kind.
    pub fn kind(&self) -> RenderFaultKind {
        self.kind
    }

    /// Whether this incident still describes a live workspace condition.
    pub fn active(&self) -> bool {
        self.active
    }

    /// The reservation that owned the workspace when this incident was recorded.
    pub fn reservation(&self) -> ReservationIdentity {
        self.reservation
    }

    /// The monotonic instant at which the incident was recorded.
    pub fn detected_at(&self) -> Instant {
        self.detected_at
    }
}

/// Bounded lifetime totals and the latest latched render-fault incident.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderFaultStats {
    lock_contention: u64,
    consumed_overdue: u64,
    resource_limit: u64,
    latest: Option<RenderFault>,
    acknowledged_sequence: u64,
}

impl RenderFaultStats {
    /// The latest incident, whether or not it has been acknowledged.
    pub fn latest(&self) -> Option<RenderFault> {
        self.latest
    }

    /// Lifetime totals in lock-contention, consumed-overdue, resource-limit order.
    pub fn totals(&self) -> [u64; 3] {
        [
            self.lock_contention,
            self.consumed_overdue,
            self.resource_limit,
        ]
    }

    /// The greatest incident sequence explicitly acknowledged by the caller.
    pub fn acknowledged_sequence(&self) -> u64 {
        self.acknowledged_sequence
    }
}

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

/// The process-wide bounded render reservation service.
///
/// `grant_ttl` must be positive and finite. F0 tests use a 20-ms fixture; this
/// constructor has no implicit production default because M3 owns that qualification.
pub struct RenderService {
    inner: Arc<ServiceInner>,
}

impl RenderService {
    /// Create a service with the caller-qualified positive finite grant lifetime.
    ///
    /// The consumed quantum intentionally remains unset until explicitly
    /// configured before the first head attaches.
    pub fn new(grant_ttl: Duration) -> Result<Self, RenderError> {
        if grant_ttl.is_zero() {
            return Err(RenderError::ZeroGrantTtl);
        }
        if Instant::now().checked_add(grant_ttl).is_none() {
            return Err(RenderError::DeadlineOverflow);
        }
        Ok(Self {
            inner: Arc::new(ServiceInner {
                grant_ttl,
                state: Mutex::new(ServiceState::new()),
            }),
        })
    }

    /// Configure the positive finite consumed-scene quantum exactly once,
    /// before any head attaches or workspace becomes active.
    pub fn set_consumed_quantum(&self, quantum: Duration) -> Result<(), RenderError> {
        if quantum.is_zero() {
            return Err(RenderError::ZeroQuantum);
        }
        if Instant::now().checked_add(quantum).is_none() {
            return Err(RenderError::DeadlineOverflow);
        }
        let mut state = lock_unpoisoned(&self.inner.state);
        if state.configuration_locked
            || state.consumed_quantum.is_some()
            || state.workspace.is_some()
        {
            return Err(RenderError::ConfigurationLocked);
        }
        state.consumed_quantum = Some(quantum);
        Ok(())
    }

    /// Record one fault for the live consumed workspace reservation.
    ///
    /// Fault totals saturate; incident sequence exhaustion is reported without
    /// changing the counters or replacing the latest incident.
    /// Resource-limit repeats still count, but log only once per head until
    /// that head publishes a successful scene. Other fault kinds log each incident.
    pub fn record_fault(
        &self,
        reservation: ReservationIdentity,
        kind: RenderFaultKind,
        now: Instant,
    ) -> Result<(), RenderError> {
        let fault = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let fault = record_fault_locked(&mut state, reservation, kind, now)?;
            let repeated = kind == RenderFaultKind::ResourceLimit
                && state
                    .heads
                    .iter_mut()
                    .flatten()
                    .find(|entry| entry.identity == reservation.head)
                    .is_some_and(|entry| std::mem::replace(&mut entry.resource_fault_logged, true));
            (!repeated).then_some(fault)
        };
        if let Some(fault) = fault {
            log_fault(fault);
        }
        Ok(())
    }

    /// Return a copy of the service's bounded fault snapshot.
    pub fn fault_stats(&self) -> RenderFaultStats {
        lock_unpoisoned(&self.inner.state).faults
    }

    /// Acknowledge the supplied issued incident without hiding a still-active
    /// fault or acknowledging any newer incident.
    pub fn acknowledge_fault(&self, sequence: u64) -> Result<(), RenderError> {
        let acknowledged = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let latest_sequence = state.faults.latest.map(|fault| fault.sequence);
            if sequence == 0 || latest_sequence.is_none_or(|latest| sequence > latest) {
                return Err(RenderError::UnknownFaultSequence);
            }
            state.faults.acknowledged_sequence = state.faults.acknowledged_sequence.max(sequence);
            state.faults.acknowledged_sequence
        };
        host_log!(
            Category::Lifecycle,
            Level::Info,
            "render fault acknowledged through incident #{}",
            acknowledged
        );
        Ok(())
    }
    /// Register the one independent process/window pump required before attach.
    pub fn register_pump(&self) -> Result<RenderPumpLease, RenderError> {
        let mut state = lock_unpoisoned(&self.inner.state);
        if state.pump_registered {
            return Err(RenderRefusal::PumpAlreadyRegistered.into());
        }
        state.pump_registered = true;
        Ok(RenderPumpLease {
            service: Arc::clone(&self.inner),
            active: true,
        })
    }

    /// Attach one headed slot, refusing when the finite table is full.
    ///
    /// Attach is available only while the independent monotonic pump is live.
    pub fn attach(
        &self,
        pump: &RenderPumpLease,
        slot: SlotKey,
        notifier: Arc<dyn Notifier>,
    ) -> Result<HeadLease, RenderError> {
        if !Arc::ptr_eq(&self.inner, &pump.service) {
            return Err(RenderError::WrongService);
        }
        if !pump.active {
            return Err(RenderRefusal::NoLivePump.into());
        }
        let mut state = lock_unpoisoned(&self.inner.state);
        if !state.pump_registered {
            return Err(RenderRefusal::NoLivePump.into());
        }
        if state
            .heads
            .iter()
            .flatten()
            .any(|entry| entry.identity.slot == slot)
        {
            return Err(RenderRefusal::SlotAlreadyAttached.into());
        }
        let Some(index) = state.heads.iter().position(Option::is_none) else {
            return Err(RenderRefusal::HeadCap {
                cap: RENDER_HEAD_CAP,
            }
            .into());
        };
        let generation = HeadGeneration(take_next(
            &mut state.next_head_generation,
            RenderError::HeadGenerationExhausted,
        )?);
        let identity = HeadIdentity { slot, generation };
        let cell = Arc::new(HeadCell {
            publication: Publication::new(Scope::Slot(slot), HeadSnapshot::idle(identity)),
        });
        let mut fence = Fence::new();
        fence.arm(identity);
        state.heads[index] = Some(HeadEntry {
            identity,
            fence,
            cell: Arc::clone(&cell),
            notifier,
            request: RequestState::Idle,
            focused: false,
            resource_fault_logged: false,
            retained_scene: None,
        });
        state.configuration_locked = true;
        Ok(HeadLease {
            service: Arc::clone(&self.inner),
            cell,
            identity,
            active: true,
        })
    }

    /// Publish/coalesce due demand, arbitrate it and return Busy rather than
    /// waiting for the workspace. Re-requests after expiry get a fresh identity
    /// and cannot restore a due time earlier than the expired grant's deadline.
    pub fn request_frame(
        &self,
        head: &HeadLease,
        due_at: Deadline,
        now: Instant,
    ) -> Result<RequestOutcome, RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            request_locked(&self.inner, &mut state, head, due_at, now, &mut notices)
        };
        notices.dispatch();
        result
    }

    /// Poll the authoritative per-head cell and process any due grant expiry.
    pub fn poll(
        &self,
        head: &HeadLease,
        now: Instant,
    ) -> Result<(PublishSequence, HeadSnapshot), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let check = require_head(&state, head)
                .and_then(|_| process_due(&self.inner, &mut state, now, &mut notices));
            check.map(|()| head.snapshot())
        };
        notices.dispatch();
        result
    }

    /// Atomically consume a live, identity-matching grant exactly once.
    pub fn try_consume(
        &self,
        head: &HeadLease,
        identity: ReservationIdentity,
        now: Instant,
    ) -> Result<FrameLease, RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            consume_locked(&self.inner, &mut state, head, identity, now, &mut notices)
        };
        notices.dispatch();
        result.map(|()| FrameLease {
            service: Arc::clone(&self.inner),
            cell: Arc::clone(&head.cell),
            identity,
            active: true,
        })
    }

    /// Cancel this head's current request for Stop or draw-policy disable.
    /// Detach uses `retire` or `HeadLease` drop. A consumed frame remains charged
    /// until its `FrameLease` is dropped or finished.
    pub fn cancel_request(&self, head: &HeadLease, now: Instant) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            cancel_locked(&self.inner, &mut state, head, now, &mut notices)
        };
        notices.dispatch();
        result
    }

    /// Change focus priority without changing an existing request's due time
    /// or insertion sequence.
    pub fn set_focused(
        &self,
        head: &HeadLease,
        focused: bool,
        now: Instant,
    ) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            let result = require_head_mut(&mut state, head).map(|entry| entry.focused = focused);
            result.and_then(|()| process_due(&self.inner, &mut state, now, &mut notices))
        };
        notices.dispatch();
        result
    }

    /// Retire an attached head. Pending/granted demand is cancelled and
    /// released; a consumed workspace remains charged until its frame drains.
    pub fn retire(&self, head: &mut HeadLease, now: Instant) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let result = retire_inner(&self.inner, &head.identity, &head.cell, now);
        let remains_attached = lock_unpoisoned(&self.inner.state)
            .heads
            .iter()
            .flatten()
            .any(|entry| entry.identity == head.identity && Arc::ptr_eq(&entry.cell, &head.cell));
        if !remains_attached {
            head.active = false;
        }
        result
    }

    /// Run the independent monotonic pump and return its next deadline.
    ///
    /// A consumed frame has no expiry deadline: its workspace is never
    /// reclaimed while borrowed. Releasing it immediately arbitrates pending
    /// demand, and a device stall must be surfaced by the backend.
    pub fn pump(
        &self,
        pump: &RenderPumpLease,
        now: Instant,
    ) -> Result<Option<Deadline>, RenderError> {
        if !Arc::ptr_eq(&self.inner, &pump.service) {
            return Err(RenderError::WrongService);
        }
        if !pump.active {
            return Err(RenderRefusal::NoLivePump.into());
        }
        let mut notices = NoticeBatch::new();
        let result = {
            let mut state = lock_unpoisoned(&self.inner.state);
            if state.pump_registered {
                process_due(&self.inner, &mut state, now, &mut notices)
                    .map(|()| next_deadline(&state))
            } else {
                Err(RenderRefusal::NoLivePump.into())
            }
        };
        notices.dispatch();
        result
    }

    /// Unregister the independent pump and retire every attached head.
    pub fn unregister_pump(&self, pump: &mut RenderPumpLease) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &pump.service) {
            return Err(RenderError::WrongService);
        }
        let result = unregister_pump_inner(&self.inner);
        if result.is_ok() {
            pump.active = false;
        }
        result
    }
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
    // Reset only by a completed scene, not by lease release or acknowledgement.
    resource_fault_logged: bool,
    retained_scene: Option<SceneHandle>,
}

#[cfg(feature = "render-test-hooks")]
pub(crate) fn arc_allocation_bytes<T>() -> usize {
    std::alloc::Layout::new::<(
        std::sync::atomic::AtomicUsize,
        std::sync::atomic::AtomicUsize,
    )>()
    .extend(std::alloc::Layout::new::<T>())
    .expect("render Arc allocation layout is representable")
    .0
    .pad_to_align()
    .size()
}

/// The single process service's Arc allocation, including its reservation table.
#[cfg(feature = "render-test-hooks")]
pub(crate) fn service_arc_allocation_bytes() -> usize {
    arc_allocation_bytes::<ServiceInner>()
}

/// One attached head's publication cell Arc allocation.
#[cfg(feature = "render-test-hooks")]
pub(crate) fn head_cell_arc_allocation_bytes() -> usize {
    arc_allocation_bytes::<HeadCell>()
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
    state
        .heads
        .iter()
        .position(|entry| {
            entry.as_ref().is_some_and(|entry| {
                entry.identity == head.identity && Arc::ptr_eq(&entry.cell, &head.cell)
            })
        })
        .ok_or(RenderError::StaleHead)
        .and_then(|index| {
            state.heads[index]
                .as_ref()
                .expect("found render head")
                .fence
                .admit(head.identity)
                .map(|_| index)
                .map_err(|_| RenderError::StaleHead)
        })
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

fn request_locked(
    service: &ServiceInner,
    state: &mut ServiceState,
    head: &HeadLease,
    due_at: Deadline,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<RequestOutcome, RenderError> {
    expire_grant(state, now, notices)?;
    let index = require_head(state, head)?;
    let previous_request = state.heads[index].as_ref().expect("head checked").request;
    if matches!(
        state.workspace,
        Some(WorkspaceOwner::Consumed { identity, .. }) if identity.head == head.identity
    ) {
        return Err(RenderError::FrameInProgress);
    }
    let new_request = matches!(
        previous_request,
        RequestState::Idle | RequestState::Expired { .. } | RequestState::Cancelled(_)
    );
    if new_request {
        ensure_publication_capacity(state.heads[index].as_ref().expect("head checked"), 1)?;
        let reservation_id = ReservationId(take_next(
            &mut state.next_reservation_id,
            RenderError::ReservationIdExhausted,
        )?);
        let insertion_sequence = take_next(
            &mut state.next_insertion_sequence,
            RenderError::InsertionSequenceExhausted,
        )?;
        let identity = ReservationIdentity {
            head: head.identity,
            reservation_id,
        };
        let request_due_at = match previous_request {
            RequestState::Expired { expires_at, .. } => {
                Deadline::at(due_at.instant().max(expires_at.instant()))
            }
            _ => due_at,
        };
        let entry = state.heads[index].as_mut().expect("head checked");
        entry.request = RequestState::Pending {
            identity,
            due_at: request_due_at,
            insertion_sequence,
        };
        publish_entry(entry, notices)?;
    }
    grant_pending(service, state, now, notices)?;
    let entry = state.heads[index].as_ref().ok_or(RenderError::StaleHead)?;
    match entry.request {
        RequestState::Pending { identity, .. } => Ok(RequestOutcome::Busy(identity)),
        RequestState::Granted { identity, .. } => Ok(RequestOutcome::Granted(identity)),
        RequestState::Consumed { .. } => Err(RenderError::FrameInProgress),
        RequestState::Idle => Err(RenderError::NotGranted),
        RequestState::Expired { .. } | RequestState::Cancelled(_) => Err(RenderError::NotGranted),
    }
}

fn process_due(
    service: &ServiceInner,
    state: &mut ServiceState,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    expire_grant(state, now, notices)?;
    if let (
        Some(WorkspaceOwner::Consumed {
            identity,
            consumed_at,
            overdue_reported: false,
        }),
        Some(quantum),
    ) = (state.workspace, state.consumed_quantum)
    {
        let overdue_at = consumed_at
            .checked_add(quantum)
            .ok_or(RenderError::DeadlineOverflow)?;
        if now >= overdue_at {
            let fault =
                record_fault_locked(state, identity, RenderFaultKind::ConsumedOverdue, now)?;
            notices.log_fault(fault);
        }
    }
    grant_pending(service, state, now, notices)
}

fn record_fault_locked(
    state: &mut ServiceState,
    reservation: ReservationIdentity,
    kind: RenderFaultKind,
    now: Instant,
) -> Result<RenderFault, RenderError> {
    if !matches!(
        state.workspace,
        Some(WorkspaceOwner::Consumed { identity, .. }) if identity == reservation
    ) {
        return Err(RenderError::StaleReservation);
    }
    let sequence = state
        .next_fault_sequence
        .ok_or(RenderError::FaultSequenceExhausted)?;
    state.next_fault_sequence = sequence.get().checked_add(1).and_then(NonZeroU64::new);
    let total = match kind {
        RenderFaultKind::LockContention => &mut state.faults.lock_contention,
        RenderFaultKind::ConsumedOverdue => &mut state.faults.consumed_overdue,
        RenderFaultKind::ResourceLimit => &mut state.faults.resource_limit,
    };
    *total = total.saturating_add(1);
    let fault = RenderFault {
        sequence: sequence.get(),
        reservation,
        kind,
        detected_at: now,
        active: true,
    };
    state.faults.latest = Some(fault);
    if kind == RenderFaultKind::ConsumedOverdue {
        if let Some(WorkspaceOwner::Consumed {
            identity,
            overdue_reported,
            ..
        }) = &mut state.workspace
        {
            if *identity == reservation {
                *overdue_reported = true;
            }
        }
    }
    Ok(fault)
}

fn expire_grant(
    state: &mut ServiceState,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    let Some(WorkspaceOwner::Granted(identity)) = state.workspace else {
        return Ok(());
    };
    let Some(index) = find_entry(state, identity.head) else {
        state.workspace = None;
        return Ok(());
    };
    let expired = state.heads[index]
        .as_ref()
        .and_then(|entry| match entry.request {
            RequestState::Granted {
                identity: current,
                granted_at,
                expires_at,
                ..
            } if current == identity && expires_at.expired(now) => Some((granted_at, expires_at)),
            _ => None,
        });
    if let Some((granted_at, expires_at)) = expired {
        let entry = state.heads[index].as_mut().expect("head found");
        ensure_publication_capacity(entry, 1)?;
        let due_at = match entry.request {
            RequestState::Granted { due_at, .. } => due_at,
            _ => unreachable!("grant checked while holding ordering lock"),
        };
        state.workspace = None;
        entry.request = RequestState::Expired {
            identity,
            due_at,
            granted_at,
            expires_at,
        };
        publish_entry(entry, notices)?;
    }
    Ok(())
}

fn grant_pending(
    service: &ServiceInner,
    state: &mut ServiceState,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    if state.workspace.is_some() {
        return Ok(());
    }
    let Some(index) = select_pending(state, now) else {
        return Ok(());
    };
    let (identity, due_at) = match state.heads[index]
        .as_ref()
        .expect("selected pending head")
        .request
    {
        RequestState::Pending {
            identity, due_at, ..
        } => (identity, due_at),
        _ => unreachable!("selected pending request while holding ordering lock"),
    };
    let expires_at = Deadline::at(
        now.checked_add(service.grant_ttl)
            .ok_or(RenderError::DeadlineOverflow)?,
    );
    let entry = state.heads[index].as_mut().expect("selected head remains");
    ensure_publication_capacity(entry, 1)?;
    state.workspace = Some(WorkspaceOwner::Granted(identity));
    entry.request = RequestState::Granted {
        identity,
        due_at,
        granted_at: now,
        expires_at,
    };
    publish_entry(entry, notices)?;
    Ok(())
}

fn select_pending(state: &ServiceState, now: Instant) -> Option<usize> {
    let mut best: Option<(usize, Deadline, bool, NonZeroU64)> = None;
    for (index, entry) in state.heads.iter().enumerate() {
        let Some(entry) = entry else { continue };
        let RequestState::Pending {
            due_at,
            insertion_sequence,
            ..
        } = entry.request
        else {
            continue;
        };
        if !due_at.expired(now) {
            continue;
        }
        let candidate = (index, due_at, entry.focused, insertion_sequence);
        let replace = match best {
            None => true,
            Some((_, best_due, best_focused, best_sequence)) => {
                due_at < best_due
                    || (due_at == best_due
                        && (entry.focused && !best_focused
                            || (entry.focused == best_focused
                                && insertion_sequence < best_sequence)))
            }
        };
        if replace {
            best = Some(candidate);
        }
    }
    best.map(|(index, _, _, _)| index)
}

fn consume_locked(
    service: &ServiceInner,
    state: &mut ServiceState,
    head: &HeadLease,
    identity: ReservationIdentity,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    process_due(service, state, now, notices)?;
    let index = require_head(state, head)?;
    if identity.head != head.identity {
        return Err(RenderError::StaleReservation);
    }
    let entry = state.heads[index].as_mut().ok_or(RenderError::StaleHead)?;
    match entry.request {
        RequestState::Granted {
            identity: current,
            due_at,
            granted_at,
            expires_at,
        } if current == identity
            && state.workspace == Some(WorkspaceOwner::Granted(identity))
            && !expires_at.expired(now) =>
        {
            if state
                .consumed_quantum
                .is_some_and(|quantum| now.checked_add(quantum).is_none())
            {
                return Err(RenderError::DeadlineOverflow);
            }
            ensure_publication_capacity(entry, 2)?;
            entry.request = RequestState::Consumed {
                identity,
                due_at,
                granted_at,
                expires_at,
            };
            state.workspace = Some(WorkspaceOwner::Consumed {
                identity,
                consumed_at: now,
                overdue_reported: false,
            });
            publish_entry(entry, notices)?;
            Ok(())
        }
        RequestState::Expired {
            identity: current, ..
        } if current == identity => Err(RenderError::Expired),
        RequestState::Cancelled(Some(current)) if current == identity => {
            Err(RenderError::Cancelled)
        }
        RequestState::Consumed {
            identity: current, ..
        } if current == identity => Err(RenderError::AlreadyConsumed),
        RequestState::Pending {
            identity: current, ..
        } if current == identity => Err(RenderError::NotGranted),
        RequestState::Granted { .. } => Err(RenderError::StaleReservation),
        RequestState::Expired { .. }
        | RequestState::Cancelled(_)
        | RequestState::Idle
        | RequestState::Pending { .. }
        | RequestState::Consumed { .. } => Err(RenderError::StaleReservation),
    }
}

fn cancel_locked(
    service: &ServiceInner,
    state: &mut ServiceState,
    head: &HeadLease,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    expire_grant(state, now, notices)?;
    let index = require_head(state, head)?;
    let current = match state.heads[index].as_ref().expect("head checked").request {
        RequestState::Idle => None,
        RequestState::Pending { identity, .. }
        | RequestState::Granted { identity, .. }
        | RequestState::Consumed { identity, .. }
        | RequestState::Expired { identity, .. } => Some(identity),
        RequestState::Cancelled(identity) => identity,
    };
    if matches!(
        state.heads[index].as_ref().expect("head checked").request,
        RequestState::Cancelled(_)
    ) {
        return grant_pending(service, state, now, notices);
    }
    ensure_publication_capacity(state.heads[index].as_ref().expect("head checked"), 1)?;
    if state.workspace == current.map(WorkspaceOwner::Granted) {
        state.workspace = None;
    }
    let entry = state.heads[index].as_mut().expect("head checked");
    entry.request = RequestState::Cancelled(current);
    publish_entry(entry, notices)?;
    grant_pending(service, state, now, notices)
}

fn retire_inner(
    service: &Arc<ServiceInner>,
    identity: &HeadIdentity,
    cell: &Arc<HeadCell>,
    now: Instant,
) -> Result<(), RenderError> {
    let mut notices = NoticeBatch::new();
    let result = {
        let mut state = lock_unpoisoned(&service.state);
        retire_locked(service, &mut state, identity, cell, now, &mut notices)
    };
    notices.dispatch();
    result
}

fn retire_locked(
    service: &ServiceInner,
    state: &mut ServiceState,
    identity: &HeadIdentity,
    cell: &Arc<HeadCell>,
    now: Instant,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    expire_grant(state, now, notices)?;
    let index = state
        .heads
        .iter()
        .position(|entry| {
            entry
                .as_ref()
                .is_some_and(|entry| entry.identity == *identity && Arc::ptr_eq(&entry.cell, cell))
        })
        .ok_or(RenderError::StaleHead)?;
    let entry = state.heads[index].as_mut().ok_or(RenderError::StaleHead)?;
    let current = match entry.request {
        RequestState::Idle => None,
        RequestState::Pending { identity, .. }
        | RequestState::Granted { identity, .. }
        | RequestState::Consumed { identity, .. }
        | RequestState::Expired { identity, .. } => Some(identity),
        RequestState::Cancelled(identity) => identity,
    };
    ensure_publication_capacity(entry, 1)?;
    if state.workspace == current.map(WorkspaceOwner::Granted) {
        state.workspace = None;
    }
    entry.fence.revoke();
    entry.request = RequestState::Cancelled(current);
    entry.retained_scene = None;
    publish_entry(entry, notices)?;
    state.heads[index] = None;
    grant_pending(service, state, now, notices)
}

fn publish_scene_locked(
    state: &mut ServiceState,
    identity: ReservationIdentity,
    cell: &Arc<HeadCell>,
    scene: SceneHandle,
    notices: &mut NoticeBatch,
) -> Result<(), RenderError> {
    let index = state
        .heads
        .iter()
        .position(|entry| {
            entry.as_ref().is_some_and(|entry| {
                entry.identity == identity.head && Arc::ptr_eq(&entry.cell, cell)
            })
        })
        .ok_or(RenderError::Cancelled)?;
    let owns_workspace = matches!(
        state.workspace,
        Some(WorkspaceOwner::Consumed {
            identity: current,
            ..
        }) if current == identity
    );
    let entry = state.heads[index].as_mut().ok_or(RenderError::Cancelled)?;
    entry
        .fence
        .admit(identity.head)
        .map_err(|_| RenderError::StaleHead)?;
    match entry.request {
        RequestState::Consumed {
            identity: current, ..
        } if current == identity && owns_workspace => {
            ensure_publication_capacity(entry, 2)?;
            entry.retained_scene = Some(scene);
            publish_entry(entry, notices)?;
            entry.resource_fault_logged = false;
            Ok(())
        }
        RequestState::Cancelled(Some(current)) if current == identity => {
            Err(RenderError::Cancelled)
        }
        RequestState::Expired {
            identity: current, ..
        } if current == identity => Err(RenderError::Expired),
        _ => Err(RenderError::StaleReservation),
    }
}

fn release_frame(
    service: &Arc<ServiceInner>,
    identity: ReservationIdentity,
    cell: &Arc<HeadCell>,
    now: Instant,
) -> Result<(), RenderError> {
    let mut notices = NoticeBatch::new();
    let result = {
        let mut state = lock_unpoisoned(&service.state);
        if !matches!(
            state.workspace,
            Some(WorkspaceOwner::Consumed {
                identity: current,
                ..
            }) if current == identity
        ) {
            Ok(())
        } else {
            if let Some(fault) = &mut state.faults.latest {
                if fault.reservation == identity {
                    fault.active = false;
                }
            }
            state.workspace = None;
            let result = (|| {
                if let Some(index) = state.heads.iter().position(|entry| {
                    entry.as_ref().is_some_and(|entry| {
                        entry.identity == identity.head && Arc::ptr_eq(&entry.cell, cell)
                    })
                }) {
                    let entry = state.heads[index].as_mut().expect("head found");
                    if matches!(entry.request, RequestState::Consumed { identity: current, .. } if current == identity)
                    {
                        ensure_publication_capacity(entry, 1)?;
                        entry.request = RequestState::Idle;
                        publish_entry(entry, &mut notices)?;
                    }
                }
                grant_pending(service, &mut state, now, &mut notices)
            })();
            result
        }
    };
    notices.dispatch();
    result
}

fn unregister_pump_inner(service: &Arc<ServiceInner>) -> Result<(), RenderError> {
    let mut notices = NoticeBatch::<UNREGISTER_NOTICE_CAP>::new();
    let result = {
        let mut state = lock_unpoisoned(&service.state);
        (|| {
            if !state.pump_registered {
                return Err(RenderRefusal::NoLivePump.into());
            }
            for entry in state.heads.iter().flatten() {
                ensure_publication_capacity(entry, 1)?;
            }
            state.pump_registered = false;
            if matches!(state.workspace, Some(WorkspaceOwner::Granted(_))) {
                state.workspace = None;
            }
            for index in 0..RENDER_HEAD_CAP {
                if let Some(entry) = state.heads[index].as_mut() {
                    let identity = match entry.request {
                        RequestState::Idle => None,
                        RequestState::Pending { identity, .. }
                        | RequestState::Granted { identity, .. }
                        | RequestState::Consumed { identity, .. }
                        | RequestState::Expired { identity, .. } => Some(identity),
                        RequestState::Cancelled(identity) => identity,
                    };
                    entry.fence.revoke();
                    entry.request = RequestState::Cancelled(identity);
                    entry.retained_scene = None;
                    publish_entry(entry, &mut notices)?;
                    state.heads[index] = None;
                }
            }
            Ok(())
        })()
    };
    notices.dispatch();
    result
}

fn find_entry(state: &ServiceState, identity: HeadIdentity) -> Option<usize> {
    state.heads.iter().position(|entry| {
        entry
            .as_ref()
            .is_some_and(|entry| entry.identity == identity)
    })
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
