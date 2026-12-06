//! The typed reasons a route leg could not be worked, plus the refusal
//! evidence a hop keeps for its terminal outcome.

use super::*;
use nav_planner::transport::{StateVarId, UnknownWhy};
use thiserror::Error;

/// The latest agility-crossing or swung-leaf refusal before a hop ended,
/// kept in the terminal outcome so callers without an event subscriber see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TransportRefusal {
    /// Another player held the obstacle; the content refused with this line.
    #[error("the crossing was refused: \"{0}\"")]
    Busy(&'static str),
    /// The player never left the send tile within the crossing time and
    /// the content said nothing.
    #[error("the crossing never began within its baked time")]
    NotStarted,
    /// Closing a live swing leaf did not make the departure step walkable.
    #[error("closing door leaf {loc_id} at {tile:?} did not clear the departure step")]
    DoorLeafCloseDidNotClear { loc_id: i32, tile: WorldTile },
}

/// Fresh refusal page evidence correlated with one transport send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefusalMatch {
    /// Zero-based ordinal among this crossing's entries in
    /// [`TravelOptions::refusal_texts`].
    pub text: u8,
    /// Snapshot tick when the matching page's Continue was sent.
    pub tick: u64,
    /// Fresh chat-line sequence associated with the matched page.
    pub sequence: u64,
}

/// A transport-specific failure that prevents a web cut from being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum WebCutFailure {
    /// The packed candidate edges needed to select a current cutting action
    /// were not supplied.
    #[error("the packed transport edge list is unavailable")]
    PackedTransportEdgesUnavailable,
    /// No worn blade or carried knife qualifies against the live snapshot.
    #[error("neither a worn slash blade nor a carried knife qualifies")]
    NoQualifyingSlashTool,
}

/// A reason an NPC transport hop could not recover before its budget ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NpcHopBlockReason {
    /// The tracked NPC no longer exists in the loaded scene.
    #[error("tracked target missing")]
    TrackedTargetMissing,
    /// No operable stand remained for the target.
    #[error("no reachable operable stand")]
    NoReachableOperableStand,
    /// The driver refused the walk to the NPC's selected stand.
    #[error("approach route refused")]
    ApproachRouteRefused,
    /// The NPC interaction failed its reach check.
    #[error("reach failure")]
    ReachFailure,
    /// The active dialogue page had no recognized affirmative choice.
    #[error("unrecognized journey dialogue")]
    UnrecognizedJourneyDialogue,
}

/// The last blocker observed while an operate leg waited within its hop budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum OperateNotAllowedReason {
    #[error("state observation is unknown: {0:?}")]
    StateUnknown(UnknownWhy),
    #[error("lever observation is unknown: {0:?}")]
    LeverUnknown(UnknownWhy),
    #[error("the expected lever is absent at its tile")]
    LeverAbsent,
    #[error("operate requires stand {expected:?}, observed {observed:?}")]
    WrongStand {
        expected: WorldTile,
        observed: WorldTile,
    },
    #[error("the operation was refused: {0:?}")]
    SendRefused(SendReason),
}

/// The typed reason a route leg could not be worked.
///
/// Each variant preserves the human-readable detail emitted by the previous
/// string-based blocked outcome.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BlockedWhy {
    /// A carried teleport item never acquired a usable inventory control.
    #[error("charged teleport item {item_id} never acquired a usable inventory control")]
    TeleportInventoryControlUnavailable { item_id: i32 },
    /// A spellbook teleport button was not accepted by the driver.
    #[error("teleport spell button {button_id} was not accepted by the driver")]
    TeleportSpellButtonRejected { button_id: i32 },
    /// The live effective level did not meet the packed skill prerequisite.
    #[error("teleport needs skill {skill} level {level}; observed {observed:?}")]
    TeleportSkillRequirementUnmet {
        skill: i32,
        level: i32,
        observed: Option<i32>,
    },
    /// The live inventory did not meet the packed item prerequisite.
    #[error(
        "teleport needs {count} of item {item_id} (runes or a charged item); carrying {carried}"
    )]
    TeleportItemRequirementUnmet {
        count: i32,
        item_id: i32,
        carried: i32,
    },
    /// A packed spell landing is not one of the standard spellbook teleports.
    #[error(
        "packed spell teleport to ({}, {}, {}) is not one of the seven standard spellbook teleports",
        .to.x,
        .to.z,
        .to.level
    )]
    UnsupportedSpellTeleport { to: WorldTile },
    /// No reachable operable NPC target appeared within the search radius.
    #[error(
        "transport npc {loc_id} has no reachable operable target within {radius} tiles of ({}, {}, {}) in the loaded scene",
        .at.x,
        .at.z,
        .at.level
    )]
    NpcTargetUnavailable {
        loc_id: i32,
        radius: i32,
        at: WorldTile,
    },
    /// No flood-reachable stand was found for the transport target.
    #[error(
        "no flood-reachable operable stand for transport {} {} at ({}, {}, {}) in the loaded scene",
        blocked_target_word(.kind),
        .loc_id,
        .at.x,
        .at.z,
        .at.level
    )]
    TransportApproachUnavailable {
        kind: TransportKind,
        loc_id: i32,
        at: WorldTile,
    },
    /// The transport target did not appear within its three-tile search area.
    #[error(
        "transport {} {} is not within 3 tiles of ({}, {}, {}) in the loaded scene",
        blocked_target_word(.kind),
        .loc_id,
        .at.x,
        .at.z,
        .at.level
    )]
    TransportTargetOutOfRange {
        kind: TransportKind,
        loc_id: i32,
        at: WorldTile,
    },
    /// A conjunctive worn-item prerequisite was not equipped.
    #[error(
        "transport {} {} requires worn_all_req item {item_id}",
        blocked_target_word(.kind),
        .loc_id
    )]
    WornAllRequirementUnmet {
        kind: TransportKind,
        loc_id: i32,
        item_id: i32,
    },
    /// A slashable web could not be cut for the typed reason.
    #[error("slashable web loc {loc_id} cannot be cut: {reason}")]
    SlashableWebCannotBeCut { loc_id: i32, reason: WebCutFailure },
    /// A web disappeared after its observed cut failure and before retry.
    #[error("slashable web loc {loc_id} disappeared before retrying its observed cut failure")]
    SlashableWebMissingOnRetry { loc_id: i32 },
    /// The live fare inventory did not meet the transport's consumption rule.
    #[error(
        "transport {loc_id} needs {count} of item {item_id} to pay the fare; carrying {carried}"
    )]
    FareUnavailable {
        loc_id: i32,
        count: i32,
        item_id: i32,
        carried: i32,
    },
    /// The active journey dialogue page had no recognized choice.
    #[error("unrecognized journey dialogue")]
    UnrecognizedJourneyDialogue,
    /// A crossing dialogue has several answers that permit the crossing and the caller did not choose one.
    #[error(transparent)]
    AmbiguousCrossingDialogue(api::crossing_dialogue::AmbiguousAnswers),
    /// No standable tile was found adjacent to the expected troll door.
    #[error(
        "troll door loc {loc_id} has no standable tile within 1 of {tile:?} in the loaded scene"
    )]
    TrollDoorApproachUnavailable { loc_id: i32, tile: WorldTile },
    /// The expected troll-door loc was absent at its packed tile.
    #[error("troll door loc {loc_id} is not at {tile:?} in the loaded scene")]
    TrollDoorMissing { loc_id: i32, tile: WorldTile },
    /// An NPC hop's typed recovery failure outlasted the leg budget.
    #[error(
        "npc hop {loc_id}: {reason}; {attempts} attempts, leg budget {budget} ticks exhausted"
    )]
    NpcHopExpired {
        loc_id: i32,
        reason: NpcHopBlockReason,
        attempts: u32,
        budget: u32,
    },
    /// The NPC hop exhausted its bounded reach retries.
    #[error("npc hop {loc_id} gave up after {attempts} attempts: reach failure")]
    NpcReachRetriesExhausted { loc_id: i32, attempts: u32 },
    /// A state-dependent crossing was not proved at the hop budget.
    #[error("state condition {var:?} was not met: {observed:?}")]
    StateConditionUnmet { var: StateVarId, observed: Observed },
    /// The operation's state variable holds a value other than its source or destination.
    #[error("operate loc {loc_id} at {at:?} observed unexpected state value {value}")]
    OperateStateUnexpected {
        loc_id: i32,
        at: WorldTile,
        value: u8,
    },
    /// The operation remained unknown or otherwise unavailable through its hop budget.
    #[error("operate loc {loc_id} at {at:?} was not allowed: {why}")]
    OperateNotAllowed {
        loc_id: i32,
        at: WorldTile,
        why: OperateNotAllowedReason,
    },
    /// One or more operations were sent, but none produced the requested state.
    #[error("operate loc {loc_id} at {at:?} had no effect after {sends} sends")]
    OperateNoEffect {
        loc_id: i32,
        at: WorldTile,
        sends: u32,
    },
}

pub(super) fn blocked_target_word(kind: &TransportKind) -> &'static str {
    if is_npc_backed_kind(*kind) {
        "npc"
    } else {
        "loc"
    }
}
