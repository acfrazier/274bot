//! Slot-owned request forest and captured gameplay authority (§28).
//! The slot calls this on its own tick; no worker, isolate, or alternate action
//! scheduler lives here. Rows keep their push-time lease until host dispatch.
use api::identity::{RequestId, RequestNamespace};
use api::script_contract::{
    dispatch_disposition, AbortReason, AdmissionWitness, AuthorityBoundary, AuthorityStatus,
    CallbackCancelReason, CapturedAuthority, ChildOrigin, DecisionSequence, DispatchDisposition,
    DispatchFacts, EmissionClass, EmissionProof, Refusal, RequestClass, RequestStamp,
    MAX_ENCODED_GAMEPLAY, MAX_INTERACT_REQS, MAX_LINEAGE_DEPTH, MAX_LIVE, MAX_LIVE_LEAVES,
    MAX_RESULTS, MAX_ROOTS, MAX_WALK_RELEASES, REVOKED_RING,
};
use api::selected::RunKey;
use std::collections::VecDeque;

use super::request::NativeKind;
use super::services::PromptPoint;
use super::NativePhase;

/// A terminal's class. Family-specific values and JS thrown objects remain
/// with their real machine or isolate; the seat never copies or synthesizes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatTerminal {
    Done,
    Failed,
    Refused(Refusal),
    Aborted(AbortReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatResult {
    pub id: RequestId,
    pub seq: u64,
    pub outcome: SeatTerminal,
    pub prior_parent: Option<RequestId>,
    /// Session captured while this entry was live. A row already emitted in
    /// the isolate can arrive after this terminal without becoming root.
    pub session: Option<RequestId>,
    pub authority_revoked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatEntry {
    pub id: RequestId,
    pub parent: Option<RequestId>,
    pub kind: NativeKind,
    pub origin: ChildOrigin,
    pub depth: u8,
    pub decisions_consumed: u32,
    pub prompt: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Admitted,
    Refused(Refusal),
    Cancelled,
    Deferred,
    Duplicate,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatError {
    SequenceExhausted,
    Capacity,
    InvalidAuthority,
    ProtocolDefect,
    Held,
    AwaitingDecision,
    PromptTooLarge,
}

/// One current, level-triggered native callback prompt. The native family
/// owns the decision point and bounded structured-clone arguments; the seat
/// retains them until a matching Decide or terminal.
#[derive(Debug)]
pub struct SeatPrompt {
    pub id: RequestId,
    pub seq: DecisionSequence,
    pub point: PromptPoint,
    pub args: Vec<u8>,
}

/// A consumed answer waiting for the native family to resume its request.
#[derive(Debug, PartialEq, Eq)]
pub struct SeatAnswer {
    pub id: RequestId,
    pub seq: DecisionSequence,
    pub answer: Vec<u8>,
}

/// A carried decision either answered the current prompt, was a late copy,
/// or contradicted the live entry's prompt sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatDecisionStatus {
    Consumed,
    Late,
    Invalid,
    Held,
}

/// The producer's proven push-time identity. An external nonzero id with no
/// registered producer is not an ordinary completed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmissionSource {
    Root,
    Owner(RequestId),
    Mirror {
        owner: RequestId,
        parent: Option<RequestId>,
    },
    Pending {
        owner: RequestId,
        parent: Option<RequestId>,
        kind: NativeKind,
    },
    PendingMirror {
        owner: RequestId,
        pending: RequestId,
        parent: Option<RequestId>,
        kind: NativeKind,
    },
    InvalidExternal(RequestId),
}

/// An action's immutable push-time authority, kept with its payload.
/// `None` is the ordinary root action, not a forged nonzero owner.
#[derive(Debug)]
struct SeatRow<R> {
    payload: R,
    class: EmissionClass,
    authority: Option<CapturedAuthority>,
    witness: AdmissionWitness,
    pending_owner: Option<RequestId>,
    proof: EmissionProof,
    boundary: AuthorityBoundary,
    release: Option<api::script_contract::Release>,
    reserved_policy: bool,
    walk: Option<RequestId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WalkReleaseState {
    Reserved,
    Armed,
    Queued,
}

#[derive(Clone, Copy)]
struct WalkReleaseSlot {
    id: RequestId,
    state: WalkReleaseState,
}

/// How one `SeatPage` dispatch attempt ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatPageOutcome {
    /// The surface accepted the paired page and the dispatch.
    Accepted,
    /// The surface refused the paired page, so it refused the dispatch too.
    RefusedPage,
    /// The surface accepted the page and refused the dispatch.
    RefusedDispatch,
}

/// Counts of the `SeatPage` dispatch attempts, by outcome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeatPageCounts {
    /// Dispatches the surface accepted.
    pub accepted: u32,
    /// Attempts whose paired page the surface refused.
    pub refused_page: u32,
    /// Attempts whose page was accepted and whose dispatch was refused.
    pub refused_dispatch: u32,
}

/// One bounded forest, terminal ledger, history and row queue. The row type is
/// the caller's owned payload; native-only builds instantiate it without V8.
/// Capacity is reserved once, on the first real script/seat activation.
pub struct GameplaySeat<R> {
    run: RunKey,
    live: Vec<SeatEntry>,
    prompts: Vec<SeatPrompt>,
    answers: Vec<SeatAnswer>,
    machine_phases: [Option<(RequestId, NativePhase)>; MAX_LIVE],
    results: Vec<SeatResult>,
    revoked: Vec<RequestId>,
    isolate_floor: u64,
    host_floor: u64,
    max_isolate: u64,
    max_host: u64,
    mirror_revoked: Vec<RequestId>,
    mirror_floor: u64,
    max_mirror: u64,
    mirror_revokes_consumed: u64,
    next_seq: u64,
    consumed_seq: u64,
    queued: VecDeque<SeatRow<R>>,
    in_flight: Vec<SeatRow<R>>,
    walk_releases: [Option<WalkReleaseSlot>; MAX_WALK_RELEASES],
    gather_release: bool,
    combat_release: bool,
    held: bool,
    stopped: bool,
    dropped: u64,
    late_controls: u64,
    /// Changes to prompts, consumed decisions and published results since the
    /// seat was armed. Admissions, phases and acknowledgements do not count.
    answer_seq: u64,
    /// The `answer_seq` that the page of the last accepted `SeatPage`
    /// dispatch carried.
    answer_dispatched: u64,
    /// The result sequence the seat had when the last accepted `SeatPage`
    /// dispatch was captured: the release floor of the next attempt.
    terminal_dispatched: u64,
    /// Diagnostic counts of the seat page dispatches observe attempted.
    page_counts: SeatPageCounts,
}

pub(super) fn group(kind: NativeKind) -> Option<NativeKind> {
    match kind {
        NativeKind::BankPlan => Some(NativeKind::BankPlan),
        NativeKind::Dialogue
        | NativeKind::MakeX
        | NativeKind::Shop
        | NativeKind::PartnerTrade
        | NativeKind::Teleport
        | NativeKind::Reach
        | NativeKind::Prayer
        | NativeKind::Autocast
        | NativeKind::Special
        | NativeKind::Modals
        | NativeKind::Fire
        | NativeKind::Clue
        | NativeKind::Duel
        | NativeKind::CakeStall
        | NativeKind::CastNpc
        | NativeKind::Acquire => Some(kind),
        NativeKind::Walk
        | NativeKind::Gather
        | NativeKind::Combat
        | NativeKind::Hunt
        | NativeKind::Quester
        | NativeKind::DeathRecovery
        | NativeKind::QuestProgress
        | NativeKind::BankNearest
        | NativeKind::PeriodicBank
        | NativeKind::Trade => None,
    }
}

mod cancel;
mod dispatch;
mod lifecycle;
mod publish;
mod push;
mod revoke;
mod start;
pub(crate) use start::StartFlags;
mod state;
mod walks;
