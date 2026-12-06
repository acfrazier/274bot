//! Session-boundary vocabulary: handshake, queue, gate and end causes.

use std::time::Duration;

use crate::identity::{Deadline, Fence, SessionKey, SlotKey};

use crate::process_condition::{ConditionId, ProcessCapability};

use super::intent::IntentGeneration;

/// The handshake a login attempt sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandshakeKind {
    /// A fresh login (opcode 16).
    Fresh,
    /// A reconnect into a kept world (opcode 18).
    Reconnect,
}

/// Why a queued slot is not granted yet; the numbers are current pacing policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueBlocker {
    /// Another bot's handshake has not returned: one handshake in flight at a time.
    Handshake,
    /// The minimum gap after a prior login start (2 server ticks, 1200 ms from
    /// the attempt's connect) or this slot's own clean-release wait (5 s probe
    /// cadence inside a 30 s budget after its own clean logout).
    Spacing {
        /// When the gap ends.
        until: Deadline,
    },
    /// The address reached the server's attempt limit (29 attempts per 60 s idle
    /// window).
    AddressBudget {
        /// Attempts counted against the limit.
        attempts: u32,
        /// When the budget frees, if known.
        until: Option<Deadline>,
    },
    /// This device id reached the server's per-device limit (4 grants, then the
    /// remaining 15 s TTL).
    DeviceBudget {
        /// When the budget frees, if known.
        until: Option<Deadline>,
    },
    /// A previous attempt's socket is not yet acknowledged closed; no grant
    /// until it is (one handshake at a time).
    Retiring,
    /// The server refused login response 16 ("too many login attempts"). The
    /// shared hold ends at this instant, not at an address or device TTL.
    ServerHold {
        /// When the server-imposed hold ends.
        until: Deadline,
    },
}

/// The failed step of the current `Client::login` transport. The client reports
/// a structured stage and I/O kind; its human-readable detail stays in the
/// existing login error/status, not in an event discriminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransportFailure {
    /// Connection setup, including DNS, TCP, TLS and WebSocket upgrade on the
    /// current transport.
    Connect,
    /// A handshake read failed.
    Read,
    /// A handshake write failed.
    Write,
    /// The peer closed a handshake read, including a partial seed.
    Closed,
}

impl TransportFailure {
    /// Classify the structured error returned by the current client. A
    /// connect-stage TLS error is Connect: the client stringifies TLS setup before
    /// producing the error.
    pub const fn classify(error: &client::client::LoginTransportError) -> Self {
        use client::client::LoginStage;
        match error.stage {
            LoginStage::Connect => Self::Connect,
            LoginStage::SendHello | LoginStage::SendLogin => Self::Write,
            LoginStage::ReadHello
            | LoginStage::ReadSeed
            | LoginStage::ReadResponse
            | LoginStage::ReadTransferDelay
            | LoginStage::ReadAccept => {
                if matches!(error.kind, std::io::ErrorKind::UnexpectedEof) {
                    Self::Closed
                } else {
                    Self::Read
                }
            }
        }
    }
}

/// Why an attempt ended without a server handshake outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AbortedAttempt {
    /// The server answered after the lease ended; the slot rejected it.
    LateSuccess,
    /// An attempt-cancelling row fired.
    Cancelled,
    /// The absolute deadline passed.
    Deadline,
    /// Name resolution failed or timed out.
    Resolve,
    /// A real transport failure during the current client's handshake.
    Transport(TransportFailure),
}

/// Why a session ended: the client's exit reason, plus the two ends the owner
/// produces itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionEndCause {
    /// The server logged the client out: operator logout, world change or
    /// idle. The only clean end.
    ServerLogout,
    /// The read side reached end of stream.
    ReadEof,
    /// A read error.
    ReadError,
    /// A write error.
    WriteError,
    /// The WebSocket peer closed.
    WebSocketClose,
    /// A TLS error.
    TlsError,
    /// The dead-server deadline passed with no traffic.
    DeadServerDeadline,
    /// An unknown opcode or a decode error.
    ProtocolError,
    /// The connection was lost.
    ConnectionLost,
    /// The slot was removed or the process shut down.
    Removed,
    /// The process service the session depended on became unavailable: its
    /// network and session effect authority is invalidated and the condition is
    /// projected instead of Ready or recovery. Not clean, not resumable, never
    /// counted by the repeat guard: the retry is refused at admission until the
    /// process restarts, while the login intent is preserved.
    ServiceUnavailable {
        /// The latched condition.
        condition: ConditionId,
    },
}

impl SessionEndCause {
    /// Classify the client's exit reason: clean iff `ServerLogout`.
    pub fn classify(reason: &client::client::client::SessionExitReason) -> Self {
        use client::client::client::SessionExitReason as Exit;
        match reason {
            Exit::ServerLogout { .. } => Self::ServerLogout,
            Exit::ReadEof => Self::ReadEof,
            Exit::ReadError { .. } => Self::ReadError,
            Exit::WriteError { .. } => Self::WriteError,
            Exit::WebSocketClose { .. } => Self::WebSocketClose,
            Exit::TlsError { .. } => Self::TlsError,
            Exit::DeadServerDeadline { .. } => Self::DeadServerDeadline,
            Exit::ProtocolError { .. } | Exit::ConnectionLost => transport_exit(reason),
        }
    }

    /// Whether this end is clean: a server logout or the owner's own
    /// removal. Every other end is unexpected.
    pub const fn is_clean(self) -> bool {
        matches!(self, Self::ServerLogout | Self::Removed)
    }

    /// Whether the owner's repeat guard counts this end: every unexpected
    /// transport end does; a removal or a process-service outage never does.
    pub const fn counts_toward_repeat_guard(self) -> bool {
        !matches!(
            self,
            Self::ServerLogout | Self::Removed | Self::ServiceUnavailable { .. }
        )
    }
}

fn transport_exit(reason: &client::client::client::SessionExitReason) -> SessionEndCause {
    use client::client::client::SessionExitReason as Exit;
    match reason {
        Exit::ProtocolError { .. } => SessionEndCause::ProtocolError,
        Exit::ConnectionLost => SessionEndCause::ConnectionLost,
        _ => SessionEndCause::ProtocolError,
    }
}

/// Why the slot holds its script while the session is otherwise usable. Holds
/// are a set: each reason is held once and released by its own
/// [`SessionEventOut::Released`], so a guardian hold outlives every other release
/// and no readiness event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoldReason {
    /// The welcome modal is up.
    WelcomeModal,
    /// The random-event guardian acts; it freezes the seat whatever owns the
    /// foreground.
    Guardian,
    /// A session boundary is being applied.
    SessionBoundary,
}

impl HoldReason {
    /// Every reason, for exhaustive checks.
    pub const ALL: [HoldReason; 3] = [
        HoldReason::WelcomeModal,
        HoldReason::Guardian,
        HoldReason::SessionBoundary,
    ];

    const fn bit(self) -> u8 {
        match self {
            Self::WelcomeModal => 1,
            Self::Guardian => 2,
            Self::SessionBoundary => 4,
        }
    }
}

/// The one session boundary event every consumer reads. Carried as
/// [`crate::identity::Event`] with a slot scope, or a session scope for
/// `SceneReady`, `SessionEnded`, `Held` and `Released`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEventOut {
    /// Assets and cache prepared; the slot may queue.
    Prepared,
    /// The slot holds a FIFO place.
    Queued {
        /// 1-based place.
        place: u16,
        /// Queue length.
        total: u16,
        /// Why not granted yet, if blocked.
        blocker: Option<QueueBlocker>,
    },
    /// A handshake attempt started.
    AttemptStarted {
        /// Fresh login or reconnect.
        kind: HandshakeKind,
        /// The world selected, if pinned.
        world: Option<u16>,
    },
    /// The server accepted the handshake.
    HandshakeOk {
        /// Fresh login or reconnect.
        kind: HandshakeKind,
    },
    /// The server refused the handshake.
    HandshakeRefused {
        /// The login response code.
        code: u8,
        /// The retry the policy selected, if any.
        retry_after: Option<Duration>,
    },
    /// The attempt ended without a handshake outcome.
    HandshakeAborted {
        /// Why.
        reason: AbortedAttempt,
    },
    /// The slot's next step needs a capability the process lost: no attempt is
    /// started, and none is retried, before the process restarts; the login
    /// intent is preserved. Slot-scoped.
    Unavailable {
        /// The capability the step needed.
        capability: ProcessCapability,
        /// The latched condition that refused it.
        condition: ConditionId,
    },
    /// The scene is built and the local player seen: the one event that lets
    /// scripts tick. Session-scoped; idempotent for the current session and
    /// stale for any other.
    SceneReady,
    /// The session ended. Session-scoped.
    SessionEnded {
        /// Why.
        cause: SessionEndCause,
        /// The client kept its world, so the next handshake may reconnect.
        resumable: bool,
    },
    /// The script is held while the session stays up. Session-scoped.
    Held {
        /// Why.
        why: HoldReason,
    },
    /// A hold lifted: only the hold of the same reason. Session-scoped.
    Released {
        /// Which hold.
        why: HoldReason,
    },
    /// The owner applied the mailbox generation; the frontend settles its
    /// pending operation on this acknowledgement.
    IntentApplied {
        /// The acknowledged generation.
        generation: IntentGeneration,
    },
}

/// Why the session gate refused to begin a session or observe an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SessionGateError {
    /// The session belongs to another slot.
    #[error("session {offered:?} belongs to another slot; this gate serves {expected:?}")]
    WrongSlot {
        /// The slot this gate serves.
        expected: SlotKey,
        /// The session offered.
        offered: SessionKey,
    },
    /// The session's epoch is not newer than the newest one begun: an ended
    /// or superseded session never begins again.
    #[error("session {offered:?} is not newer than {latest:?}; an ended or superseded epoch cannot begin again")]
    ObsoleteEpoch {
        /// The newest session begun.
        latest: SessionKey,
        /// The session offered.
        offered: SessionKey,
    },
    /// The event is stamped with a session that is not the current one
    /// (ended, superseded, never begun or still to begin); it changed
    /// nothing.
    #[error("event stamped {stamped:?} is stale; the current session is {current:?}")]
    StaleSession {
        /// The current session, if one is begun and not ended.
        current: Option<SessionKey>,
        /// The session the event carried.
        stamped: SessionKey,
    },
}

/// Derives "the script may tick" from session events: only between
/// `SceneReady` and `SessionEnded` of the session the owner authorized with
/// [`begin`](Self::begin), and only while no hold is set. The owner's
/// authorization is the fence ([`crate::identity::Fence`] over
/// [`SessionKey`]); no arriving event changes which session is current, and
/// an event stamped with any other session is stale and changes nothing.
#[derive(Debug)]
pub struct SessionGate {
    slot: SlotKey,
    /// The newest session ever begun: an ended or superseded epoch never
    /// begins again.
    latest: Option<SessionKey>,
    current: Fence<SessionKey>,
    ready: bool,
    holds: u8,
}

impl SessionGate {
    /// A gate for `slot` with no session begun.
    pub const fn new(slot: SlotKey) -> Self {
        Self {
            slot,
            latest: None,
            current: Fence::new(),
            ready: false,
            holds: 0,
        }
    }

    /// The slot this gate serves.
    pub const fn slot(&self) -> SlotKey {
        self.slot
    }

    /// Authorize `session` as the current one: the owner calls this at the
    /// session boundary that minted the key ([`SessionKey::next`]). Refused
    /// for another slot or an epoch not newer than the newest begun. A
    /// session still current is superseded (its late events become stale);
    /// readiness and holds start over.
    pub fn begin(&mut self, session: SessionKey) -> Result<(), SessionGateError> {
        if session.slot() != self.slot {
            return Err(SessionGateError::WrongSlot {
                expected: self.slot,
                offered: session,
            });
        }
        if let Some(latest) = self.latest {
            if session.epoch() <= latest.epoch() {
                return Err(SessionGateError::ObsoleteEpoch {
                    latest,
                    offered: session,
                });
            }
        }
        self.latest = Some(session);
        self.current.arm(session);
        self.ready = false;
        self.holds = 0;
        Ok(())
    }

    /// Reduce one event stamped with `session`. Only the current session's
    /// events apply: `SceneReady` makes it ready (again, without touching
    /// holds); `SessionEnded` ends it for good; `Held`/`Released` set and
    /// clear the hold of their reason; every other event changes nothing.
    pub fn observe(
        &mut self,
        session: SessionKey,
        event: &SessionEventOut,
    ) -> Result<(), SessionGateError> {
        self.current
            .admit(session)
            .map_err(|rejected| SessionGateError::StaleSession {
                current: rejected.current(),
                stamped: session,
            })?;
        match event {
            SessionEventOut::SceneReady => self.ready = true,
            SessionEventOut::SessionEnded { .. } => {
                self.current.revoke();
                self.ready = false;
                self.holds = 0;
            }
            SessionEventOut::Held { why } => self.holds |= why.bit(),
            SessionEventOut::Released { why } => self.holds &= !why.bit(),
            SessionEventOut::Prepared
            | SessionEventOut::Queued { .. }
            | SessionEventOut::AttemptStarted { .. }
            | SessionEventOut::HandshakeOk { .. }
            | SessionEventOut::HandshakeRefused { .. }
            | SessionEventOut::HandshakeAborted { .. }
            | SessionEventOut::Unavailable { .. }
            | SessionEventOut::IntentApplied { .. } => {}
        }
        Ok(())
    }

    /// The session the owner authorized and has not ended, ready or not.
    pub const fn current(&self) -> Option<SessionKey> {
        self.current.current()
    }

    /// The session scripts may tick in, if any.
    pub const fn ready(&self) -> Option<SessionKey> {
        if self.ready && self.holds == 0 {
            self.current.current()
        } else {
            None
        }
    }

    /// The session scripts may tick in once the hold of `why` is set aside:
    /// the ready session with every other hold released. The Guardian's own
    /// Fight child acts under its hold, never under another reason's.
    pub const fn ready_ignoring(&self, why: HoldReason) -> Option<SessionKey> {
        if self.ready && self.holds & !why.bit() == 0 {
            self.current.current()
        } else {
            None
        }
    }

    /// Whether the current session is held for any reason.
    pub const fn held(&self) -> bool {
        self.current.current().is_some() && self.holds != 0
    }

    /// Whether the current session is held for `why`.
    pub const fn held_by(&self, why: HoldReason) -> bool {
        self.current.current().is_some() && self.holds & why.bit() != 0
    }
}

/// The run's phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunPhase {
    /// No run.
    Idle,
    /// Preparation or Load setup.
    Starting,
    /// Ticking when the session gate allows.
    Running,
    /// Operator pause.
    Paused,
    /// Bounded stop and disposal.
    Stopping,
    /// A failed run retained for its diagnostic.
    Error,
}

/// The session hold on a run: distinct from operator pause. Running stays
/// Running plus `SessionHeld`, Paused stays Paused plus `SessionHeld`; both
/// clocks and effects stay held until the next Ready. Only Stop ends the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionHeld {
    since: Option<SessionKey>,
}

impl SessionHeld {
    /// A hold since the end of `since`, if the session is known.
    pub const fn new(since: Option<SessionKey>) -> Self {
        Self { since }
    }

    /// The session whose end holds the run, if it is known.
    pub const fn since(self) -> Option<SessionKey> {
        self.since
    }
}
