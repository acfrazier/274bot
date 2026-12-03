//! Traveller follows a planner route through the client's `Driver`.
//! Each call to [`Traveller::follow`] polls one step through
//! `api::interact::Interactions` and `api::settle::Settle`.
//! The host calls it once per game tick. It returns `None` while the run is
//! active and `Some(outcome)` when the run ends.

use std::collections::VecDeque;

use std::sync::Arc;

use api::hostlog::{Category, Level};
use api::interact::{press, ActionSpec, Driver, Interactions, OpTarget, SendReason, SendResult};
use api::query::{ChatQueryExt, Query, SceneQuery};
use api::settle::{arrived, Evidence, Outcome, Settle, SettleOptions};
use api::snapshot::{GameSnapshot, LocView, NpcView, ReadContext, WidgetView, WorldTile};
use client::dash3d::CollisionFlag;

use nav_planner::contract::RoutePlanLease;
use nav_planner::essence::{
    essence_session_for_wizard, in_essence_mine, is_essence_entry_edge, EssenceSession,
    ESSENCE_MINE_EXIT_ARRIVE_RADIUS,
};
use nav_planner::executor_adapter::{
    is_dialogue_door_loc, is_slashable_web, plan_leg_count, plan_owned_leg, plan_retained_leg,
    AL_KHARID_TOLL_LEFT_LOC_ID, AL_KHARID_TOLL_RIGHT_LOC_ID, ARDOUGNE_WILDERNESS_LEVER_LOC_ID,
    CELLAR_SHIFT, SHANTAY_HENGE_LOC_ID,
};
use nav_planner::router::{Leg, Route};
use nav_planner::transport::{
    Condition, DoorDir, EdgeFacts, GraphView, Observed, OperateAction, Probe, ProbeSeen,
    SlotContent, StateVarId, TransportEdge, TransportKind, UnknownWhy,
};
use thiserror::Error;

mod dialog;
mod npc_hop;
mod progress;
mod snapshot;
mod transport_hop;
mod walk;

use dialog::*;
use npc_hop::*;
use progress::*;
use snapshot::*;
pub use transport_hop::TickCount;
use transport_hop::*;
use walk::*;

/// Teleport landing scatter: `player_teleport_normal` lands at
/// `map_findsquare(to, 0, 2, lineofwalk)` — a random standable tile
/// within chebyshev 2 of the packed landing, never the tile exactly. A
/// teleport hop's arrive arm (and a scenario's dest proof) must accept
/// this radius, independent of the runner's exact `close_enough`.
const TELEPORT_ARRIVE_RADIUS: i32 = 2;
/// `movecoord(coord(), 0, 0, ±6400)` cellar hops land on the player's
/// tile. Taken from an adjacent stand that is Chebyshev 1 off the loc,
/// so the baked dest (loc ± 6400) is one tile beside the live landing.
/// Independent of host WalkNear `close_enough` 0 — not a global radius.
const CELLAR_ARRIVE_RADIUS: i32 = 1;
/// Pure vertical ladder/stair scripts change the player's level, retaining
/// the adjacent stand rather than teleporting onto the loc-baked tile.
const VERTICAL_ARRIVE_RADIUS: i32 = 1;
/// Gnome glider landing scatter: `p_teleport(map_findsquare($dest, 0, 1,
/// lineofwalk))` in `gnome_glider.rs2` — chebyshev 1, never the pad
/// exactly when a loc/NPC occupies it.
const GLIDER_ARRIVE_RADIUS: i32 = 1;
/// Sailors, customs, glider pilots wander. Content uses an 8-tile inzone
/// around the packed pad (`gnome_glider.rs2`); looking up only cheb 3 of
/// packed `at` misses them and Talk-to from the spawn is Unreachable.
const NPC_SEARCH_RADIUS: i32 = 8;
/// Frozen `CANDIDATE_SETTLE_TRIES` (`WalkExecutor.ts:100-101`).
const SCENE_SETTLE_TRIES: u32 = 3;
/// Frozen `delayTicks(2)` per settle (`WalkExecutor.ts:1182`).
const SCENE_SETTLE_TICKS: u32 = 2;

/// Why a [`Traveller::follow`] hop failed: the per-hop tick budget lapsed
/// while the player was making progress (`Expired`), the player never
/// left the tile the hop was sent from (`Dropped` — the walk or transport
/// interaction was dropped by the game; an agility crossing the server
/// kept refusing as in use ends here once its retries are spent), or the
/// route's end is blocked live next to the player (`EndBlocked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HopFailure {
    Expired,
    Dropped,
    /// Frozen `WalkExecutor` `'blocked'` (`WalkExecutor.ts:990–991,
    /// 1039–1040, 1092–1094`): no walk of this follow was accepted, the
    /// player stands within one tile of the route's last tile on its level,
    /// and the client refused the click onto it for the frozen stall
    /// window (`DEFAULT_PATH_STALL_TICKS`, `pathFollowPolicy.ts:6`) of
    /// distinct ticks. The player is as close as the live scene allows.
    EndBlocked,
}

/// The packed loc identity of a pending transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocId(i32);

impl LocId {
    pub const fn new(id: i32) -> Self {
        Self(id)
    }

    pub const fn get(self) -> i32 {
        self.0
    }
}

/// The condition the active follow is waiting for, without selecting actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TravelWaitReason {
    StunRecovery,
    LocalWalkRoute,
    Scene,
    WalkSendRefused,
    WalkNotSent,
    StallRecovery,
    Walk,
    Transport(TransportKind),
    Operate,
    SceneSettle,
}

impl TravelWaitReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StunRecovery => "stun recovery",
            Self::LocalWalkRoute => "local walk route",
            Self::Scene => "scene",
            Self::WalkSendRefused => "walk send refused",
            Self::WalkNotSent => "walk not sent",
            Self::StallRecovery => "stall recovery",
            Self::Walk => "walk",
            Self::Transport(kind) => match kind {
                TransportKind::Door => "door",
                TransportKind::Ladder => "ladder",
                TransportKind::Stairs => "stairs",
                TransportKind::Boat => "boat",
                TransportKind::Teleport => "teleport",
                TransportKind::AgilityShortcut => "agility shortcut",
                TransportKind::Glider => "glider",
                TransportKind::SpiritTree => "spirit tree",
                TransportKind::Npc => "npc",
                TransportKind::EssenceExit => "essence exit",
            },
            Self::Operate => "operate",
            Self::SceneSettle => "scene settle",
        }
    }
}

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

fn blocked_target_word(kind: &TransportKind) -> &'static str {
    if is_npc_backed_kind(*kind) {
        "npc"
    } else {
        "loc"
    }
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

#[derive(Clone, Copy)]
enum ConditionState {
    Ready,
    Waiting { var: StateVarId, observed: Observed },
    Unmet { var: StateVarId, observed: Observed },
}

fn observe_state_condition(edge: &TransportEdge, snapshot: &GameSnapshot) -> ConditionState {
    let Some(extra) = edge.extra.as_deref() else {
        return ConditionState::Ready;
    };
    let mut unknown = None;
    for condition in &extra.conditions {
        let Condition::State(term) = condition;
        match term.spec.observe(snapshot) {
            Observed::Value(value) if value == term.want => {}
            observed @ Observed::Value(_) => {
                return ConditionState::Unmet {
                    var: term.var,
                    observed,
                };
            }
            observed @ Observed::Unknown(_) => {
                unknown = Some((term.var, observed));
            }
        }
    }
    unknown.map_or(ConditionState::Ready, |(var, observed)| {
        ConditionState::Waiting { var, observed }
    })
}

/// The terminal outcome of a [`Traveller::follow`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TravelOutcome {
    /// Every leg completed; the player is at `at`.
    Arrived { at: WorldTile },
    /// A hop exhausted its budget without arriving: `Expired` while creeping,
    /// `Dropped` while stuck on the send tile. `tries` is the number of
    /// interactions sent. `last_refusal` is the latest agility-crossing
    /// refusal, or a swung leaf that stayed blocking after its Close.
    /// Otherwise it is `None`.
    Stalled {
        at: WorldTile,
        aiming: WorldTile,
        why: HopFailure,
        tries: u32,
        last_refusal: Option<TransportRefusal>,
    },
    /// An `Interactions` send was refused (precondition, off-scene, or
    /// the driver rejected it).
    Refused { at: WorldTile, reason: SendReason },
    /// The leg could not be worked (e.g. a transport loc missing from the
    /// loaded scene).
    Blocked {
        at: WorldTile,
        leg: usize,
        why: BlockedWhy,
    },
    /// A gated transport leg whose quest evidence did not prove its gates
    /// before the transport interaction was sent: nothing was sent for it.
    /// `verdict` is the gates' combined truth (`False` or `Unknown`);
    /// `unresolved` names the gates the evidence leaves `Unknown` (every gate
    /// without evidence, none for evidence from another quest family).
    EvidenceUnproven {
        at: WorldTile,
        leg: usize,
        verdict: api::selected::Truth,
        unresolved: std::sync::Arc<[api::selected::QuestGate]>,
    },
    /// A live content exclusion failed before the transport send.
    EntranceRefused {
        at: WorldTile,
        leg: usize,
        requirement: nav_planner::world_state::EntranceRequirement,
    },
    /// A gated crossing was refused by fresh content text after its send.
    /// The page was acknowledged and the chat modal observed closed before
    /// this terminal was returned.
    GateRefused {
        at: WorldTile,
        leg: usize,
        crossing: api::prereq_steps::CrossingId,
        gates: Arc<[api::selected::QuestGate]>,
        matched: RefusalMatch,
    },
    /// The hop budget (`max_hops`) was exhausted before arrival.
    GaveUp { at: WorldTile, hops: u32 },
    /// The server moved the player while the follow was walking, with no
    /// hop of this follow in flight: the player stood at `from` on the
    /// previous observed tick and stands at `at` now, farther than walking
    /// covers ([`api::query::is_teleport`]). Content does this with a
    /// `p_teleport` of its own, for example the Monkey Madness knock-outs
    /// that wake a human in the jail (`mm_archer.rs2:66-91`,
    /// `aa_monkey_guard.rs2:58-76`). The route belongs to the old position,
    /// so the follow ends and its owner decides what the new position means.
    /// A transport hop of this follow never ends this way: its landing is
    /// the hop's own arrival.
    Relocated { from: WorldTile, at: WorldTile },
}

/// One measured state-aware door crossing. A record is available only when
/// this traveller sent the Open and step, observed the door open, and then
/// observed the directional crossing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorCrossing {
    /// World tile of the door loc.
    pub tile: WorldTile,
    /// Live loc name, or empty when the scene has no name for it.
    pub name: String,
    /// Snapshot tick when the Open interaction was sent.
    pub open_sent: u64,
    /// First snapshot tick on which the door was observed open.
    pub opened: u64,
    /// Snapshot tick when the walk through the door was sent.
    pub stepped: u64,
    /// First snapshot tick on which the directional crossing was observed.
    pub crossed: u64,
}

/// The phase of a leg reported to the `on_leg` callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegPhase {
    /// The leg is being worked.
    Start,
    /// The leg completed.
    Done,
    /// The leg failed (the run terminated on it).
    Failed,
}

/// Navigation observations for optional diagnostics. The receiver controls retention.
#[derive(Debug)]
pub enum TravelEvent {
    TransportState {
        tick: u32,
        at: WorldTile,
        kind: TransportKind,
        loc_id: i32,
        from: WorldTile,
        to: WorldTile,
        open: bool,
        approach: bool,
        troll: bool,
        waited: u32,
        loc_wait: u32,
        budget: u32,
        live_loc: Option<(i32, WorldTile)>,
    },
    TransportAttempt {
        tick: u32,
        kind: TransportKind,
        expected_id: i32,
        actual_id: i32,
        target: WorldTile,
        option: i32,
        refusal: Option<SendReason>,
    },
    /// An operate action was sent (or refused) from its proven stand. This is
    /// the operate-leg counterpart of `TransportAttempt`; a pull counted here
    /// happened on the wire, not only in the route plan.
    OperateAttempt {
        tick: u32,
        loc_id: i32,
        actual_id: i32,
        target: WorldTile,
        option: i32,
        refusal: Option<SendReason>,
    },
    /// An agility crossing was refused because another player holds the
    /// obstacle, or never began. `message` is the content's refusal line
    /// (`None`: the player never left its send tile within the crossing time).
    /// `resume_tick` is the observed tick of the next interaction, or `None`
    /// when the retry budget is spent and the hop ends. `tries` counts the
    /// sends so far.
    TransportBusy {
        tick: u32,
        kind: TransportKind,
        loc_id: i32,
        at: WorldTile,
        message: Option<&'static str>,
        resume_tick: Option<u32>,
        tries: u32,
    },
    StunDeferred {
        observed_tick: u32,
        resume_tick: u32,
    },
    StunResumed {
        tick: u32,
    },
    WalkAttempt {
        tick: u32,
        at: WorldTile,
        aim: WorldTile,
        refusal: Option<SendReason>,
    },
}

/// Direction-specific pass evidence for an authored prerequisite crossing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossingPass {
    /// The exact directed crossing this message proves.
    pub crossing: api::prereq_steps::CrossingId,
    /// Fresh content message required to promote the crossing.
    pub message: Arc<str>,
    /// Exact world tile required with the fresh message.
    pub landing: WorldTile,
    /// Content delay on the path from the interaction to the pass message.
    pub delay_ticks: u16,
}

/// A callback that observes each active route leg's phase transitions.
pub type TravelLegCallback<'a> = Box<dyn FnMut(&Leg, LegPhase) + 'a>;

/// How a [`Traveller::follow`] run is parameterized. `on_leg` fires once
/// per phase transition; the same options are passed on every poll.
pub struct TravelOptions<'a> {
    /// Chebyshev radius treated as "arrived" for a hop target (default 2).
    pub close_enough: i32,
    /// Optional observations; does not select actions or retry policy.
    pub on_event: Option<Box<dyn FnMut(TravelEvent) + 'a>>,
    /// Optional request-owned ledger. The caller drains it after each follow poll.
    pub door_crossings: Option<&'a mut DoorCrossings>,
    /// Minimum tick budget for one hop (default 60). A walk also allows
    /// one tick per planned route step to its aim, not straight-line distance.
    /// Walk speed: `engine/src/engine/entity/PathingEntity.ts:144-149`.
    pub budget_ticks_per_hop: u32,
    /// Walk hops before `GaveUp` (default 60).
    pub max_hops: u32,
    /// The packed any-tile teleport list (`TransportGraph::teleports`):
    /// a jewellery rub's destination dialog maps the answered option
    /// through the script's `switch_int($choice)`, and the choice of the
    /// edge being followed is the 1-based index of its `to` among the
    /// same-`loc_id` rub edges. `None` (the default) falls back to the
    /// modal's first choice — the dueling ring's single arena, and every
    /// Npc ride dialog.
    pub teleports: Option<GraphView<'a>>,
    /// Packed loc/npc edges (`TransportGraph::edges`): spirit-tree and
    /// glider destination dialogs index `to` among same-`loc_id` siblings.
    pub edges: Option<GraphView<'a>>,
    /// Pinned evidence used by route selection, rechecked before gated
    /// transport sends. Missing or undecided evidence fails closed.
    pub quest_evidence: Option<&'a nav_planner::quest_gates::QuestEvidence>,
    /// Ordered content refusal literals keyed by exact directed crossing.
    /// `RefusalMatch::text` is the zero-based ordinal within the entries for
    /// its crossing.
    pub refusal_texts: Arc<[(api::prereq_steps::CrossingId, Arc<str>)]>,
    /// Authored direction-specific pass messages and exact landing tiles.
    /// When present for a gated edge, both the fresh message and exact
    /// landing are required to settle the hop.
    pub crossing_passes: Arc<[CrossingPass]>,
    /// Content-derived loc-op dialogues which run instead of crossing.
    /// A matching loc and op row is answered; its `then` controls whether
    /// the loc is clicked once more after the dialogue closes.
    pub crossing_dialogues: Option<Arc<[api::crossing_dialogue::CrossingDialogue]>>,
    /// Ordered option-text fragments selecting one answer when a row has
    /// multiple crossing answers. Ambiguous rows fail closed without a match.
    pub crossing_dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
    /// Last route-path index the follow may enter. `None` preserves the
    /// ordinary full-route behavior.
    pub route_index_limit: Option<u16>,
    /// Per-leg phase callback; fired during the poll that crosses the
    /// transition. May borrow the caller (like `Evidence<'a>` in settle).
    pub on_leg: Option<TravelLegCallback<'a>>,
    /// The selected revision's staff table, for a spell teleport's rune check
    /// (a wielded staff stands in for its rune,
    /// [`api::spell_requirements`]). `None` counts no staff.
    pub staves: Option<&'a dyn api::spell_requirements::StaffSupply>,
}

// Preserve dev's fixed default walk bound when a custom short hop scales
// below it; the moving cap must not end such a walk sooner.
const DEFAULT_HOP_BUDGET_TICKS: u32 = 60;

impl Default for TravelOptions<'_> {
    fn default() -> Self {
        TravelOptions {
            close_enough: 2,
            on_event: None,
            door_crossings: None,
            budget_ticks_per_hop: DEFAULT_HOP_BUDGET_TICKS,
            max_hops: 60,
            teleports: None,
            edges: None,
            quest_evidence: None,
            refusal_texts: Arc::default(),
            crossing_passes: Arc::default(),
            crossing_dialogues: None,
            crossing_dialogue_prefer: None,
            route_index_limit: None,
            on_leg: None,
            staves: None,
        }
    }
}

/// Follows a planner route one leg at a time.
pub struct Traveller {
    /// The active high-level follow run; `None` when idle.
    follow: Option<FollowRun>,
    /// Original-route leg for the most recent terminal follow outcome. Kept
    /// after the run is cleared so the host can log that exact outcome before
    /// clearing its route; reset when another follow starts.
    follow_terminal_leg: Option<usize>,
    /// The per-slot Rune Essence mine latch: set when an essence entry
    /// hop completes, the mine exit loc may only return to the entry
    /// wizard. Survives across routes (the game's `%exit_essence_mine_coord`
    /// varp persists too); a new entry overwrites it.
    essence: Option<EssenceSession>,
    /// The longest enforced clock, in observed ticks, now running in the
    /// follow, set when a clock starts ([`Self::take_clock_progress`]); zero
    /// when none is waiting.
    clock_progress: u32,
}

impl Traveller {
    /// An idle traveller with no active follow run.
    pub fn new() -> Self {
        Self {
            follow: None,
            follow_terminal_leg: None,
            essence: None,
            clock_progress: 0,
        }
    }

    /// Progress of the follow, once: `Some(ticks)` when the follower started a
    /// new enforced clock (a new follow, leg, hop, send, approach, wait or
    /// stun window) since the last call. `ticks` is the longest clock now in
    /// force: the follower ends its own follow when any clock passes its
    /// bound, so it ends within `ticks + 1` observed ticks of this progress
    /// unless it starts another clock. A native walk owner uses it as a
    /// progress watchdog ([`progress`] module).
    pub fn take_clock_progress(&mut self) -> Option<u32> {
        let ticks = std::mem::take(&mut self.clock_progress);
        (ticks != 0).then_some(ticks)
    }

    /// Drop the active follow run and its terminal-leg record.
    pub fn clear(&mut self) {
        self.follow = None;
        self.follow_terminal_leg = None;
    }

    /// The latched Rune Essence mine session: the wizard the player last
    /// entered the mine through, and the overworld tile the mine exit
    /// portal returns to. `None` before the first essence entry (and for
    /// bots that never visit the mine). The caller passes this back into
    /// [`nav_planner::router::FindOptions::essence`] so a route from inside the
    /// mine can use the return hop.
    pub fn essence(&self) -> Option<EssenceSession> {
        self.essence
    }

    /// Replace the per-slot essence-mine latch. The traveller latches it
    /// itself on a completed essence entry hop; the host may seed it to
    /// restore a slot's state, and the unit tests construct the latched
    /// state directly. [`Traveller::clear`] keeps it — like the game's
    /// `%exit_essence_mine_coord` varp, the exit wizard survives route
    /// teardown.
    pub fn set_essence(&mut self, essence: Option<EssenceSession>) {
        self.essence = essence;
    }

    /// Observe an active door crossing without sending or advancing the
    /// follow. Call before clearing a route when host arrival can skip its
    /// final follow poll.
    pub fn observe_door_crossing(&self, snapshot: &GameSnapshot, tracker: &mut DoorCrossings) {
        if let Some(run) = self.follow.as_ref() {
            run.observe_door_crossing(snapshot, tracker);
        }
    }

    /// The tile the traveller is currently walking toward: the active walk
    /// hop's aim, the transport hop's approach tile, or the transport
    /// arrival tile. `None` when no follow run is active (idle). The
    /// nav-debug paint strokes this as the click target.
    pub fn current_aim(&self) -> Option<WorldTile> {
        let run = self.follow.as_ref()?;
        if let Some(walk) = &run.walk {
            return Some(walk.aim);
        }
        let transport = run.transport.as_ref()?;
        transport
            .approach
            .as_ref()
            .map(|a| a.tile)
            .or(Some(transport.to))
    }
    /// Remaining tiles on the active walk hop after its last cleared tile.
    /// Transport-only and idle runs have no walk tiles remaining.
    pub fn remaining(&self) -> usize {
        self.follow
            .as_ref()
            .and_then(|run| run.walk.as_ref())
            .map_or(0, |walk| walk.tiles().len().saturating_sub(walk.cursor + 1))
    }

    /// The active follow's wait reason, target tile, and target id, in that
    /// order. A wait target may be a transport anchor; [`Self::current_aim`]
    /// remains the precise walk/click target.
    pub fn current_wait_status(
        &self,
    ) -> Option<(TravelWaitReason, Option<WorldTile>, Option<LocId>)> {
        let run = self.follow.as_ref()?;
        if run.stun_wait.is_some() {
            return Some((TravelWaitReason::StunRecovery, self.current_aim(), None));
        }
        if let Some(walk) = &run.walk {
            if !walk.sent {
                return Some((
                    match walk.send_refusal {
                        Some(SendReason::Unreachable) => TravelWaitReason::LocalWalkRoute,
                        Some(SendReason::OffScene | SendReason::SceneUnavailable) => {
                            TravelWaitReason::Scene
                        }
                        Some(_) => TravelWaitReason::WalkSendRefused,
                        None => TravelWaitReason::WalkNotSent,
                    },
                    Some(walk.aim),
                    None,
                ));
            }
            let recovering = walk.stall_idle_ticks > 0 || walk.tries > 1;
            return Some((
                if recovering {
                    TravelWaitReason::StallRecovery
                } else {
                    TravelWaitReason::Walk
                },
                Some(walk.aim),
                None,
            ));
        }
        if let Some(transport) = &run.transport {
            return Some(match &transport.leg {
                Leg::Transport { edge } => (
                    TravelWaitReason::Transport(edge.kind),
                    Some(edge.at),
                    Some(LocId::new(edge.loc_id)),
                ),
                Leg::Operate { action } => (
                    TravelWaitReason::Operate,
                    Some(action.at),
                    Some(LocId::new(action.loc_id)),
                ),
                Leg::Walk { .. } => unreachable!("active hop retains a non-walk leg"),
            });
        }
        if run.settle_until.is_some() {
            let pending = run.pending_leg.as_ref().and_then(wait_status_for_leg);
            return Some((
                TravelWaitReason::SceneSettle,
                pending
                    .and_then(|(_, target, _)| target)
                    .or_else(|| self.current_aim()),
                pending.and_then(|(_, _, target_id)| target_id),
            ));
        }
        run.pending_leg.as_ref().and_then(wait_status_for_leg)
    }

    /// Original-route leg associated with the most recent terminal
    /// [`TravelOutcome`]. `None` for an empty route arrival or before a run
    /// terminates.
    pub fn terminal_leg_index(&self) -> Option<usize> {
        self.follow_terminal_leg
    }

    /// Advance the high-level route follower one step: pollable, never
    /// blocking. `None` means the route is still being followed — call
    /// again next tick with the same `route` (a clone) and `options`;
    /// `Some(outcome)` is terminal and the run is cleared before returning.
    /// The route is consumed when a run starts; while a run is active the
    /// passed `route` is ignored. Each call performs at most one driver
    /// send (walk or transport op) plus one settle poll. Door-kind edges
    /// with a packed open leaf or a cardinal direction (except dialogue
    /// doors and slashable webs) use state-aware recovery inside the
    /// original hop budget, retrying only against the matching closed loc;
    /// a self-closing script's displaced inactive leaf is never treated
    /// as open.
    pub fn follow<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        route: Route,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        self.follow_with_route(d, snapshot, || route, options)
    }

    /// Follow a route retained by shared immutable owners without deep-cloning
    /// it on every poll. The active run takes its own leg queue only when it
    /// starts; later polls discard this cheap Arc clone.
    pub fn follow_shared<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        route: Arc<Route>,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        self.follow_with_route(d, snapshot, || route.as_ref().clone(), options)
    }

    /// Follow a retained compact route plan without expanding its leg vector.
    /// The active run retains a cheap plan handle and resolves each borrowed
    /// leg only when it becomes current.
    pub fn follow_plan<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        plan: RoutePlanLease,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        self.follow_with_start(d, snapshot, options, |options| {
            FollowRun::start_plan(plan, options)
        })
    }

    fn follow_with_start<'a, D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'a>,
        start_run: impl FnOnce(&TravelOptions<'a>) -> FollowRun,
    ) -> Option<TravelOutcome> {
        let started = clock_starts();
        let new_run = self.follow.is_none();
        if new_run {
            self.follow_terminal_leg = None;
            self.follow = Some(start_run(options));
        }
        let marks = self.follow.as_ref().map(FollowRun::progress_marks);
        let outcome = self
            .follow
            .as_mut()
            .and_then(|run| run.step(d, snapshot, options, &mut self.essence));
        if let Some(run) = self.follow.as_ref().filter(|_| outcome.is_none()) {
            if new_run || clock_starts() != started || marks != Some(run.progress_marks()) {
                self.clock_progress = run.longest_clock_ticks();
            }
        }
        if api::hostlog::debug_enabled() {
            let run = self.follow.as_ref();
            api::host_log!(
                Category::NavTrace,
                Level::Debug,
                "follow here={:?} walk={} transport={} leg={} hops={} outcome={:?}",
                here(snapshot),
                run.is_some_and(|r| r.walk.is_some()),
                run.is_some_and(|r| r.transport.is_some()),
                run.map(|r| r.leg_index).unwrap_or(0),
                run.map(|r| r.hops).unwrap_or(0),
                outcome,
            );
        }
        if outcome.is_some() {
            self.follow_terminal_leg = self.follow.as_ref().and_then(|run| {
                if matches!(&outcome, Some(TravelOutcome::Arrived { .. })) {
                    run.leg_index.checked_sub(1)
                } else {
                    Some(run.leg_index)
                }
            });
            self.follow = None;
        }
        outcome
    }

    fn follow_with_route<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        start_route: impl FnOnce() -> Route,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        self.follow_with_start(d, snapshot, options, |options| {
            FollowRun::start(start_route(), options)
        })
    }
}

impl Default for Traveller {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// The follow run: the legs still to work plus the per-hop state.
// ---------------------------------------------------------------------------

// Server thieving stuns last 8 or 10 ticks; their visual starts one tick
// before the lock. One window/recovery per route bounds this inference.
const THIEVING_STUN_WINDOW: u32 = 11;

enum RouteLegSource {
    Legacy(VecDeque<Leg>),
    Plan {
        plan: RoutePlanLease,
        next_leg: usize,
        leg_count: usize,
    },
}

impl RouteLegSource {
    fn remaining_is_empty(&self) -> bool {
        match self {
            Self::Legacy(legs) => legs.is_empty(),
            Self::Plan {
                next_leg,
                leg_count,
                ..
            } => next_leg >= leg_count,
        }
    }
}

enum FollowLeg {
    Legacy(Leg),
    Plan { plan: RoutePlanLease, index: usize },
}

impl FollowLeg {
    fn walk_tiles(&self) -> Option<&[WorldTile]> {
        match self {
            Self::Legacy(Leg::Walk { tiles }) => Some(tiles),
            Self::Legacy(Leg::Transport { .. } | Leg::Operate { .. }) => None,
            Self::Plan { plan, index } => match plan_retained_leg(plan, *index)? {
                nav_planner::router::CompactRouteLeg::Transport(_)
                | nav_planner::router::CompactRouteLeg::Operate(_) => None,
                nav_planner::router::CompactRouteLeg::Walk(tiles) => Some(tiles),
            },
        }
    }

    fn transport_takeoff(&self) -> Option<WorldTile> {
        match self {
            Self::Legacy(Leg::Transport { edge }) => Some(edge.takeoff.unwrap_or(edge.at)),
            Self::Legacy(Leg::Walk { .. } | Leg::Operate { .. }) => None,
            Self::Plan { plan, index } => match plan_retained_leg(plan, *index)? {
                nav_planner::router::CompactRouteLeg::Walk(_)
                | nav_planner::router::CompactRouteLeg::Operate(_) => None,
                nav_planner::router::CompactRouteLeg::Transport(step) => {
                    Some(step.source().map_or(step.anchor(), |edge| {
                        edge.takeoff().unwrap_or_else(|| edge.at())
                    }))
                }
            },
        }
    }

    fn operate_action(&self) -> Option<&OperateAction> {
        match self {
            Self::Legacy(Leg::Operate { action }) => Some(action),
            Self::Legacy(Leg::Walk { .. } | Leg::Transport { .. }) => None,
            Self::Plan { plan, index } => match plan_retained_leg(plan, *index)? {
                nav_planner::router::CompactRouteLeg::Operate(step) => Some(step.action()),
                nav_planner::router::CompactRouteLeg::Walk(_)
                | nav_planner::router::CompactRouteLeg::Transport(_) => None,
            },
        }
    }

    fn into_transport(self) -> Leg {
        match self {
            Self::Legacy(leg @ (Leg::Transport { .. } | Leg::Operate { .. })) => leg,
            Self::Legacy(Leg::Walk { .. }) => unreachable!("walk leg routed as transport"),
            Self::Plan { plan, index } => {
                let leg = plan_owned_leg(&plan, index)
                    .expect("retained route plan leg remains addressable");
                if matches!(leg, Leg::Walk { .. }) {
                    unreachable!("compact route walk leg routed as transport");
                }
                leg
            }
        }
    }
}

/// Actual encrypted-sink cost for this follow's walk dispatches. Refusals
/// and other no-write outcomes leave the tick's allowance available.
#[derive(Default)]
struct WalkPacketBudget {
    last_commit_tick: Option<u32>,
}

impl WalkPacketBudget {
    fn allows(&self, tick: u32, observed: Option<u64>) -> bool {
        observed.is_none() || self.last_commit_tick != Some(tick)
    }

    fn record(&mut self, tick: u32, before: Option<u64>, after: Option<u64>) {
        if before
            .zip(after)
            .is_some_and(|(before, after)| after > before)
        {
            self.last_commit_tick = Some(tick);
        }
    }
}

fn wait_status_for_leg(
    leg: &FollowLeg,
) -> Option<(TravelWaitReason, Option<WorldTile>, Option<LocId>)> {
    match leg {
        FollowLeg::Legacy(Leg::Walk { tiles }) => {
            Some((TravelWaitReason::Walk, tiles.last().copied(), None))
        }
        FollowLeg::Legacy(Leg::Transport { edge }) => Some((
            TravelWaitReason::Transport(edge.kind),
            Some(edge.at),
            Some(LocId::new(edge.loc_id)),
        )),
        FollowLeg::Legacy(Leg::Operate { action }) => Some((
            TravelWaitReason::Operate,
            Some(action.at),
            Some(LocId::new(action.loc_id)),
        )),
        FollowLeg::Plan { plan, index } => match plan_retained_leg(plan, *index)? {
            nav_planner::router::CompactRouteLeg::Walk(tiles) => {
                Some((TravelWaitReason::Walk, tiles.last().copied(), None))
            }
            nav_planner::router::CompactRouteLeg::Transport(step) => Some((
                TravelWaitReason::Transport(step.kind()),
                Some(step.anchor()),
                Some(LocId::new(step.loc_id())),
            )),
            nav_planner::router::CompactRouteLeg::Operate(step) => Some((
                TravelWaitReason::Operate,
                Some(step.at()),
                Some(LocId::new(step.action().loc_id)),
            )),
        },
    }
}

/// The legs still to work and current hop state. Budgets are captured at
/// start; callbacks stay with the caller's options.
struct FollowRun {
    stun_wait: Option<u32>,
    stun_recovery_used: bool,
    legs: RouteLegSource,
    pending_leg: Option<FollowLeg>,
    /// The index (in the original route) of the leg being worked, reported
    /// in `Blocked`; grows as legs complete.
    leg_index: usize,
    /// First route-path index after the leg currently being worked.
    route_index_next: usize,
    /// The next walk's p0 is the stand already indexed by its operate leg.
    walk_after_operate: bool,
    /// Route-path index of the current leg, cached while a transport retries.
    current_route_index: Option<usize>,
    /// End of the preceding walk, used to match risk geometry's attached hop.
    previous_walk_end: Option<WorldTile>,
    /// Walk hops performed so far (the m8aq `hops` counter).
    hops: u32,
    max_hops: u32,
    close_enough: i32,
    budget: u32,
    /// Shared by every walk hop and stalled resend in this follow.
    walk_packet_budget: WalkPacketBudget,
    /// Observed ticks the current transport leg has waited for its loc to
    /// appear: one per `PLAYER_INFO` packet, as every follower clock counts.
    loc_wait: TickCount,
    /// Refused clicks this follow may still sit out while nothing was
    /// clicked yet (frozen `CANDIDATE_SETTLE_TRIES`, one budget per walk).
    settle_left: u32,
    /// The tick a sat-out refusal is retried at (frozen `delayTicks(2)`).
    settle_until: Option<u32>,
    /// The player's packed tile ([`api::query::pack_fix`]; zero is none) and
    /// the observed tick of the previous poll, kept only while a walk of this
    /// follow is in flight (a walk hop, or a transport hop's approach walk).
    /// Cleared while a transport hop works, so its landing is never read as a
    /// relocation ([`TravelOutcome::Relocated`]).
    seen_fix: u32,
    seen_tick: u32,
    walk: Option<WalkHop>,
    transport: Option<TransportHop>,
    /// The active transport leg's content-derived crossing dialogue state.
    dialogue: DialogueRun,
}

impl FollowRun {
    fn start(route: Route, options: &TravelOptions<'_>) -> FollowRun {
        Self::with_legs(RouteLegSource::Legacy(route.legs.into()), options)
    }

    fn start_plan(plan: RoutePlanLease, options: &TravelOptions<'_>) -> FollowRun {
        let leg_count = plan_leg_count(&plan);
        Self::with_legs(
            RouteLegSource::Plan {
                plan,
                next_leg: 0,
                leg_count,
            },
            options,
        )
    }

    fn with_legs(legs: RouteLegSource, options: &TravelOptions<'_>) -> FollowRun {
        FollowRun {
            stun_wait: None,
            stun_recovery_used: false,
            legs,
            pending_leg: None,
            leg_index: 0,
            route_index_next: 0,
            walk_after_operate: false,
            current_route_index: None,
            previous_walk_end: None,
            hops: 0,
            max_hops: options.max_hops,
            close_enough: options.close_enough,
            budget: options.budget_ticks_per_hop,
            walk_packet_budget: WalkPacketBudget::default(),
            loc_wait: TickCount::default(),
            settle_left: SCENE_SETTLE_TRIES,
            settle_until: None,
            seen_fix: 0,
            seen_tick: 0,
            walk: None,
            transport: None,
            dialogue: DialogueRun::default(),
        }
    }

    fn next_leg(&mut self) -> Option<FollowLeg> {
        let leg = if let Some(leg) = self.pending_leg.take() {
            leg
        } else {
            match &mut self.legs {
                RouteLegSource::Legacy(legs) => legs.pop_front().map(FollowLeg::Legacy)?,
                RouteLegSource::Plan {
                    plan,
                    next_leg,
                    leg_count,
                } => {
                    if *next_leg >= *leg_count {
                        return None;
                    }
                    let index = *next_leg;
                    *next_leg += 1;
                    FollowLeg::Plan {
                        plan: plan.clone(),
                        index,
                    }
                }
            }
        };
        if self.current_route_index.is_none() {
            self.current_route_index = Some(self.index_route_leg(&leg));
        }
        Some(leg)
    }

    fn index_route_leg(&mut self, leg: &FollowLeg) -> usize {
        if let Some(tiles) = leg.walk_tiles() {
            if self.walk_after_operate {
                self.walk_after_operate = false;
                let start = self.route_index_next.saturating_sub(1);
                self.route_index_next = self
                    .route_index_next
                    .saturating_add(tiles.len().saturating_sub(1));
                self.previous_walk_end = tiles.last().copied();
                return start;
            }
            let start = self.route_index_next;
            self.route_index_next = self.route_index_next.saturating_add(tiles.len());
            self.previous_walk_end = tiles.last().copied();
            return start;
        }
        if let Some(action) = leg.operate_action() {
            let attached = self.previous_walk_end == Some(action.stand);
            self.walk_after_operate = true;
            self.previous_walk_end = Some(action.stand);
            return if attached {
                self.route_index_next.saturating_sub(1)
            } else {
                self.route_index_next
            };
        }
        let attached = leg
            .transport_takeoff()
            .is_some_and(|takeoff| self.previous_walk_end == Some(takeoff));
        self.previous_walk_end = None;
        self.walk_after_operate = false;
        if attached {
            self.route_index_next.saturating_sub(1)
        } else {
            let start = self.route_index_next;
            self.route_index_next = self.route_index_next.saturating_add(1);
            start
        }
    }

    fn requeue_transport(&mut self, leg: Leg) {
        self.pending_leg = Some(FollowLeg::Legacy(leg));
    }

    /// One poll step: settle an active hop, or start the next leg (sending
    /// its first hop). At most one driver send per call. A settle poll that
    /// is still watching ends the call (`None`); only a matched settle may
    /// advance the run — to the next leg or to a terminal outcome.
    /// `essence` is the traveller's per-slot mine latch: a completed
    /// essence entry hop records the wizard here.
    fn step<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        essence: &mut Option<EssenceSession>,
    ) -> Option<TravelOutcome> {
        if let Some(outcome) = self.observe_relocation(snapshot, options) {
            return Some(outcome);
        }
        if self.step_stun_recovery(snapshot, options) {
            return None;
        }
        loop {
            if self.walk.is_some() {
                match self.poll_walk(d, snapshot, options) {
                    Poll::Terminal(outcome) => return Some(outcome),
                    Poll::Watching => return None,
                    Poll::LegDone => {
                        self.current_route_index = None;
                        continue;
                    }
                }
            }
            if self.transport.is_some() {
                match self.poll_transport(d, snapshot, options, essence) {
                    Poll::Terminal(outcome) => return Some(outcome),
                    Poll::Watching => return None,
                    Poll::LegDone => {
                        self.current_route_index = None;
                        continue;
                    }
                }
            }
            // No active hop: work the next leg (or finish).
            if let Some(tracker) = options.door_crossings.as_deref_mut() {
                tracker.end_hop();
            }
            let Some(route_leg) = self.next_leg() else {
                return Some(TravelOutcome::Arrived { at: here(snapshot) });
            };
            if route_leg.walk_tiles().is_some() {
                match self.start_walk_leg(d, snapshot, options, route_leg) {
                    Poll::Watching => return None,
                    Poll::Terminal(outcome) => return Some(outcome),
                    Poll::LegDone => {
                        self.current_route_index = None;
                        continue;
                    }
                }
            }
            let route_index = self
                .current_route_index
                .expect("route leg has a route-path index");
            if options
                .route_index_limit
                .is_some_and(|limit| route_index >= usize::from(limit))
            {
                self.pending_leg = Some(route_leg);
                return None;
            }
            let leg = route_leg.into_transport();
            if let Leg::Transport { edge } = &leg {
                if edge
                    .extra
                    .as_ref()
                    .is_some_and(|extra| !extra.conditions.is_empty())
                    && conditioned_landing(edge, here(snapshot), self.close_enough)
                {
                    fire_leg(options, &leg, LegPhase::Start);
                    fire_leg(options, &leg, LegPhase::Done);
                    self.leg_index += 1;
                    self.current_route_index = None;
                    continue;
                }
            }
            match leg {
                Leg::Operate { .. } => {
                    match self.start_operate_leg(d, snapshot, options, leg, essence) {
                        Poll::Watching => return None,
                        Poll::Terminal(outcome) => return Some(outcome),
                        Poll::LegDone => {
                            self.current_route_index = None;
                            continue;
                        }
                    }
                }
                Leg::Transport { .. } => {
                    return self.start_transport_leg(d, snapshot, options, leg);
                }
                Leg::Walk { .. } => unreachable!("walk leg reached a transport arm"),
            }
        }
    }

    /// Observe and wait out one thieving stun window before advancing any hop.
    /// Returns `true` when the traveller must wait this tick.
    fn step_stun_recovery(
        &mut self,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
    ) -> bool {
        if !snapshot.ingame() || !snapshot.attached() {
            // Keep existing disconnect/refusal handling reachable even when
            // no further PLAYER_INFO ticks arrive to advance the stun window.
            self.stun_wait = None;
            return false;
        }
        if !self.stun_recovery_used {
            if let Some(observed) = snapshot.thieving_stun_tick() {
                let after_send = |sent: u32| observed.wrapping_sub(sent) < (1u32 << 31);
                let pending_was_affected = self
                    .walk
                    .as_ref()
                    .is_some_and(|h| h.sent && after_send(h.sent_tick))
                    || self
                        .transport
                        .as_ref()
                        .and_then(|h| h.approach.as_ref())
                        .is_some_and(|a| after_send(a.sent_tick));
                if snapshot.tick().wrapping_sub(observed) < THIEVING_STUN_WINDOW
                    || pending_was_affected
                {
                    self.stun_recovery_used = true;
                    self.stun_wait = Some(observed);
                    clock_started();
                    if let Some(cb) = options.on_event.as_mut() {
                        cb(TravelEvent::StunDeferred {
                            observed_tick: observed,
                            resume_tick: observed.wrapping_add(THIEVING_STUN_WINDOW),
                        });
                    }
                }
            }
        }
        let Some(observed) = self.stun_wait else {
            return false;
        };
        if snapshot.tick().wrapping_sub(observed) < THIEVING_STUN_WINDOW {
            return true;
        }
        self.stun_wait = None;
        let at = here(snapshot);
        if let Some(hop) = self.walk.as_mut() {
            let radius = if hop.aim_index + 1 >= hop.tiles().len() {
                0
            } else {
                self.close_enough.max(2)
            };
            if hop.sent && (at.level != hop.aim.level || cheb(at, hop.aim) > radius) {
                hop.sent = false;
            }
            if !hop.sent {
                hop.ticks_waited = TickCount::sent_at(snapshot.tick());
            }
        }
        if let Some(approach) = self.transport.as_mut().and_then(|h| h.approach.as_mut()) {
            approach.retry_pending = true;
        }
        if let Some(cb) = options.on_event.as_mut() {
            cb(TravelEvent::StunResumed {
                tick: snapshot.tick(),
            });
        }
        false
    }

    fn start_walk_leg<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        route_leg: FollowLeg,
    ) -> Poll {
        let tile_count = route_leg
            .walk_tiles()
            .expect("start_walk_leg requires a walk leg")
            .len();
        fire_follow_leg(options, &route_leg, LegPhase::Start);
        // Single-tile walk legs (the `find(from == to)` shape)
        // carry no distance: no-op, never send.
        if tile_count <= 1 {
            fire_follow_leg(options, &route_leg, LegPhase::Done);
            self.leg_index += 1;
            return Poll::LegDone;
        }
        let here = here(snapshot);
        let hop = WalkHop {
            leg: route_leg,
            route_index_start: self.current_route_index.expect("route leg has an index"),
            cursor: 0,
            aim: here,
            aim_index: 0,
            sent: false,
            send_refusal: None,
            closed_leaf: None,
            ticks_waited: TickCount::sent_at(snapshot.tick()),
            budget_ticks: self.budget,
            sent_tile: None,
            sent_tick: snapshot.tick(),
            start_tile: here,
            first_sent_tick: snapshot.tick(),
            tries: 0,
            stall_idle_ticks: 0,
            stall_idle_last_tick: None,
            stall_idle_at: None,
            end_refused_ticks: 0,
            end_refused_last_tick: None,
        };
        self.send_walk_hop(d, snapshot, options, hop, here)
    }

    fn start_operate_leg<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        essence: &mut Option<EssenceSession>,
    ) -> Poll {
        let Leg::Operate { action } = &leg else {
            unreachable!("operate arm holds an operate leg");
        };
        let stand = action.stand;
        fire_leg(options, &leg, LegPhase::Start);
        self.transport = Some(TransportHop::new(leg, stand, here(snapshot), snapshot));
        self.poll_transport(d, snapshot, options, essence)
    }

    fn start_transport_leg<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
    ) -> Option<TravelOutcome> {
        let edge = match &leg {
            Leg::Transport { edge } => edge,
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("route transport materialized as a non-transport leg")
            }
        };
        fire_leg(options, &leg, LegPhase::Start);
        let here = here(snapshot);
        match observe_state_condition(edge, snapshot) {
            ConditionState::Ready => {}
            ConditionState::Waiting { var, observed } => {
                return self.wait_or_block_transport(
                    leg,
                    here,
                    snapshot.tick(),
                    options,
                    BlockedWhy::StateConditionUnmet { var, observed },
                );
            }
            ConditionState::Unmet { var, observed } => {
                fire_leg(options, &leg, LegPhase::Failed);
                return Some(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::StateConditionUnmet { var, observed },
                });
            }
        }
        if let Some(outcome) =
            self.check_transport_gate(edge, here, snapshot, options.quest_evidence)
        {
            fire_leg(options, &leg, LegPhase::Failed);
            return Some(outcome);
        }

        if edge.extra.as_ref().is_some_and(|extra| extra.walk_through) {
            let to = edge.to;
            let mut ix = Interactions::new(snapshot, d);
            let result = ix.walk(to);
            report_walk(options, snapshot, here, to, &result);
            return match result {
                SendResult::Sent { .. } => {
                    self.restart_loc_wait();
                    let mut hop = TransportHop::new(leg, to, here, snapshot);
                    hop.tries = 1;
                    self.transport = Some(hop);
                    None
                }
                SendResult::Refused { reason, .. } => {
                    fire_leg(options, &leg, LegPhase::Failed);
                    Some(TravelOutcome::Refused { at: here, reason })
                }
            };
        }
        // A packed Teleport hop is any-tile: no approach and no loc/npc target —
        // the edge names the op itself (the held-item Rub on the charged
        // jewellery obj, or the spellbook button of the standard spell the
        // landing identifies), never the WalkTo `::tele` cheat.
        if edge.kind == TransportKind::Teleport {
            return self.start_teleport_hop(d, snapshot, options, leg, here);
        }
        // Multiloc open-state: when the live door loc at `at` already reads
        // open, interacting is wrong (an OP on the open leaf would Close it) —
        // walk straight through to `to` and settle `arrived(to)` with the
        // normal budget. Doors only: an Npc edge's `at` is the driver's tile,
        // and a nearby loc with a Close op would misread as an open leaf.
        if edge.kind == TransportKind::Door && edge_loc_open(snapshot, edge) {
            return self.start_open_door_hop(d, snapshot, options, leg, here);
        }
        let target = match self.resolve_transport_approach_target(snapshot, edge, here) {
            Ok(target) => target,
            Err(blocked) => {
                return self.wait_or_block_transport(leg, here, snapshot.tick(), options, blocked)
            }
        };
        if transport_needs_approach(snapshot, edge, here, target) {
            return self.start_transport_approach(d, snapshot, options, leg, here, target);
        }
        self.send_initial_transport(d, snapshot, options, leg, here, target.npc_index)
    }

    fn wait_or_block_transport(
        &mut self,
        leg: Leg,
        here: WorldTile,
        tick: u32,
        options: &mut TravelOptions<'_>,
        why: BlockedWhy,
    ) -> Option<TravelOutcome> {
        if self.loc_wait.observe(tick) > self.budget {
            fire_leg(options, &leg, LegPhase::Failed);
            return Some(TravelOutcome::Blocked {
                at: here,
                leg: self.leg_index,
                why,
            });
        }
        self.requeue_transport(leg);
        None
    }

    fn start_teleport_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        here: WorldTile,
    ) -> Option<TravelOutcome> {
        let edge = match &leg {
            Leg::Transport { edge } => edge,
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("teleport arm holds a non-transport leg")
            }
        };
        match teleport_send(snapshot, d, edge, options.staves) {
            TeleportSend::Sent => {
                let to = edge.to;
                let pass_watch = gate_pass_watch(snapshot, edge, options);
                self.restart_loc_wait();
                let mut hop = TransportHop::new(leg, to, here, snapshot);
                hop.pass_watch = pass_watch;
                self.transport = Some(hop);
                None
            }
            TeleportSend::Refused(reason) => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
            TeleportSend::Wait(reason) => {
                self.wait_or_block_transport(leg, here, snapshot.tick(), options, reason.into())
            }
            TeleportSend::Blocked(why) => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why,
                })
            }
        }
    }

    fn start_open_door_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        here: WorldTile,
    ) -> Option<TravelOutcome> {
        let edge = match &leg {
            Leg::Transport { edge } => edge,
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("open-door arm holds a non-transport leg")
            }
        };
        let to = edge.to;
        let mut ix = Interactions::new(snapshot, d);
        // The open leaf is walked through with one ground click, so the
        // event stream reports it like every other walk send.
        let result = ix.walk(to);
        report_walk(options, snapshot, here, to, &result);
        match result {
            SendResult::Sent { .. } => {
                let pass_watch = gate_pass_watch(snapshot, edge, options);
                self.restart_loc_wait();
                let mut hop = TransportHop::new(leg, to, here, snapshot);
                hop.pass_watch = pass_watch;
                self.transport = Some(hop);
                None
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    /// Resolve the live target tile (and optional NPC instance/stand) for a
    /// non-teleport transport edge.
    ///
    /// The game only accepts an `op_loc`/`op_npc` from an operable adjacent
    /// stand. Packed `at` is the spawn, not a leash: sailors/officers/pilots
    /// wander, and OP_NPC paths to the live network route head rather than the
    /// rendered/interpolated tile.
    fn resolve_transport_approach_target(
        &self,
        snapshot: &GameSnapshot,
        edge: &TransportEdge,
        here: WorldTile,
    ) -> Result<TransportApproachTarget, BlockedWhy> {
        if npc_backed(edge) {
            match select_npc_approach(snapshot, edge, here, None, &[]) {
                Some((npc, stand)) => Ok(TransportApproachTarget {
                    npc_index: Some(npc.index),
                    stand: Some(stand),
                    at: npc.network,
                }),
                None => Err(BlockedWhy::NpcTargetUnavailable {
                    loc_id: edge.loc_id,
                    radius: NPC_SEARCH_RADIUS,
                    at: edge.at,
                }),
            }
        } else {
            Ok(TransportApproachTarget {
                npc_index: None,
                stand: None,
                at: edge.takeoff.unwrap_or(edge.at),
            })
        }
    }

    fn start_transport_approach<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        here: WorldTile,
        target: TransportApproachTarget,
    ) -> Option<TravelOutcome> {
        let edge = match &leg {
            Leg::Transport { edge } => edge,
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("approach arm holds a non-transport leg")
            }
        };
        if self
            .settle_until
            .is_some_and(|until| snapshot.tick() < until)
        {
            self.requeue_transport(leg);
            return None;
        }
        self.settle_until = None;
        let Some(approach) = edge.takeoff.or(target.stand).or_else(|| {
            if npc_backed(edge) {
                return None;
            }
            if loc_transport_ready(snapshot, edge, here).is_some() {
                if let Some(loc) = find_transport_loc(snapshot, edge) {
                    let flood = SceneQuery::new(snapshot.scene(), Some(here)).flood_reach()?;
                    return api::query::loc_approach::booth_approach(
                        loc,
                        snapshot.scene(),
                        here,
                        &flood,
                    )?
                    .dest;
                }
            }
            approach_tile(snapshot, target.at, here)
        }) else {
            // No standable tile adjacent to the target in the loaded scene:
            // keep waiting, bounded by the hop budget. The leg stays on the
            // front while waiting.
            let blocked = BlockedWhy::TransportApproachUnavailable {
                kind: edge.kind,
                loc_id: edge.loc_id,
                at: edge.at,
            };
            return self.wait_or_block_transport(leg, here, snapshot.tick(), options, blocked);
        };
        let to = edge.to;
        let mut ix = Interactions::new(snapshot, d);
        let result = ix.walk(approach);
        report_walk(options, snapshot, here, approach, &result);
        match result {
            SendResult::Sent { .. } => {
                let npc_recovery = NpcRecovery {
                    waited: self.loc_wait.get(),
                    last_tick: Some(snapshot.tick()),
                    ..Default::default()
                };
                self.restart_loc_wait();
                let mut hop = TransportHop::new(leg, to, here, snapshot);
                hop.npc_index = target.npc_index;
                hop.npc_recovery = npc_recovery;
                hop.approach = Some(ApproachHop {
                    tile: approach,
                    at: target.at,
                    sent_tick: snapshot.tick(),
                    ticks_waited: TickCount::sent_at(snapshot.tick()),
                    retry_pending: false,
                });
                self.transport = Some(hop);
                None
            }
            // Frozen `WalkExecutor.ts:1178-1184`: with nothing clicked yet the
            // scene may still be loading (a region rebuild empties the client's
            // local route), so a refused click is sat out two ticks at a time,
            // `CANDIDATE_SETTLE_TRIES` per walk, before it ends the follow.
            SendResult::Refused {
                reason:
                    SendReason::Unreachable | SendReason::OffScene | SendReason::SceneUnavailable,
                ..
            } if self.settle_left > 0 => {
                self.settle_left -= 1;
                self.settle_until = Some(snapshot.tick().saturating_add(SCENE_SETTLE_TICKS));
                clock_started();
                self.requeue_transport(leg);
                None
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    fn send_initial_transport<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        leg: Leg,
        here: WorldTile,
        selected_npc_index: Option<usize>,
    ) -> Option<TravelOutcome> {
        let edge = match &leg {
            Leg::Transport { edge } => edge,
            Leg::Walk { .. } | Leg::Operate { .. } => {
                unreachable!("send arm holds a non-transport leg")
            }
        };
        let Some(target) = find_transport_target_instance(snapshot, edge, selected_npc_index)
        else {
            // The target has not appeared in the loaded scene yet: keep
            // waiting, bounded by the hop budget. The leg stays on the front
            // while waiting.
            let blocked = BlockedWhy::TransportTargetOutOfRange {
                kind: edge.kind,
                loc_id: edge.loc_id,
                at: edge.at,
            };
            return self.wait_or_block_transport(leg, here, snapshot.tick(), options, blocked);
        };
        let to = edge.to;
        let action = if is_slashable_web(edge) {
            match current_web_action(snapshot, edge, options.edges, options.quest_evidence) {
                Ok(action) => std::borrow::Cow::Owned(action),
                Err(reason) => {
                    fire_leg(options, &leg, LegPhase::Failed);
                    return Some(web_action_failure(here, self.leg_index, edge, reason));
                }
            }
        } else {
            std::borrow::Cow::Borrowed(&**edge)
        };
        let arrival_footprint = target.footprint();
        let target_name = target.name();
        let mut ix = Interactions::new(snapshot, d);
        match interact_transport(
            snapshot,
            &mut ix,
            target,
            action.as_ref(),
            &mut options.on_event,
        ) {
            SendResult::Sent { .. } => {
                // Already-open trapdoor: this interact is Climb-down. Mark
                // tries so poll_transport does not send it a second time.
                let tries = if npc_backed(edge)
                    || (edge.kind == TransportKind::Door && !is_slashable_web(edge))
                    || (edge.open_loc_id.is_some()
                        && edge.kind != TransportKind::Door
                        && edge_loc_open(snapshot, edge))
                {
                    1
                } else {
                    0
                };
                // A door Open arms the one crossing probe: a scripted door can
                // place the player on `at` and never read open
                // (see `door_step_pending`).
                let open_sent_tick = (edge.kind == TransportKind::Door).then(|| snapshot.tick());
                let npc_recovery = NpcRecovery {
                    waited: self.loc_wait.get(),
                    last_tick: Some(snapshot.tick()),
                    ..Default::default()
                };
                let refusal_watch = gate_refusal_watch(snapshot, edge, options);
                let pass_watch = gate_pass_watch(snapshot, edge, options);
                note_door_open_sent(edge, snapshot.tick(), target_name, options);
                self.restart_loc_wait();
                let mut hop = TransportHop::new(leg, to, here, snapshot);
                hop.arrival_footprint = arrival_footprint;
                hop.tries = tries;
                hop.npc_index = selected_npc_index;
                hop.npc_recovery = npc_recovery;
                hop.open_sent_tick = open_sent_tick;
                hop.door_retry = DoorRetry::opened_at(open_sent_tick);
                hop.refusal_watch = refusal_watch;
                hop.pass_watch = pass_watch;
                self.transport = Some(hop);
                None
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &leg, LegPhase::Failed);
                Some(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    /// Recheck worn-all equipment, content exclusions and quest evidence
    /// before a transport send. This never changes the player's equipment
    /// or deposits an excluded item.
    fn check_transport_gate(
        &self,
        edge: &TransportEdge,
        at: WorldTile,
        snapshot: &GameSnapshot,
        evidence: Option<&nav_planner::quest_gates::QuestEvidence>,
    ) -> Option<TravelOutcome> {
        if let Some(requirement) =
            nav_planner::world_state::WorldState::snapshot_exclusion_failure(edge, snapshot)
        {
            return Some(TravelOutcome::EntranceRefused {
                at,
                leg: self.leg_index,
                requirement,
            });
        }
        if let Some(missing) = edge.worn_all_req.iter().find(|&&id| {
            !snapshot
                .equipment()
                .iter()
                .any(|item| item.count > 0 && item.def.id == id)
        }) {
            return Some(TravelOutcome::Blocked {
                at,
                leg: self.leg_index,
                why: BlockedWhy::WornAllRequirementUnmet {
                    kind: edge.kind,
                    loc_id: edge.loc_id,
                    item_id: *missing,
                },
            });
        }
        use api::selected::Truth;
        let gates = edge.quest_gates.as_ref()?;
        let verdict = gates.test(evidence);
        if verdict == Truth::True {
            return None;
        }
        let unresolved = match evidence {
            None => gates.gates().into(),
            Some(evidence) => gates
                .gates()
                .iter()
                .filter(|gate| evidence.test(gate) == Truth::Unknown)
                .cloned()
                .collect(),
        };
        Some(TravelOutcome::EvidenceUnproven {
            at,
            leg: self.leg_index,
            verdict,
            unresolved,
        })
    }
}

/// The outcome of one settle poll inside a follow step.
#[derive(Debug)]
enum Poll {
    /// The hop is still being watched: the call ends (`None` to the host).
    Watching,
    /// The hop's leg completed: the run may start the next leg (or finish)
    /// in the same call.
    LegDone,
    /// The run terminated on this poll.
    Terminal(TravelOutcome),
}

/// One walk-leg hop: the leg's tiles, the aim tile, and the stall clock.
struct WalkHop {
    leg: FollowLeg,
    /// First route-path index represented by this walk leg.
    route_index_start: usize,
    /// First leg tile still to aim at after the preceding hop.
    cursor: usize,
    aim: WorldTile,
    aim_index: usize,
    /// Whether the walk for `aim` has been sent; a matched mid-leg hop is
    /// re-armed with `sent: false` and sent on the same poll (click-ahead).
    sent: bool,
    send_refusal: Option<SendReason>,
    /// An open leaf operated on this hop; never repeat its Close before a
    /// walk succeeds or the original hop budget expires.
    closed_leaf: Option<(i32, WorldTile)>,
    sent_tick: u32,
    /// Original send for this aim, retained across stall-recovery resends.
    start_tile: WorldTile,
    first_sent_tick: u32,
    ticks_waited: TickCount,
    /// One walking tick per planned step to the accepted aim, at least the
    /// configured minimum. Recovery keeps this original route budget.
    /// Source: `engine/src/engine/entity/PathingEntity.ts:144-149`.
    budget_ticks: u32,
    /// The player's tile when the hop's walk was sent. Used for
    /// Dropped vs Expired stall classification (`here == sent_tile` →
    /// Dropped). Stalled-walk recovery idle is tracked separately at the
    /// latest observed position (`stall_idle_at`).
    sent_tile: Option<WorldTile>,
    tries: u32,
    /// Distinct game ticks observed idle at `stall_idle_at` without actor
    /// movement — a map flag alone does not prove the server is walking.
    /// Separate from `ticks_waited` (observed-tick budget); duplicate
    /// snapshot polls do not count. Tile movement resets this counter.
    stall_idle_ticks: u32,
    /// Last snapshot tick observed by this walk, including live movement.
    stall_idle_last_tick: Option<u32>,
    /// Latest observed tile, retained while live so the budget can detect
    /// progress. A tile change clears the idle window.
    stall_idle_at: Option<WorldTile>,
    /// Distinct game ticks the route's last tile, one step away, refused
    /// the click while no walk of this follow was accepted
    /// ([`HopFailure::EndBlocked`]).
    end_refused_ticks: u32,
    /// Snapshot tick last credited to `end_refused_ticks`.
    end_refused_last_tick: Option<u32>,
}

impl WalkHop {
    fn tiles(&self) -> &[WorldTile] {
        self.leg.walk_tiles().expect("walk hop retains a walk leg")
    }

    /// Reconstruct the legacy callback value when a phase transition fires.
    fn leg(&self) -> Leg {
        match &self.leg {
            FollowLeg::Legacy(leg) => leg.clone(),
            FollowLeg::Plan { plan, index } => plan_owned_leg(plan, *index)
                .expect("retained route plan walk leg remains addressable"),
        }
    }
}

/// One transport-leg hop: the edge (for the phase callback) plus the
/// arrival target and the stall clock. `troll` marks state-aware door
/// recovery within the original hop budget for Door-kind edges with a packed
/// open leaf or cardinal crossing direction (except dialogue doors and webs):
/// re-read the matching loc, Open while closed (paced by `door_retry`), probe
/// and walk when open. `chat_seq` is the send watermark for fresh
/// reachability, web-cut, and authored crossing evidence; NPC-backed hops
/// refresh it at every interaction and recover only before fare dialogue.
struct TransportHop {
    leg: Leg,
    to: WorldTile,
    /// Observed game ticks since the hop's first send (see [`TickCount`]):
    /// busy retries and the landing delay keep it running, a web-cut retry
    /// restarts it.
    ticks_waited: TickCount,
    sent_tile: Option<WorldTile>,
    /// Live loc footprint captured at click time; survives the plane rebuild.
    arrival_footprint: Option<(WorldTile, i32, i32)>,
    tries: u32,
    troll: bool,
    /// Current NPC slot, re-picked by reachable stand cost before interactions.
    /// Once fare dialogue starts, the hop stays with it until arrival/expiry.
    npc_index: Option<usize>,
    npc_recovery: NpcRecovery,
    /// The tick a door Open was sent: one crossing probe
    /// ([`door_step_pending`]) on a later delivered tick. Only the troll
    /// reads it (a door hop can send its Open before the troll rule marks
    /// it, at creation or during the approach): it
    /// spends it on the next tick, except that it keeps it while the player
    /// stands on `at` behind a closed leaf and a wall (a step there would
    /// cancel the queued Open).
    open_sent_tick: Option<u32>,
    /// Door recovery's re-Open pacing (see [`DoorRetry`]).
    door_retry: DoorRetry,
    /// Recovery from a refusal that says another player holds the transport
    /// (see [`OccupiedRetry`]).
    occupied: OccupiedRetry,
    chat_seq: i32,
    /// Page acknowledgement state for an authored gated refusal flow.
    refusal_watch: Option<GateRefusalWatch>,
    /// Timing evidence for the exact authored pass, when the table supplies one.
    pass_watch: Option<GatePassWatch>,
    /// The chat option-page last answered (joined option texts). A new
    /// page (spirit-tree dest list after "Where can I go?") is answered;
    /// the same page is never re-pressed.
    dialog_page: Option<String>,
    /// The pre-interact approach walk: a standable tile adjacent to the live
    /// interaction target. NPC-backed hops re-arm this against the tracked
    /// instance's current network tile before sending; loc-backed hops use
    /// the edge's `at`. `None` after the interaction is sent (or on a hop
    /// with no interact, like the open-leaf walk-through).
    approach: Option<ApproachHop>,
    /// Last reason an operate leg could not send or observe its target.
    last_operate_reason: Option<OperateNotAllowedReason>,
}

impl TransportHop {
    fn new(leg: Leg, to: WorldTile, here: WorldTile, snapshot: &GameSnapshot) -> Self {
        let chat_seq = if matches!(&leg, Leg::Transport { .. }) {
            chat_seq(snapshot)
        } else {
            0
        };
        Self {
            leg,
            to,
            ticks_waited: TickCount::sent_at(snapshot.tick()),
            sent_tile: Some(here),
            arrival_footprint: None,
            tries: 0,
            troll: false,
            npc_index: None,
            npc_recovery: NpcRecovery::default(),
            open_sent_tick: None,
            door_retry: DoorRetry::default(),
            occupied: OccupiedRetry::default(),
            chat_seq,
            refusal_watch: None,
            pass_watch: None,
            dialog_page: None,
            approach: None,
            last_operate_reason: None,
        }
    }
}

/// Target stand and NPC index used to test whether a transport hop needs approach.
#[derive(Clone, Copy)]
struct TransportApproachTarget {
    npc_index: Option<usize>,
    stand: Option<WorldTile>,
    at: WorldTile,
}

fn transport_needs_approach(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    here: WorldTile,
    target: TransportApproachTarget,
) -> bool {
    if let Some(takeoff) = edge.takeoff {
        here != takeoff || loc_transport_ready(snapshot, edge, here).is_some_and(|ready| !ready)
    } else if target.npc_index.is_some() {
        !find_transport_target_instance(snapshot, edge, target.npc_index).is_some_and(|found| {
            match found {
                TransportTarget::Npc(npc) => npc_interaction_ready(snapshot, here, npc),
                TransportTarget::Loc(_) => false,
            }
        })
    } else {
        loc_transport_ready(snapshot, edge, here).map_or(cheb(here, target.at) > 1, |ready| !ready)
    }
}

/// Request-owned observations. Walks without a measured Open need no allocation.
#[derive(Default)]
pub struct DoorCrossings(Option<Box<CrossingState>>);

#[derive(Default)]
struct CrossingState {
    progress: Option<DoorCrossingProgress>,
    completed: Option<DoorCrossing>,
}

impl DoorCrossings {
    /// Drain one completed crossing, without synthesizing an unobserved milestone.
    pub fn take(&mut self) -> Option<DoorCrossing> {
        self.0.as_deref_mut()?.completed.take()
    }

    fn progress(&mut self) -> Option<&mut DoorCrossingProgress> {
        self.0.as_deref_mut()?.progress.as_mut()
    }

    fn complete(&mut self, tile: WorldTile, tick: u32) {
        if let Some(state) = self.0.as_deref_mut() {
            if let Some(row) = state.progress.take().and_then(|p| p.crossed(tile, tick)) {
                state.completed = Some(row);
            }
        }
    }

    fn end_hop(&mut self) {
        if let Some(state) = self.0.as_deref_mut() {
            state.progress = None;
        }
    }
}

struct DoorCrossingProgress {
    open_sent: u64,
    opened: Option<u64>,
    stepped: Option<u64>,
    name: Option<String>,
}

impl DoorCrossingProgress {
    fn sent(tick: u32, name: Option<&str>) -> Self {
        Self {
            open_sent: u64::from(tick),
            opened: None,
            stepped: None,
            name: name.map(str::to_owned),
        }
    }

    fn note_send(&mut self, tick: u32, name: Option<&str>) {
        self.open_sent = u64::from(tick);
        self.opened = None;
        self.stepped = None;
        if self.name.is_none() {
            self.name = name.map(str::to_owned);
        }
    }

    fn observe_open(&mut self, tick: u32, name: Option<&str>) {
        let tick = u64::from(tick);
        if self.opened.is_none() && self.open_sent != tick {
            self.opened = Some(tick);
        }
        if self.name.is_none() {
            self.name = name.map(str::to_owned);
        }
    }

    fn step_sent(&mut self, tick: u32) {
        if self.opened.is_some() && self.stepped.is_none() {
            self.stepped = Some(u64::from(tick));
        }
    }

    fn crossed(self, tile: WorldTile, tick: u32) -> Option<DoorCrossing> {
        Some(DoorCrossing {
            tile,
            name: self.name.unwrap_or_default(),
            open_sent: self.open_sent,
            opened: self.opened?,
            stepped: self.stepped?,
            crossed: u64::from(tick),
        })
    }
}

fn door_crossing_enabled(edge: &TransportEdge, options: &TravelOptions<'_>) -> bool {
    options.door_crossings.is_some()
        && edge.kind == TransportKind::Door
        && edge.dir.is_some()
        && !is_slashable_web(edge)
        && !drives_hop_dialogs(edge, options)
        && !has_authored_crossing_metadata(edge, options)
}

fn note_door_open_sent(
    edge: &TransportEdge,
    tick: u32,
    name: Option<&str>,
    options: &mut TravelOptions<'_>,
) {
    if !door_crossing_enabled(edge, options) {
        return;
    }
    let Some(tracker) = options.door_crossings.as_deref_mut() else {
        return;
    };
    let progress = &mut tracker.0.get_or_insert_with(Default::default).progress;
    if let Some(progress) = progress.as_mut() {
        progress.note_send(tick, name);
    } else {
        *progress = Some(DoorCrossingProgress::sent(tick, name));
    }
}

/// The transport approach: a standable take-off tile within Chebyshev 1 of
/// the target position, the position the adjacency settle is measured
/// against, its per-arm loc/door budget, and the send state.
struct ApproachHop {
    sent_tick: u32,
    ticks_waited: TickCount,
    retry_pending: bool,
    tile: WorldTile,
    at: WorldTile,
}

/// Fire the `on_leg` callback for a phase transition, using the `options`
/// of the poll in which the transition happened.
fn fire_leg(options: &mut TravelOptions<'_>, leg: &Leg, phase: LegPhase) {
    if let Some(cb) = options.on_leg.as_mut() {
        cb(leg, phase);
    }
}

fn fire_follow_leg(options: &mut TravelOptions<'_>, leg: &FollowLeg, phase: LegPhase) {
    if let Some(cb) = options.on_leg.as_mut() {
        match leg {
            FollowLeg::Legacy(leg) => cb(leg, phase),
            FollowLeg::Plan { plan, index } => {
                let leg = plan_owned_leg(plan, *index)
                    .expect("retained route plan leg remains addressable");
                cb(&leg, phase);
            }
        }
    }
}

#[cfg(test)]
#[path = "traveller_tests.rs"]
mod tests;
#[cfg(test)]
mod wait_status_tests {
    use super::*;

    fn empty_run() -> FollowRun {
        FollowRun::with_legs(
            RouteLegSource::Legacy(VecDeque::new()),
            &TravelOptions::default(),
        )
    }

    fn tile(x: i32, z: i32) -> WorldTile {
        WorldTile { x, z, level: 0 }
    }

    #[test]
    fn door_pending_leg_reports_door_anchor_and_id() {
        let anchor = tile(100, 200);
        let mut run = empty_run();
        run.pending_leg = Some(FollowLeg::Legacy(Leg::Transport {
            edge: Box::new(TransportEdge {
                extra: None,
                takeoff: None,
                worn_all_req: Vec::new(),
                forbidden_held: Vec::new(),
                forbidden_worn: Vec::new(),
                kind: TransportKind::Door,
                player_delta: None,
                at: anchor,
                to: tile(102, 200),
                loc_id: 1530,
                option: 1,
                ticks: 1,
                dir: None,
                open_loc_id: None,
                skill_req: vec![],
                item_req: vec![],
                consumed_req: vec![],
                item_returns: vec![],
                quest_req: vec![],
                varp_req: vec![],
                worn_req: vec![],
                members_req: false,
                wildy_cap: None,
                quest_gates: None,
            }),
        }));
        let mut traveller = Traveller::new();
        traveller.follow = Some(run);

        assert_eq!(
            traveller.current_wait_status(),
            Some((
                TravelWaitReason::Transport(TransportKind::Door),
                Some(anchor),
                Some(LocId::new(1530))
            ))
        );
    }

    #[test]
    fn refused_unsent_walk_reports_send_wait_not_stall_recovery() {
        let here = tile(100, 200);
        let aim = tile(101, 200);
        let leg = FollowLeg::Legacy(Leg::Walk {
            tiles: vec![here, aim],
        });
        let mut run = empty_run();
        run.walk = Some(WalkHop {
            leg,
            // This fixture's only leg starts at the route's first tile.
            route_index_start: 0,
            cursor: 0,
            aim,
            aim_index: 1,
            sent: false,
            send_refusal: Some(SendReason::Unreachable),
            closed_leaf: None,
            sent_tick: 0,
            start_tile: here,
            first_sent_tick: 0,
            ticks_waited: TickCount::default(),
            budget_ticks: 60,
            sent_tile: None,
            tries: 0,
            stall_idle_ticks: 0,
            stall_idle_last_tick: None,
            stall_idle_at: None,
            end_refused_ticks: 1,
            end_refused_last_tick: Some(1),
        });
        let mut traveller = Traveller::new();
        traveller.follow = Some(run);

        assert_eq!(
            traveller.current_wait_status(),
            Some((TravelWaitReason::LocalWalkRoute, Some(aim), None))
        );
    }
}
