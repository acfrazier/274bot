use std::num::NonZeroU64;
use std::time::Instant;

use api::identity::{Deadline, IdentityError, SlotKey};
use thiserror::Error;

/// A render-head generation, distinct from the slot worker's [`SlotKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HeadGeneration(pub(super) NonZeroU64);

impl HeadGeneration {
    /// The opaque scalar passed to a fork-local render backend.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// A head identity: one slot's current attachment to the render service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeadIdentity {
    pub(super) slot: SlotKey,
    pub(super) generation: HeadGeneration,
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
pub struct ReservationId(pub(super) NonZeroU64);

impl ReservationId {
    /// The opaque scalar passed to a fork-local render backend.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// The complete identity checked when a grant is consumed or released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReservationIdentity {
    pub(super) head: HeadIdentity,
    pub(super) reservation_id: ReservationId,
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
    pub(super) identity: HeadIdentity,
    pub(super) state: ReservationState,
    pub(super) reservation: Option<ReservationIdentity>,
    pub(super) due_at: Option<Deadline>,
    pub(super) granted_at: Option<Instant>,
    pub(super) expires_at: Option<Deadline>,
    pub(super) retained_scene: Option<SceneHandle>,
}

impl HeadSnapshot {
    pub(super) fn idle(identity: HeadIdentity) -> Self {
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
    pub(super) sequence: u64,
    pub(super) reservation: ReservationIdentity,
    pub(super) kind: RenderFaultKind,
    pub(super) detected_at: Instant,
    pub(super) active: bool,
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
    pub(super) lock_contention: u64,
    pub(super) consumed_overdue: u64,
    pub(super) resource_limit: u64,
    pub(super) latest: Option<RenderFault>,
    pub(super) acknowledged_sequence: u64,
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
