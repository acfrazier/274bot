//! Split from the monolithic router; see [`super`] for the module docs.
use super::*;

/// Native bank-search cap: 500,000 non-goal expansions precede an accepted
/// goal, which has 1-based settle ordinal 500,001.
pub const BANK_TARGET_BUDGET: usize = 500_001;
/// Initial first-goal settle cap while the backward proof is open.
/// A reachable goal or an abandoned proof lifts this to the caller's full
/// budget (normally [`NODE_BUDGET`]). Only a completed proof of
/// unreachability stops the search early. The reverse proof has its own
/// bounded scratch and cannot rule out a route merely by reaching its cap.
pub const FIRST_TARGET_BUDGET: usize = 1 << 19;
/// Tiles the backward proof may admit before it leaves the answer to the
/// forward search alone. It takes one step per settled node, so this only
/// caps its own set (a 12-byte tile each, plus hash-table overhead) when
/// the forward budget is larger.
pub(crate) const REVERSE_PROOF_BUDGET: usize = 1 << 18;
/// Settles a blocker flood leaves unspent below its request's cap. The kernel
/// counts the settle that trips its own cap, and the host ends a diagnosis
/// when the shared counter reaches the allowance. Staying below both lets a
/// flood that runs out of allowance still return its fallback witness.
pub(crate) const FRONTIER_CAP_RESERVE: usize = 2;

/// A target's exact shortest-path cost and 1-based shared settle ordinal.
/// An origin shortcut has ordinal zero.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetCost {
    pub ticks: f64,
    pub settled_at: usize,
}

/// Allocated entry capacities for this request's search scratch at stop.
/// HashMap/heap capacities never shrink during the flood; these are their
/// peak allocated entry capacities, not retained per worker or pack bytes.
/// `reverse` and `reverse_queue` are the larger of the goal sets' backward
/// proof sets and queues (zero when no proof ran); each proof's scratch is
/// dropped as soon as it decides or its set stops.
#[derive(Debug, Clone, Copy, Default)]
pub struct SearchCapacities {
    pub distances: usize,
    pub predecessors: usize,
    pub settled: usize,
    pub heap: usize,
    pub reverse: usize,
    pub reverse_queue: usize,
    /// Allocated u64 mask words (zero for all-exempt and legacy worlds).
    pub zone_mask_words: usize,
}

impl SearchCapacities {
    pub(crate) fn include(&mut self, other: Self) {
        self.distances = self.distances.max(other.distances);
        self.predecessors = self.predecessors.max(other.predecessors);
        self.settled = self.settled.max(other.settled);
        self.heap = self.heap.max(other.heap);
        self.reverse = self.reverse.max(other.reverse);
        self.reverse_queue = self.reverse_queue.max(other.reverse_queue);
        self.zone_mask_words = self.zone_mask_words.max(other.zone_mask_words);
    }
}

/// How the backward proof beside a goal search ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReverseProof {
    /// No proof ran: an empty goal set, an origin shortcut, or a search
    /// kind that does not carry one.
    #[default]
    NotRun,
    /// Undecided when the forward search settled a goal or hit its budget.
    Open,
    /// The backward region met the origin, or the landing of a teleport the
    /// origin can take: a goal is reachable, and the forward search keeps
    /// its full budget to find the cheapest.
    Reachable,
    /// A teleport usable elsewhere lands in the backward region (every tile
    /// may then precede it), or the region outgrew the proof's cap; the
    /// forward search decides within its budget.
    Abandoned,
    /// The backward region closed without the origin: no goal is reachable.
    Unreachable,
}

/// What a first-goal search established about its fallback goal set.
#[derive(Debug, Clone, PartialEq)]
pub enum FallbackRoute {
    /// The cheapest fallback goal, settled on the way.
    Routed(Route),
    /// No fallback goal can settle: the set's own proof shows it
    /// unreachable, or everything reachable settled
    /// ([`RouteError::NoPath`]); or a settle past its own budget exists
    /// ([`RouteError::BudgetExhausted`]).
    Failed(RouteError),
    /// Only more settles could decide it: its proof permits the full budget,
    /// or the preferred proof stopped the search within the fallback's
    /// budget. A search over the fallback set alone decides it.
    Undecided,
}
