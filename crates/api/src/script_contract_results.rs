//! Completion, refusal, cancellation and retained-result vocabulary.
//!
//! Split from `script_contract` so the terminal-side values stay together:
//! refusals and aborts, the settlement envelope, carried decisions and
//! prompts, sequence rings, and the retained result record.

use crate::identity::{Cancellation, RequestId, Settlement};
use crate::script_contract::ContractError;
use std::num::{NonZeroU32, NonZeroU64};

/// Closed admission/effect refusal vocabulary (§25 R5-9.1 plus §28.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// Live, root, leaf-reservation or pending capacity is unavailable.
    #[error("busy")]
    Busy,
    /// A live Started child already occupies the parent's child slot.
    #[error("parent busy")]
    ParentBusy,
    /// Exact parent revocation proof.
    #[error("parent not live")]
    ParentNotLive,
    /// The child would exceed the inclusive depth bound.
    #[error("lineage depth")]
    LineageDepth,
    /// Local pending payload/handle custody exceeds its bound.
    #[error("arguments too large")]
    ArgsTooLarge,
    /// Unpinned parent lookup is below the history/generation floor.
    #[error("history expired")]
    HistoryExpired,
    /// Unrecognized family or external authority, not forged completion.
    #[error("unknown request")]
    Unknown,
    /// A machine attempted an effect while waiting for its decision.
    #[error("awaiting decision")]
    AwaitingDecision,
}
/// Seat-specific reason detail, carried beside the shared Cancellation value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortReason {
    /// Non-kept reset. Local settlement, no published seat terminal.
    Reset,
    /// Replacement of an exclusive Capability subtree.
    Superseded,
    /// Stop. No JS settlement or published seat terminal.
    Terminated,
    /// Manual Combat takeover; walking takeover remains Done(false).
    UserInput,
    /// Descendant of a revoked parent, settled leaf-first.
    ParentAborted,
}
impl AbortReason {
    /// Project the detailed reason into F0's shared cancellation vocabulary.
    pub const fn cancellation(self) -> Cancellation {
        match self {
            Self::Superseded => Cancellation::Superseded,
            Self::Terminated => Cancellation::Operator,
            Self::Reset | Self::UserInput | Self::ParentAborted => Cancellation::ScopeInvalidated,
        }
    }
}
/// Completion payload. A refusal is a terminal completion of a never-live start.
#[derive(Debug, PartialEq, Eq)]
pub enum Completion<T> {
    /// The entry's machine completed, including timeout/manual-walk false.
    Done(T),
    /// Admission refused with a result credit, or locally before transfer.
    Refused(Refusal),
}
/// Script outcome composed over the one F0 Settlement envelope. Detailed
/// abort reasons do not establish a second cancellation/settlement protocol.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome<T, E> {
    settlement: Settlement<Completion<T>, E>,
    abort: Option<AbortReason>,
}
impl<T, E> Outcome<T, E> {
    /// Ordinary machine completion; does not revoke captured authority.
    pub fn done(value: T) -> Self {
        Self {
            settlement: Settlement::Completed(Completion::Done(value)),
            abort: None,
        }
    }
    /// Native/hook failure. Thrown JS values stay local to the isolate.
    pub fn failed(error: E) -> Self {
        Self {
            settlement: Settlement::Failed(error),
            abort: None,
        }
    }
    /// Refusal, distinct from stale-stamp drop or credit deferral.
    pub fn refused(reason: Refusal) -> Self {
        Self {
            settlement: Settlement::Completed(Completion::Refused(reason)),
            abort: None,
        }
    }
    /// External revocation with its shared and script-specific reasons.
    pub fn aborted(reason: AbortReason) -> Self {
        Self {
            settlement: Settlement::Cancelled(reason.cancellation()),
            abort: Some(reason),
        }
    }
    /// Borrow the shared terminal envelope.
    pub const fn settlement(&self) -> &Settlement<Completion<T>, E> {
        &self.settlement
    }
    /// Detailed revocation reason, absent for ordinary Done/Failed/Refused.
    pub const fn abort_reason(&self) -> Option<AbortReason> {
        self.abort
    }
    /// Ordinary completion and HookThrew do not revoke accepted authority.
    pub const fn revokes_authority(&self) -> bool {
        self.abort.is_some()
    }
    /// Consume the outcome into the shared settlement and reason detail.
    pub fn into_settlement(self) -> (Settlement<Completion<T>, E>, Option<AbortReason>) {
        (self.settlement, self.abort)
    }
}
/// Hook cancellation is a control, not always a revocation (§25 R5-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackCancelReason {
    /// End only the named row as Failed. Detached children survive.
    HookThrew,
    /// Cancel the named subtree leaf-first, including pending hybrid starts.
    ParentAborted,
}
/// One carried callback cancellation (§28.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallbackCancellation {
    of: RequestId,
    reason: CallbackCancelReason,
}
impl CallbackCancellation {
    /// Name the control's target and semantic reason.
    pub const fn new(of: RequestId, reason: CallbackCancelReason) -> Self {
        Self { of, reason }
    }
    /// Target request.
    pub const fn of(self) -> RequestId {
        self.of
    }
    /// Hook failure or hybrid parent revocation.
    pub const fn reason(self) -> CallbackCancelReason {
        self.reason
    }
}
/// Nonzero per-request decision sequence; exhausted sequences never wrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DecisionSequence(NonZeroU32);
impl DecisionSequence {
    /// First decision of a live request.
    pub const FIRST: Self = Self(NonZeroU32::MIN);
    /// Decode a prompt/answer sequence. Zero names no decision.
    pub const fn from_raw(value: u32) -> Option<Self> {
        match NonZeroU32::new(value) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
    /// Its wire-compatible value.
    pub const fn get(self) -> u32 {
        self.0.get()
    }
    /// Next prompt. Exhaustion is a protocol error, not sequence reuse.
    pub fn next(self) -> Result<Self, ContractError> {
        self.get()
            .checked_add(1)
            .and_then(Self::from_raw)
            .ok_or(ContractError::SequenceExhausted)
    }
}
/// Typed callback answer retained until decision acknowledgement or terminal receipt.
#[derive(Debug)]
pub struct Decide<A> {
    of: RequestId,
    sequence: DecisionSequence,
    answer: A,
}
impl<A> Decide<A> {
    /// Capture the actual observation-based answer once.
    pub const fn new(of: RequestId, sequence: DecisionSequence, answer: A) -> Self {
        Self {
            of,
            sequence,
            answer,
        }
    }
    /// Request whose prompt was answered.
    pub const fn of(&self) -> RequestId {
        self.of
    }
    /// Prompt sequence, not a progress-ring event sequence.
    pub const fn sequence(&self) -> DecisionSequence {
        self.sequence
    }
    /// Borrow the answer without cloning it.
    pub const fn answer(&self) -> &A {
        &self.answer
    }
    /// Transfer the owned answer.
    pub fn into_answer(self) -> A {
        self.answer
    }
}
/// A retained prompt lives on the status page, never in an overflowing progress ring.
#[derive(Debug)]
pub struct Prompt<A> {
    sequence: DecisionSequence,
    point: &'static str,
    args: A,
}
impl<A> Prompt<A> {
    /// Record the decision point and the observation the machine decided on.
    pub const fn new(sequence: DecisionSequence, point: &'static str, args: A) -> Self {
        Self {
            sequence,
            point,
            args,
        }
    }
    /// Per-request prompt sequence.
    pub const fn sequence(&self) -> DecisionSequence {
        self.sequence
    }
    /// Family-specific callback point.
    pub const fn point(&self) -> &'static str {
        self.point
    }
    /// Borrowed observation-based arguments.
    pub const fn args(&self) -> &A {
        &self.args
    }
}
/// Monotone terminal sequence. Zero is only the initial consumption watermark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TerminalSequence(NonZeroU64);
impl TerminalSequence {
    /// First terminal in a run/generation.
    pub const FIRST: Self = Self(NonZeroU64::MIN);
    /// Decode a published sequence. Zero is not a terminal.
    pub const fn from_raw(value: u64) -> Option<Self> {
        match NonZeroU64::new(value) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
    /// Wire-compatible sequence.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
    /// Advance without wrapping.
    pub fn next(self) -> Result<Self, ContractError> {
        self.get()
            .checked_add(1)
            .and_then(Self::from_raw)
            .ok_or(ContractError::SequenceExhausted)
    }
}
/// Retained immutable terminal record. The mutable publisher uses F0's
/// `identity::Terminal` for exactly-once publication/consumption.
#[derive(Debug)]
pub struct ResultRecord<T, E> {
    of: RequestId,
    sequence: TerminalSequence,
    outcome: Outcome<T, E>,
}
impl<T, E> ResultRecord<T, E> {
    /// Assign the terminal's sequence when its existing credit converts.
    pub const fn new(of: RequestId, sequence: TerminalSequence, outcome: Outcome<T, E>) -> Self {
        Self {
            of,
            sequence,
            outcome,
        }
    }
    /// Request whose live credit became retained, or the refused start.
    pub const fn of(&self) -> RequestId {
        self.of
    }
    /// Ascending settlement sequence.
    pub const fn sequence(&self) -> TerminalSequence {
        self.sequence
    }
    /// Borrow the result until the adapter reports its consumption watermark.
    pub const fn outcome(&self) -> &Outcome<T, E> {
        &self.outcome
    }
    /// Transfer the result once at the owning terminal cell.
    pub fn into_outcome(self) -> Outcome<T, E> {
        self.outcome
    }
}
