//! The run's terminal outcome, leg phases, diagnostic events, wait reasons
//! and the packed identities they carry.

use super::*;
use std::sync::Arc;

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
            rest => rest.transport_or_operate_word(),
        }
    }

    fn transport_or_operate_word(self) -> &'static str {
        match self {
            Self::Transport(kind) => transport_kind_word(kind),
            Self::Operate => "operate",
            Self::SceneSettle => "scene settle",
            _ => unreachable!("as_str covers the fixed wait reasons"),
        }
    }
}

fn transport_kind_word(kind: TransportKind) -> &'static str {
    match kind {
        TransportKind::Door => "door",
        TransportKind::Ladder => "ladder",
        TransportKind::Stairs => "stairs",
        TransportKind::Boat => "boat",
        TransportKind::Teleport => "teleport",
        rest => transport_kind_tail_word(rest),
    }
}

fn transport_kind_tail_word(kind: TransportKind) -> &'static str {
    match kind {
        TransportKind::AgilityShortcut => "agility shortcut",
        TransportKind::Glider => "glider",
        TransportKind::SpiritTree => "spirit tree",
        TransportKind::Npc => "npc",
        TransportKind::EssenceExit => "essence exit",
        TransportKind::Door
        | TransportKind::Ladder
        | TransportKind::Stairs
        | TransportKind::Boat
        | TransportKind::Teleport => unreachable!("head word covers the common kinds"),
    }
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
    /// A transport hop's landing is the hop's own arrival; the one transport
    /// hop that ends this way is an agility crossing whose failure arm moved
    /// the player off the route instead: `from` is the send tile and `at`
    /// the tile the failure arm left the player on
    /// (`FollowRun::relocated_by_failed_crossing`).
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
