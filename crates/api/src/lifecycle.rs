//! Operator intent and session-boundary vocabulary for one slot lifetime.
//!
//! [`IntentMailbox`] reduces operator intent by generation; [`SessionEventOut`]
//! is the single session boundary consumers read. The mailbox holds no clock,
//! lock or attempt token: its owner supplies the repeat-guard history, the
//! clean-release evidence and the process-condition ledger.

mod facts;
mod intent;
mod mailbox;
mod mailbox_post;
mod mailbox_read;
mod session;

pub use facts::{
    Acknowledgement, AttemptCancellation, LifecycleFact, LoginHold, LoginRefusal, MailboxError,
    MailboxGeneration, PostReceipt, RowMeaning, RunEffect, SessionEffect,
};
pub use intent::{
    Intent, IntentCommand, IntentGeneration, LoginIntent, LoginLatch, MemoryMode, ParkReason,
    WorldChoice,
};
pub use mailbox::IntentSnapshot;
pub use session::{
    AbortedAttempt, HandshakeKind, HoldReason, QueueBlocker, RunPhase, SessionEndCause,
    SessionEventOut, SessionGate, SessionGateError, SessionHeld, TransportFailure,
};

/// The generation-stamped operator-intent mailbox: one per slot lifetime,
/// written by control threads and read by the slot, a pure reducer with the
/// row semantics of [`Intent::meaning`]. It holds no lock of another owner,
/// no attempt token and no clock; the owner that posts an attempt-cancelling
/// row fires the attempt it holds, and the owner's clock counts the repeat
/// guard. A refused row or fact changes nothing.
#[derive(Debug)]
pub struct IntentMailbox {
    generation: IntentGeneration,
    cancellation: IntentGeneration,
    login: LoginIntent,
    /// The outstanding clean-logout boundary, if a logout is wanted: the
    /// generation of the command that opened it. An agreeing refresh keeps
    /// it; its matching acknowledgement or the session's exit settles it
    /// once, and an acknowledgement read under an older or an already
    /// settled boundary is stale.
    logout: Option<IntentGeneration>,
    /// A turnover (Relog now, Switch world) is open on the live session: its
    /// logout half is wanted or pressed, and its login half is owed once the
    /// session exits. A stronger row supersedes it.
    turnover: bool,
    latch: Option<LoginLatch>,
    error_hold: Option<LoginHold>,
    auto_login: bool,
    script_needs_session: bool,
    world: WorldChoice,
    world_generation: u64,
    memory: Option<MemoryMode>,
    session_online: bool,
    work_reset_pending: bool,
    reconnect: bool,
    last_exit_clean: bool,
    closed: bool,
}
