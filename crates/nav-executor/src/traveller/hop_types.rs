//! The per-leg hop state and the leg-phase callback helpers.

use super::*;
use nav_planner::executor_adapter::plan_owned_leg;

/// One walk-leg hop: the leg's tiles, the aim tile, and the stall clock.
pub(super) struct WalkHop {
    pub(super) leg: FollowLeg,
    /// First leg tile still to aim at after the preceding hop.
    pub(super) cursor: usize,
    pub(super) aim: WorldTile,
    pub(super) aim_index: usize,
    /// Whether the walk for `aim` has been sent; a matched mid-leg hop is
    /// re-armed with `sent: false` and sent on the same poll (click-ahead).
    pub(super) sent: bool,
    pub(super) send_refusal: Option<SendReason>,
    /// An open leaf operated on this hop; never repeat its Close before a
    /// walk succeeds or the original hop budget expires.
    pub(super) closed_leaf: Option<(i32, WorldTile)>,
    pub(super) sent_tick: u32,
    /// Original send for this aim, retained across stall-recovery resends.
    pub(super) start_tile: WorldTile,
    pub(super) first_sent_tick: u32,
    pub(super) ticks_waited: TickCount,
    /// One walking tick per planned step to the accepted aim, at least the
    /// configured minimum. Recovery keeps this original route budget.
    /// Source: `engine/src/engine/entity/PathingEntity.ts:144-149`.
    pub(super) budget_ticks: u32,
    /// The player's tile when the hop's walk was sent. Used for
    /// Dropped vs Expired stall classification (`here == sent_tile` →
    /// Dropped). Stalled-walk recovery idle is tracked separately at the
    /// latest observed position (`stall_idle_at`).
    pub(super) sent_tile: Option<WorldTile>,
    pub(super) tries: u32,
    /// Distinct game ticks observed idle at `stall_idle_at` without actor
    /// movement — a map flag alone does not prove the server is walking.
    /// Separate from `ticks_waited` (observed-tick budget); duplicate
    /// snapshot polls do not count. Tile movement resets this counter.
    pub(super) stall_idle_ticks: u32,
    /// Last snapshot tick observed by this walk, including live movement.
    pub(super) stall_idle_last_tick: Option<u32>,
    /// Latest observed tile, retained while live so the budget can detect
    /// progress. A tile change clears the idle window.
    pub(super) stall_idle_at: Option<WorldTile>,
    /// Distinct game ticks the route's last tile, one step away, refused
    /// the click while no walk of this follow was accepted
    /// ([`HopFailure::EndBlocked`]).
    pub(super) end_refused_ticks: u32,
    /// Snapshot tick last credited to `end_refused_ticks`.
    pub(super) end_refused_last_tick: Option<u32>,
}

impl WalkHop {
    pub(super) fn tiles(&self) -> &[WorldTile] {
        self.leg.walk_tiles().expect("walk hop retains a walk leg")
    }

    /// Reconstruct the legacy callback value when a phase transition fires.
    pub(super) fn leg(&self) -> Leg {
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
pub(super) struct TransportHop {
    pub(super) leg: Leg,
    pub(super) to: WorldTile,
    /// Observed game ticks since the hop's first send (see [`TickCount`]):
    /// busy retries and the landing delay keep it running, a web-cut retry
    /// restarts it.
    pub(super) ticks_waited: TickCount,
    pub(super) sent_tile: Option<WorldTile>,
    /// Live loc footprint captured at click time; survives the plane rebuild.
    pub(super) arrival_footprint: Option<(WorldTile, i32, i32)>,
    pub(super) tries: u32,
    pub(super) troll: bool,
    /// Current NPC slot, re-picked by reachable stand cost before interactions.
    /// Once fare dialogue starts, the hop stays with it until arrival/expiry.
    pub(super) npc_index: Option<usize>,
    pub(super) npc_recovery: NpcRecovery,
    /// The tick a door Open was sent: one crossing probe
    /// ([`door_step_pending`]) on a later delivered tick. Only the troll
    /// reads it (a door hop can send its Open before the troll rule marks
    /// it, at creation or during the approach): it
    /// spends it on the next tick, except that it keeps it while the player
    /// stands on `at` behind a closed leaf and a wall (a step there would
    /// cancel the queued Open).
    pub(super) open_sent_tick: Option<u32>,
    /// Door recovery's re-Open pacing (see [`DoorRetry`]).
    pub(super) door_retry: DoorRetry,
    /// Recovery from a refusal that says another player holds the transport
    /// (see [`OccupiedRetry`]).
    pub(super) occupied: OccupiedRetry,
    pub(super) chat_seq: i32,
    /// Page acknowledgement state for an authored gated refusal flow.
    pub(super) refusal_watch: Option<GateRefusalWatch>,
    /// Timing evidence for the exact authored pass, when the table supplies one.
    pub(super) pass_watch: Option<GatePassWatch>,
    /// The chat option-page last answered (joined option texts). A new
    /// page (spirit-tree dest list after "Where can I go?") is answered;
    /// the same page is never re-pressed.
    pub(super) dialog_page: Option<String>,
    /// The pre-interact approach walk: a standable tile adjacent to the live
    /// interaction target. NPC-backed hops re-arm this against the tracked
    /// instance's current network tile before sending; loc-backed hops use
    /// the edge's `at`. `None` after the interaction is sent (or on a hop
    /// with no interact, like the open-leaf walk-through).
    pub(super) approach: Option<ApproachHop>,
    /// Last reason an operate leg could not send or observe its target.
    pub(super) last_operate_reason: Option<OperateNotAllowedReason>,
}

impl TransportHop {
    pub(super) fn new(leg: Leg, to: WorldTile, here: WorldTile, snapshot: &GameSnapshot) -> Self {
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
pub(super) struct TransportApproachTarget {
    pub(super) npc_index: Option<usize>,
    pub(super) stand: Option<WorldTile>,
    pub(super) at: WorldTile,
}

/// The approach walk sent for a transport leg that needs one: the target
/// tile, the interaction target's live network tile, and the stall clock.
#[derive(Clone, Copy)]
pub(super) struct ApproachHop {
    pub(super) sent_tick: u32,
    pub(super) ticks_waited: TickCount,
    pub(super) retry_pending: bool,
    pub(super) tile: WorldTile,
    pub(super) at: WorldTile,
}

pub(super) fn transport_needs_approach(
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

/// Fire the `on_leg` callback for a phase transition, using the `options`
/// of the poll in which the transition happened.
pub(super) fn fire_leg(options: &mut TravelOptions<'_>, leg: &Leg, phase: LegPhase) {
    if let Some(cb) = options.on_leg.as_mut() {
        cb(leg, phase);
    }
}

pub(super) fn fire_follow_leg(options: &mut TravelOptions<'_>, leg: &FollowLeg, phase: LegPhase) {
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
