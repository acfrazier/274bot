//! Interaction receipts, approach records and dispatch outcomes.

use super::*;

/// Result of the host's dispatch attempt, not proof of a server-side change; machines must still
/// observe the corresponding transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub accepted: bool,
    /// Newest chat sequence in the host's pre-send snapshot, not the later one that consumes it.
    pub chat_since: i32,
}

/// How an interaction's approach ended without the engine operating its target; typed so an owner
/// can re-route or fail instead of waiting on a deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApproachEnd {
    /// The host refused to send: no route and no approach script reaches the target
    /// (`SendReason::Unreachable`); sending alone would stall silently.
    Unreachable,
    /// The host sent, the target was out of reach, and the player did not move for `ticks` observed
    /// ticks (`api::interact::APPROACH_STALL_TICKS`).
    Stalled { ticks: u32 },
}

/// The typed end of one interaction request's approach (`ActionContext::approach_end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApproachReceipt {
    pub request_id: u64,
    pub evidence: EvidenceStamp,
    pub end: ApproachEnd,
}

/// Where one interaction request is in the host's dispatch lifecycle. Only a dispatching
/// observation pass takes and receipts queued work (`script_observe.rs:1344-1363`,
/// `1649-1664`); a held pass drops queued gameplay instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionDispatch<'a> {
    /// The host still holds the request: no pass that may dispatch has run
    /// since it was queued. The wait belongs to the host's lifecycle.
    Queued,
    /// The host dropped the request unsent (held tick, guardian hold, seat refusal, session
    /// reset), or this action no longer owns it; no receipt will come.
    Unsent,
    /// The host took the request in a pass that could dispatch it and
    /// settled it: `accepted` is the dispatch result.
    Settled(&'a InteractionReceipt),
}

