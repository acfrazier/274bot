//! Traveller follows a planner route through the client's `Driver`.
//! Each call to [`Traveller::follow`] polls one step through
//! `api::interact::Interactions` and `api::settle::Settle`.
//! The host calls it once per game tick. It returns `None` while the run is
//! active and `Some(outcome)` when the run ends.

mod blocked;
mod deps;
mod dialog;
#[cfg(test)]
#[path = "traveller/dialog_tests.rs"]
mod dialog_tests;
mod door_crossing;
mod hop_types;
mod npc_hop;
mod options;
mod outcomes;
mod planner;
mod progress;
mod run;
mod run_step;
mod run_transport;
mod snapshot;
mod transport_hop;
mod walk;

#[cfg(test)]
#[path = "traveller/hop_clock_tests.rs"]
mod hop_clock_tests;
pub use blocked::*;
use deps::*;
use dialog::*;
pub use door_crossing::*;
use hop_types::*;
use npc_hop::*;
pub use options::*;
pub use outcomes::*;
use planner::*;
use progress::*;
use run::*;
use snapshot::*;
use std::sync::Arc;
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

const _: () = assert!(std::mem::size_of::<Traveller>() <= 1200);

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
        wait_status_run(self, run)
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

fn wait_status_run(
    traveller: &Traveller,
    run: &FollowRun,
) -> Option<(TravelWaitReason, Option<WorldTile>, Option<LocId>)> {
    if let Some(walk) = &run.walk {
        return Some(walk_wait_status(walk));
    }
    if let Some(transport) = &run.transport {
        return Some(transport_wait_status(transport));
    }
    if run.settle_until.is_some() {
        return Some(settle_wait_status(traveller, run));
    }
    run.pending_leg.as_ref().and_then(wait_status_for_leg)
}

fn settle_wait_status(
    traveller: &Traveller,
    run: &FollowRun,
) -> (TravelWaitReason, Option<WorldTile>, Option<LocId>) {
    let pending = run.pending_leg.as_ref().and_then(wait_status_for_leg);
    (
        TravelWaitReason::SceneSettle,
        pending
            .and_then(|(_, target, _)| target)
            .or_else(|| traveller.current_aim()),
        pending.and_then(|(_, _, target_id)| target_id),
    )
}

fn walk_wait_status(walk: &WalkHop) -> (TravelWaitReason, Option<WorldTile>, Option<LocId>) {
    if !walk.sent {
        return (send_refusal_reason(walk.send_refusal), Some(walk.aim), None);
    }
    let recovering = walk.stall_idle_ticks > 0 || walk.tries > 1;
    let reason = if recovering {
        TravelWaitReason::StallRecovery
    } else {
        TravelWaitReason::Walk
    };
    (reason, Some(walk.aim), None)
}

fn send_refusal_reason(refusal: Option<SendReason>) -> TravelWaitReason {
    match refusal {
        Some(SendReason::Unreachable) => TravelWaitReason::LocalWalkRoute,
        Some(SendReason::OffScene | SendReason::SceneUnavailable) => TravelWaitReason::Scene,
        Some(_) => TravelWaitReason::WalkSendRefused,
        None => TravelWaitReason::WalkNotSent,
    }
}

fn transport_wait_status(
    transport: &TransportHop,
) -> (TravelWaitReason, Option<WorldTile>, Option<LocId>) {
    match &transport.leg {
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
    }
}
