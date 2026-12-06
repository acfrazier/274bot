//! The clue machine's per-step and per-attempt state records: the acquire
//! chain, the bank approach, the strip and restore attempts, and the gate-toll
//! shop trip.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Acquire {
    /// The first missing tool when this stop was entered; a later missing tool
    /// rebases the state.
    pub(super) tool: Tool,
    /// Which giver of that tool's chain this token works. Past the chain end it
    /// stays on the last giver.
    pub(super) stop: usize,
    /// This stop's chat has been posted open; a later closed post advances the
    /// chain.
    pub(super) open: bool,
}

/// The ground row a Collecting call dispatched a Take for: the posted id that
/// tells the row apart, and the name its `took '…' from the casket` line
/// reports.
pub(super) struct Take {
    pub(super) id: i32,
    pub(super) name: String,
}

/// One Entrana bank approach: a walk, the last approach stand, and at most one
/// in-flight booth open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct BankApproach {
    /// The approach starts once.
    pub(super) started: bool,
    /// The last approach stand sent; an unchanged destination waits.
    pub(super) approach_dest: Option<Tile>,
    /// The booth open stays latched through unchanged closed-bank evidence.
    /// After success and an observed close, restore may start another claim cycle.
    pub(super) open_issued: bool,
    /// The interface was observed open on this bank cycle: a strip closes it
    /// after deposits, and a restore Wear can close it on the same interaction.
    pub(super) opened: bool,
}

/// The strip's live state on one step; the listed names it writes outlive it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Strip {
    pub(super) bank: BankApproach,
    /// The unequip and deposit passes are done for this step: the row's own
    /// arms run and this arm never re-enters for it.
    pub(super) settled: bool,
}

/// The restore's live state on the collect's exit; the list is the latch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Restore {
    pub(super) bank: BankApproach,
    /// The claim in flight: one at a time.
    pub(super) sent: Option<String>,
    /// Names already claimed on this attempt; a failed claim is not repeated
    /// within it.
    pub(super) tried: Vec<String>,
    /// The make-room deposit in flight.
    pub(super) room_sent: Option<String>,
    /// Rows already tried for make-room; a refused bank ends the attempt.
    pub(super) room_tried: Vec<String>,
}

/// The live gate-toll shop trip: the short, the intercepted walk's dest, and
/// how far the trip got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shop {
    /// The selected short's own item id, joined from the alias.
    pub(super) id: i32,
    /// The intercepted walk's dest, walked back on exit so the row's own arm
    /// resumes.
    pub(super) dest: Tile,
    pub(super) step: ShopStep,
    /// The short did not land: the trip's exit owes the named `no-shop`. Set
    /// when a step's window ends without its own observation, and cleared once
    /// that kind has gone out.
    pub(super) failed: bool,
    /// The one interface close went out. The close is dispatched once per trip
    /// and never again, however long the posted interface takes to go.
    pub(super) closed: bool,
}

/// The frozen `ensureGateItems` order; each step is observed before the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShopStep {
    /// Walking to the selected Shantay spawn.
    Stand,
    /// At the spawn: picked the keeper and sent the `Trade`.
    Trade,
    /// The posted interface is up: sent the buy click for one chunk of the
    /// short's own posted stock row.
    Buy,
    /// The trip is over: close, then `no-shop` if the short did not land, then
    /// walk back to the intercepted dest, one per call.
    Exit,
}
