//! Frozen native script values (F0 item 3, §25 as superseded by §28).
//!
//! These definitions do not activate a seat, encode a wire, or own a runtime.
//! `script::native` supplies behavior and typed family arguments. The seat model
//! is a dev-only conformance oracle, not a product dependency.
#![warn(missing_docs)]

use crate::identity::{ExecutionId, RequestId, Scope, SessionKey};
use crate::selected::RunKey;
use std::num::NonZeroU32;

#[path = "script_contract_authority.rs"]
mod script_contract_authority;
#[path = "script_contract_results.rs"]
mod script_contract_results;
pub use script_contract_authority::{
    dispatch_disposition, AdmissionWitness, AuthorityBoundary, AuthorityStatus, CapturedAuthority,
    ChildOrigin, DispatchDisposition, DispatchFacts, EmissionClass, EmissionProof, Lineage,
    RequestClass, SessionFamily,
};
pub use script_contract_results::{
    AbortReason, CallbackCancelReason, CallbackCancellation, Completion, Decide, DecisionSequence,
    Outcome, Prompt, Refusal, ResultRecord, TerminalSequence,
};

/// Maximum admitted entries (§28.3).
pub const MAX_LIVE: usize = 16;
/// Maximum roots and reserved future root positions (§28.3).
pub const MAX_ROOTS: usize = 4;
/// Every live leaf reserves one of the four future root positions (§28.3).
pub const MAX_LIVE_LEAVES: usize = MAX_ROOTS;
/// Maximum seat depth, including the root (§28.3).
pub const MAX_LINEAGE_DEPTH: usize = 4;
/// Shared live plus retained-terminal credits (§25 R5-8.1).
pub const MAX_RESULTS: usize = 32;
/// Maximum unacknowledged starts (§28.4).
pub const MAX_PENDING_STARTS: usize = 32;
/// Maximum carried decisions, one per live prompt (§28.5).
pub const MAX_DECIDE_CARRY: usize = 16;
/// Maximum carried cancellations, including pending hybrid children (§28.5).
pub const MAX_CANCEL_CARRY: usize = MAX_LIVE + MAX_PENDING_STARTS;
/// Exact unpinned revocation-history capacity (§28.2).
pub const REVOKED_RING: usize = 64;
/// Pre-cutover held walk requests (§25 R5-1.2).
pub const HELD_WALKS: usize = 8;
/// Calls per row per tick, across passes (§25 R5-6.3).
pub const CALLS_PER_TICK: usize = 256;
/// Synchronous asks per machine step (§25 R5-6.3).
pub const ASKS_PER_STEP: usize = 512;
/// Maximum interaction rows and early gameplay-gate capacity (§28.5).
pub const MAX_INTERACT_REQS: usize = 256;
/// Reserved legacy Walk releases (§28.5).
pub const MAX_WALK_RELEASES: usize = 16;
/// Walk releases plus coalesced GatherStop and CombatStop (§28.5).
pub const MAX_RELEASES: usize = MAX_WALK_RELEASES + 2;
/// One reserved run-policy row (§28.5).
pub const MAX_RUN_POLICY: usize = 1;
/// Reserved control/release rows, independent of gameplay occupancy (§28.5).
pub const CONTROL_RESERVATION: usize =
    MAX_PENDING_STARTS + MAX_DECIDE_CARRY + MAX_CANCEL_CARRY + MAX_RUN_POLICY + MAX_RELEASES;
/// Encoder gameplay/lifecycle capacity. Unused reservation does not enlarge it.
pub const MAX_ENCODED_GAMEPLAY: usize = MAX_INTERACT_REQS - CONTROL_RESERVATION;
/// Maximum charge of one pending start, excluding script-owned closure heap.
pub const MAX_START_CHARGE: usize = 64 * 1024;
/// Fixed metadata charged for one canonical pending payload (§28.4).
pub const START_METADATA: usize = 128;
/// Charge for each rooted callback handle (§28.4).
pub const HOOK_CHARGE: usize = 16;
/// Maximum encoded arguments of one native prompt, retained until answered.
pub const PROMPT_ARGS_MAX_BYTES: usize = 256;
/// Maximum rooted callback handles per pending start (§28.4).
pub const MAX_HOOKS: usize = 32;
/// Existing Gather encoded-settings limit, not a general argument-size limit.
pub const GATHER_SETTINGS_MAX_BYTES: usize = 4 * 1024;

/// Family-typed progress payload (§25 R5-9.1). Decisions are deliberately
/// absent: a prompt is durable page state and cannot be lost to ring overflow.
#[derive(Debug)]
pub enum NativeEvent<P, K, L, R> {
    /// Family phase observation.
    Phase(P),
    /// One ordered kill event, not a per-tick aggregate.
    Kill(K),
    /// Typed log identifier and arguments, owned by the family.
    Log(L),
    /// Family decision point and the observation it decided on.
    Reevaluate(R),
    /// Number of progress events lost, never a lost prompt.
    Lost(NonZeroU32),
}
/// Per-request sequenced progress payload. A publisher wraps this value in
/// F0's `identity::Event` with its existing Scope; it is not another notifier.
#[derive(Debug)]
pub struct NativeProgress<E> {
    of: RequestId,
    sequence: NonZeroU32,
    event: E,
}
impl<E> NativeProgress<E> {
    /// Construct one event with its nonzero, per-request sequence.
    pub const fn new(of: RequestId, sequence: NonZeroU32, event: E) -> Self {
        Self {
            of,
            sequence,
            event,
        }
    }
    /// Event owner.
    pub const fn of(&self) -> RequestId {
        self.of
    }
    /// Deduplication/order sequence. Never zero: the first event is 1.
    pub const fn sequence(&self) -> NonZeroU32 {
        self.sequence
    }
    /// Borrow the family payload without cloning.
    pub const fn event(&self) -> &E {
        &self.event
    }
    /// Move the payload to its one callback invocation.
    pub fn into_event(self) -> E {
        self.event
    }
}
/// Generation-stamped native request header. Typed arguments stay with the
/// family in script; no JSON/JS value is required by this neutral envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestStamp {
    id: RequestId,
    parent: Option<RequestId>,
    local_parent: Option<RequestId>,
    execution: ExecutionId,
}
impl RequestStamp {
    /// Stamp one request. The execution's RunKey carries the current session.
    pub fn new(
        id: RequestId,
        parent: Option<RequestId>,
        local_parent: Option<RequestId>,
        execution: ExecutionId,
    ) -> Result<Self, ContractError> {
        if execution.run().session_key().is_none() {
            return Err(ContractError::UnboundRun);
        }
        if parent == Some(id) || local_parent == Some(id) {
            return Err(ContractError::CyclicLineage);
        }
        Ok(Self {
            id,
            parent,
            local_parent,
            execution,
        })
    }
    /// Request identity, using F0's isolate/host namespace.
    pub const fn id(self) -> RequestId {
        self.id
    }
    /// Nearest seat ancestor, if any.
    pub const fn parent(self) -> Option<RequestId> {
        self.parent
    }
    /// Local mirror parent, retained even after payload acknowledgement.
    pub const fn local_parent(self) -> Option<RequestId> {
        self.local_parent
    }
    /// Execution fence checked by the mutable dispatch owner.
    pub const fn execution(self) -> ExecutionId {
        self.execution
    }
    /// Current run/session composite stamp.
    pub const fn run(self) -> RunKey {
        self.execution.run()
    }
    /// Session epoch associated with this run stamp.
    pub fn session(self) -> SessionKey {
        self.run().session_key().expect("validated bound run")
    }
    /// Neutral event/submission scope.
    pub const fn scope(self) -> Scope {
        Scope::Execution(self.execution)
    }
}
/// How eligible request state behaves during Pause (§25 R5-8.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PausePolicy {
    /// Retain cursor, promise and active time.
    Freeze,
    /// Interrupt the active sub-operation while keeping its Session.
    CancelOperation,
}
/// Manual movement semantics, per family (§25 R5-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeoverPolicy {
    /// Complete walking work Done(false), separately revoking authority.
    InterruptWalk,
    /// Revoke Combat as UserInput.
    CancelCombat,
    /// Signal Gather without ending the Session.
    SignalGather,
    /// No manual-input takeover behavior.
    None,
}
/// Closed reconnect verbs (§25 R5-8.5), composable for Session sub-operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectPolicy {
    /// Level-triggered custody until sticky acknowledgement/terminal receipt.
    Carry,
    /// Continue at the saved cursor, never restart the request.
    Resume,
    /// Settle the sub-operation; its Session remains live.
    Interrupt,
    /// Discard a one-shot action, never replay it.
    Drop,
}
/// Boundary publication/settlement policy (§25 R5-7, §28.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryDelivery {
    /// Published with an existing live credit; local promise settles on receipt.
    RetainedTerminal,
    /// Non-kept reset settles locally, clears ledger/carry and resets sequence.
    LocalReset,
    /// Stop clears rows, outcomes, ledger and carry without JS settlement.
    SilentStop,
    /// Hold/pause/kept reconnect produce no new terminal.
    Hold,
}
/// Normative batch phases (§28.4). The seat model owns their transition rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStage {
    /// Free retained credits through the consumed-terminal watermark.
    Watermark,
    /// Cancel before Decide; controls convert existing credits.
    Controls,
    /// Retry carried starts in carry order, including credit-deferred starts.
    PendingStarts,
    /// Apply immutable captured authority after admission/control processing.
    Dispatch,
}
/// Frozen order, not an alternate batch executor.
pub const BATCH_ORDER: [BatchStage; 4] = [
    BatchStage::Watermark,
    BatchStage::Controls,
    BatchStage::PendingStarts,
    BatchStage::Dispatch,
];
/// Encoder-reserved release kinds. Unlike the model's compact sentinels, the
/// native surface names singleton releases explicitly (§28.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    /// Coalesces for the same armed Walk request id.
    AbortWalk(RequestId),
    /// One singleton beyond the Walk release slots.
    GatherStop,
    /// Another independent singleton beyond the Walk release slots.
    CombatStop,
}
/// Complete R5-7 boundary rows plus the distinct §28 held-tick queue event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    /// Ordinary machine Done, including a timeout Done(false).
    Done,
    /// Native failure, synchronous throw or ask-Promise not-impl.
    Failed,
    /// Awaited-hook throw is Failed, never an ancestor revocation.
    HookThrew,
    /// Hybrid parent revokes the named child subtree.
    ParentAborted,
    /// Capability group replacement revokes the old subtree.
    Superseded,
    /// Done(false) for the walking owner, with its separate authority bit.
    ManualWalk,
    /// UserInput for the Combat owner.
    ManualCombat,
    /// Gather receives a signal and continues.
    GatherSignal,
    /// Tear down without publishing terminals or settling JS waits.
    Stop,
    /// Non-kept reset locally settles Reset and clears ledger/carry/sequence.
    Reset,
    /// Kept reconnect retains request/prompt/control/page state.
    KeptReconnect,
    /// Pause freezes request and active-clock state.
    Pause,
    /// Guardian takes priority over every Session foreground.
    GuardianHold,
    /// A dropped held tick discards gameplay and releases, not requests.
    HeldTick,
}
impl Boundary {
    /// Whether the boundary publishes, locally settles, silently clears, or holds.
    pub const fn delivery(self) -> BoundaryDelivery {
        match self {
            Self::Done
            | Self::Failed
            | Self::HookThrew
            | Self::ParentAborted
            | Self::Superseded
            | Self::ManualWalk
            | Self::ManualCombat => BoundaryDelivery::RetainedTerminal,
            Self::Reset => BoundaryDelivery::LocalReset,
            Self::Stop => BoundaryDelivery::SilentStop,
            Self::GatherSignal
            | Self::KeptReconnect
            | Self::Pause
            | Self::GuardianHold
            | Self::HeldTick => BoundaryDelivery::Hold,
        }
    }
    /// Leaf-first descendant revocation precedes the owner terminal.
    /// Stop/Reset keep their own reason on every level, with no seat publication.
    pub const fn revokes_descendants(self) -> bool {
        matches!(
            self,
            Self::ParentAborted
                | Self::Superseded
                | Self::ManualWalk
                | Self::ManualCombat
                | Self::Stop
                | Self::Reset
        )
    }
    /// Guardian hold and kept reconnect preserve reserved releases. A held
    /// output tick and non-kept teardown instead discard the whole queue.
    pub const fn keeps_queued_releases(self) -> bool {
        !matches!(self, Self::Stop | Self::Reset | Self::HeldTick)
    }
}
/// One live status-page entry. A prompt is durable page state, not progress.
#[derive(Debug)]
pub struct LiveStatus<P, A> {
    stamp: RequestStamp,
    origin: ChildOrigin,
    phase: P,
    decisions_consumed: u32,
    prompt: Option<Prompt<A>>,
}
impl<P, A> LiveStatus<P, A> {
    /// Capture one live entry. Its next prompt must follow consumed decisions.
    pub fn new(
        stamp: RequestStamp,
        origin: ChildOrigin,
        phase: P,
        decisions_consumed: u32,
        prompt: Option<Prompt<A>>,
    ) -> Result<Self, ContractError> {
        if prompt.as_ref().is_some_and(|prompt| {
            decisions_consumed.checked_add(1) != Some(prompt.sequence().get())
        }) {
            return Err(ContractError::DecisionOrder);
        }
        Ok(Self {
            stamp,
            origin,
            phase,
            decisions_consumed,
            prompt,
        })
    }
    /// Identity and parent links.
    pub const fn stamp(&self) -> RequestStamp {
        self.stamp
    }
    /// Started versus adopted child-slot semantics.
    pub const fn origin(&self) -> ChildOrigin {
        self.origin
    }
    /// Current family phase, retained in the keyframe without a JS value.
    pub const fn phase(&self) -> &P {
        &self.phase
    }
    /// Sticky acknowledgement of consumed decisions.
    pub const fn decisions_consumed(&self) -> u32 {
        self.decisions_consumed
    }
    /// Retained current prompt.
    pub const fn prompt(&self) -> Option<&Prompt<A>> {
        self.prompt.as_ref()
    }
}
/// Borrowed level-triggered page. No world clone or allocation is needed.
#[derive(Debug)]
pub struct StatusPage<'a, P, A, T, E> {
    live: &'a [LiveStatus<P, A>],
    results: &'a [ResultRecord<T, E>],
}
impl<'a, P, A, T, E> StatusPage<'a, P, A, T, E> {
    /// Validate the bounded credit accounting and ascending terminal order.
    pub fn new(
        live: &'a [LiveStatus<P, A>],
        results: &'a [ResultRecord<T, E>],
    ) -> Result<Self, ContractError> {
        if live.len() > MAX_LIVE || live.len().saturating_add(results.len()) > MAX_RESULTS {
            return Err(ContractError::ResultCredits);
        }
        if results
            .windows(2)
            .any(|pair| pair[0].sequence() >= pair[1].sequence())
        {
            return Err(ContractError::TerminalOrder);
        }
        Ok(Self { live, results })
    }
    /// Every admitted live entry, including outstanding prompts.
    pub const fn live(&self) -> &'a [LiveStatus<P, A>] {
        self.live
    }
    /// Every unconsumed result, in terminal sequence order.
    pub const fn results(&self) -> &'a [ResultRecord<T, E>] {
        self.results
    }
}

/// Failures of constructing frozen values, not seat admission outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ContractError {
    /// More ancestors than the bounded captured lease supports.
    #[error("lineage depth exceeded")]
    LineageDepth,
    /// Duplicate/self lineage cannot represent a forest.
    #[error("cyclic lineage")]
    CyclicLineage,
    /// Captured Session must be the owner or one of its seat ancestors.
    #[error("session outside captured lineage")]
    SessionOutsideLineage,
    /// A request must name a real slot/session, not the legacy placeholder.
    #[error("unbound run")]
    UnboundRun,
    /// No reuse after sequence exhaustion.
    #[error("script sequence exhausted")]
    SequenceExhausted,
    /// A status page violates the live plus retained credit bound.
    #[error("result credit bound exceeded")]
    ResultCredits,
    /// Terminals must appear in strictly increasing sequence order.
    #[error("terminal sequence order")]
    TerminalOrder,
    /// A current prompt must be exactly one past decisions_consumed.
    #[error("decision sequence order")]
    DecisionOrder,
}
