use super::*;
use nav_planner::transport::EdgeFactsRef;

/// Distinct game ticks a sent walk may sit without tile progress, while it
/// is not live ([`walk_is_live`]), before reissuing the same aim. A map flag
/// alone is not progress: the server can retain it while a delayed action or
/// queued modal blocks movement. Matches the canonical WalkExecutor
/// stallTicks default of 5; each reissue stays inside the original hop budget.
pub(super) const WALK_STALL_RECOVER_IDLE_TICKS: u32 = 5;
/// Frozen `DEFAULT_PATH_STALL_TICKS` (`pathFollowPolicy.ts:6`).
const END_BLOCKED_STALL_TICKS: u32 = 5;

/// Moving walks get 25% beyond their original planned allowance. Nine
/// completed maze/Priest walks measured at most 149/145 = 1.0276 of their
/// budget: WALK-STALL-1029/r1/budget-ratios.json. A 5/4 cap leaves 21.64%
/// above that observed maximum for server-path turns and recovery delays.
/// This is a finite policy margin, not another engine timing constant.
const WALK_MOVEMENT_MARGIN_DIVISOR: u32 = 4;

/// The ticks a moving hop of `budget_ticks` may wait: the budget plus 25%,
/// never below the default hop budget. The follower ends the hop when its
/// clock passes this.
pub(super) fn moving_budget_ticks(budget_ticks: u32) -> u32 {
    budget_ticks
        .saturating_add(budget_ticks.div_ceil(WALK_MOVEMENT_MARGIN_DIVISOR))
        .max(DEFAULT_HOP_BUDGET_TICKS)
}

/// The client is still walking an accepted click: its actor has queued
/// route steps and the map flag of that click is still set.
pub(super) fn walk_is_live(snapshot: &GameSnapshot) -> bool {
    snapshot.map_flag().is_some()
        && snapshot
            .local_player()
            .is_some_and(|p| p.player.actor.moving)
}

pub(super) fn report_walk(
    options: &mut TravelOptions<'_>,
    snapshot: &GameSnapshot,
    at: WorldTile,
    aim: WorldTile,
    result: &SendResult<'_>,
) {
    if api::hostlog::debug_enabled() {
        let refusal = match result {
            SendResult::Sent { .. } => None,
            SendResult::Refused { reason, .. } => Some(*reason),
        };
        api::host_log!(Category::NavTrace, Level::Debug,
            "walk-send tick={} at={at:?} aim={aim:?} sent={} refusal={refusal:?} actor={:?} map_flag={:?}",
            snapshot.tick(), refusal.is_none(),
            snapshot.local_player().map(|p| (p.player.actor.moving, p.player.actor.running, p.player.actor.in_combat, &p.player.actor.target)),
            snapshot.map_flag()
        );
    }
    if let Some(cb) = options.on_event.as_mut() {
        let refusal = match result {
            SendResult::Sent { .. } => None,
            SendResult::Refused { reason, .. } => Some(*reason),
        };
        cb(TravelEvent::WalkAttempt {
            tick: snapshot.tick(),
            at,
            aim,
            refusal,
        });
    }
}

pub(super) fn player_path_index(
    tiles: &[WorldTile],
    here: WorldTile,
    cursor: usize,
) -> Option<usize> {
    tiles
        .iter()
        .enumerate()
        .skip(cursor)
        .find_map(|(index, tile)| (*tile == here).then_some(index))
}

/// Fifteen-step aims and the 20-step end cutoff keep each walk request within
/// `Client::tryMove`'s 25-turn cap
/// (`vendor/fr-client-rust/crates/client/src/client/client.rs`). The
/// revision-289 engine caps MoveClick paths at 25 waypoints in
/// `MoveClickDecoder.decode`
/// (`src/network/game/client/codec/MoveClickDecoder.ts`) and allocates 25 in
/// `PathingEntity.waypoints` (`src/engine/entity/PathingEntity.ts`).
/// `PathingEntity.processMovement` advances one tile per walking tick in that
/// engine file. The `CLICK_AHEAD` radius is 2 and
/// `DEFAULT_HOP_BUDGET_TICKS` is 60, so 20 steps plus the click-ahead radius
/// stay within both limits.
pub(super) fn pick_aim(
    tiles: &[WorldTile],
    here_index: Option<usize>,
    cursor: usize,
) -> (WorldTile, usize) {
    let last = *tiles.last().expect("walk legs are non-empty");
    let last_index = tiles.len() - 1;
    let base = here_index.unwrap_or(cursor);
    let steps_left = if here_index.is_some() {
        last_index - base
    } else {
        tiles.len() - base
    };
    if steps_left <= 20 {
        (last, last_index)
    } else {
        let idx = (base + 15).min(last_index).max(base + 1);
        (tiles[idx], idx)
    }
}

/// [`pick_aim`] then walk the index back until the tile is inside the
/// loaded scene and no farther than `last_allowed`.
/// Click-ahead cannot `OffScene` at the 104-edge.
pub(super) fn pick_aim_in_scene(
    tiles: &[WorldTile],
    here_index: Option<usize>,
    cursor: usize,
    scene: &api::snapshot::SceneView,
    last_allowed: usize,
) -> (WorldTile, usize) {
    let (_, idx) = pick_aim(tiles, here_index, cursor);
    let mut idx = idx.min(last_allowed);
    let aim = tiles[idx];
    if tile_in_scene(scene, aim) {
        return (aim, idx);
    }
    let here_i = here_index.unwrap_or(cursor);
    while idx > here_i && !tile_in_scene(scene, tiles[idx]) {
        idx -= 1;
    }
    (tiles[idx], idx)
}

fn max_walk_index(hop: &WalkHop, limit: Option<u16>) -> Option<usize> {
    let last = hop.tiles().len() - 1;
    match limit {
        Some(limit) => usize::from(limit)
            .checked_sub(hop.route_index_start)
            .map(|index| index.min(last)),
        None => Some(last),
    }
}

impl FollowRun {
    /// End the follow when the server moves the player while this follow is
    /// walking ([`TravelOutcome::Relocated`]). Only a walk of this follow
    /// counts: a walk hop, or the approach walk of a transport hop. A
    /// transport hop that has sent its interaction clears the record, so the
    /// jump to its landing (a ladder, a teleport, a gate) is the hop's own
    /// arrival and its settle decides it. The jump test is
    /// [`api::query::is_teleport`] over the observed ticks between two polls,
    /// so a poll gap widens what walking may cover.
    pub(super) fn observe_relocation(
        &mut self,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        let walking = self.walk.is_some()
            || self
                .transport
                .as_ref()
                .is_some_and(|hop| hop.approach.is_some());
        if !walking {
            self.seen_fix = 0;
            return None;
        }
        if !(snapshot.ingame() && snapshot.attached()) {
            return None;
        }
        let (x, z, level) = snapshot.tile()?;
        let at = WorldTile { x, z, level };
        let tick = snapshot.tick();
        // A tile outside the packed range is not observed.
        let previous = std::mem::replace(&mut self.seen_fix, api::query::pack_fix(at).unwrap_or(0));
        let seen_tick = std::mem::replace(&mut self.seen_tick, tick);
        if previous == 0 {
            return None;
        }
        let from = api::query::unpack_fix(previous);
        let elapsed = tick.wrapping_sub(seen_tick);
        // A wrapped (negative) elapsed count is a restarted tick clock, not
        // time that passed.
        if elapsed >= u32::MAX / 2 || !api::query::is_teleport(from, at, elapsed) {
            return None;
        }
        api::host_log!(
            Category::NavTrace,
            Level::Debug,
            "follow relocated tick={tick} from={from:?} at={at:?} elapsed_ticks={elapsed}"
        );
        if let Some(hop) = &self.walk {
            fire_leg(options, &hop.leg(), LegPhase::Failed);
        } else if let Some(hop) = &self.transport {
            fire_leg(options, &hop.leg, LegPhase::Failed);
        }
        Some(TravelOutcome::Relocated { from, at })
    }

    /// One walk-hop step: send an armed (unsent) hop, or settle the sent
    /// one against the `arrived` arm and the hop budget. A still-watching
    /// settle ends the call; a matched mid-leg hop click-aheads the next
    /// walk on this same poll so the player does not stop on the hop tile.
    pub(super) fn poll_walk<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions,
    ) -> Poll {
        let mut hop = self.walk.take().expect("walk hop present");
        let here = here(snapshot);
        let last_allowed = max_walk_index(&hop, options.route_index_limit);
        if !hop.sent {
            return self.send_walk_hop(d, snapshot, options, hop, here);
        }
        if options.route_index_limit.is_some()
            && last_allowed.is_none_or(|last_allowed| hop.aim_index > last_allowed)
        {
            hop.sent = false;
            hop.ticks_waited = TickCount::sent_at(snapshot.tick());
            return self.send_walk_hop(d, snapshot, options, hop, here);
        }
        // Last tile of the walk is the dest: exact stand. Mid-hops
        // click-ahead at Chebyshev 2 (at least `close_enough`) so the
        // next walk goes out while the player is still moving.
        const CLICK_AHEAD: i32 = 2;
        let at_limit = options.route_index_limit.is_some() && last_allowed == Some(hop.aim_index);
        let last = hop.aim_index + 1 >= hop.tiles().len() || at_limit;
        let radius = if last {
            0
        } else {
            self.close_enough.max(CLICK_AHEAD)
        };
        let arms = [("arrived", arrived(hop.aim, radius))];
        if api::hostlog::debug_enabled() {
            api::host_log!(Category::NavTrace, Level::Debug,
                "walk tick={} here={here:?} aim={:?} radius={radius} ticks_waited={} budget_ticks={} sent_tile={:?} actor={:?} map_flag={:?}",
                snapshot.tick(), hop.aim, hop.ticks_waited.get(), hop.budget_ticks, hop.sent_tile,
                snapshot.local_player().map(|p| (p.player.actor.moving, p.player.actor.running, p.player.actor.in_combat, &p.player.actor.target)),
                snapshot.map_flag()
            );
        }
        let mut settle = Settle::new(
            SettleOptions {
                arms: &arms,
                // The run enforces the per-hop budget; the settle only
                // reports a disconnect (an arm read alone never lapses).
                budget_ticks: u32::MAX,
                budget_ms: None,
            },
            ReadContext::new(snapshot),
        );
        match settle.poll(ReadContext::new(snapshot)) {
            Some(Outcome::Matched { .. }) => {
                // The hop completed: the leg is done exactly when the aim
                if hop.aim_index + 1 >= hop.tiles().len() {
                    fire_leg(options, &hop.leg(), LegPhase::Done);
                    self.leg_index += 1;
                    return Poll::LegDone;
                }
                if at_limit {
                    self.walk = Some(hop);
                    return Poll::Watching;
                }
                // Mid-leg click-ahead: send the next hop on this poll.
                hop.cursor = hop.aim_index + 1;
                hop.sent = false;
                hop.ticks_waited = TickCount::sent_at(snapshot.tick());
                self.send_walk_hop(d, snapshot, options, hop, here)
            }
            // A disconnect ends the watch; the hop was effectively dropped.
            Some(Outcome::Expired { .. }) => {
                self.note_walk_stall_idle(&mut hop, snapshot, here);
                self.log_walk_stall(&hop, snapshot, here, HopFailure::Dropped);
                fire_leg(options, &hop.leg(), LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Stalled {
                    at: here,
                    aiming: hop.aim,
                    why: HopFailure::Dropped,
                    tries: hop.tries.max(1),
                    last_refusal: None,
                })
            }
            // `poll` never produces `Refused` (only `Interactions` does);
            // keep watching defensively.
            Some(Outcome::Refused { .. }) => {
                self.walk = Some(hop);
                Poll::Watching
            }
            None => {
                let counted = hop.ticks_waited.get();
                let spent = hop.ticks_waited.observe(snapshot.tick());
                let moved = hop.stall_idle_at.is_some_and(|last| last != here);
                let moving_budget = moving_budget_ticks(hop.budget_ticks);
                if spent != counted && spent > hop.budget_ticks && (!moved || spent > moving_budget)
                {
                    let why = if hop.sent_tile == Some(here) {
                        HopFailure::Dropped
                    } else {
                        HopFailure::Expired
                    };
                    self.note_walk_stall_idle(&mut hop, snapshot, here);
                    self.log_walk_stall(&hop, snapshot, here, why);
                    fire_leg(options, &hop.leg(), LegPhase::Failed);
                    Poll::Terminal(TravelOutcome::Stalled {
                        at: here,
                        aiming: hop.aim,
                        why,
                        tries: hop.tries.max(1),
                        last_refusal: None,
                    })
                } else if self.should_recover_stalled_walk(&hop, snapshot, here) {
                    self.recover_stalled_walk(d, snapshot, options, hop, here)
                } else {
                    self.note_walk_stall_idle(&mut hop, snapshot, here);
                    self.walk = Some(hop);
                    Poll::Watching
                }
            }
        }
    }

    /// Called only when the hop terminates, never during its idle window.
    fn log_walk_stall(
        &self,
        hop: &WalkHop,
        snapshot: &GameSnapshot,
        end: WorldTile,
        why: HopFailure,
    ) {
        api::host_log!(
            Category::NavEvent,
            Level::Info,
            "walk-stall why={why:?} sent={} start={:?} end={end:?} aim={:?} first_send_tick={} last_send_tick={} tries={} waited_ticks={} budget_ticks={} idle_ticks={} last_scene_rebuild_tick={:?} run_energy={} run_mode={} last_server_movement_tick={:?} closed_leaf={:?}",
            hop.tries > 0,
            hop.start_tile,
            hop.aim,
            hop.first_sent_tick,
            hop.sent_tick,
            hop.tries,
            hop.ticks_waited.get(),
            hop.budget_ticks,
            hop.stall_idle_ticks,
            snapshot.last_scene_rebuild_tick(),
            snapshot.runenergy(),
            ReadContext::new(snapshot).varp(173) != 0,
            snapshot.last_server_movement_tick(),
            hop.closed_leaf,
        );
    }

    /// True after enough *distinct* game ticks at the latest observed
    /// tile while the walk is not live. Progress away from `sent_tile` still
    /// qualifies once the player stops; that tile is only for Dropped/Expired.
    ///
    /// A walk is live while the client actor is `moving` *and* the map flag
    /// is still set: the client keeps the flag until the player reaches it,
    /// and the engine clears it with `UnsetMapFlag` when it drops the click
    /// (`MoveClickHandler.ts` `if (player.delayed)`). `moving` alone is not
    /// a live walk: the client drains its route queue in its own animation
    /// cycles, which can lag the server by several tiles, so after a dropped
    /// click (right after the Al Kharid toll gate's `p_teleport` and
    /// `p_delay(0)`, `border_gate.rs2`) it stays true for tens of ticks with
    /// no flag. The observed tile alone is not a stop either: a slow client
    /// can show one tile for many ticks while the server walks the player,
    /// and a re-send from that stale tile made a live walk back-track.
    pub(super) fn should_recover_stalled_walk(
        &self,
        hop: &WalkHop,
        snapshot: &GameSnapshot,
        here: WorldTile,
    ) -> bool {
        if hop.sent_tile.is_none() || walk_is_live(snapshot) {
            return false;
        }
        let idle = if hop.stall_idle_at != Some(here) {
            // First observation at this tile after movement (or start).
            1
        } else {
            match hop.stall_idle_last_tick {
                Some(t) if t == snapshot.tick() => hop.stall_idle_ticks,
                _ => hop.stall_idle_ticks.saturating_add(1),
            }
        };
        idle >= WALK_STALL_RECOVER_IDLE_TICKS
    }

    /// Advance or clear the stalled-walk idle counter. Only distinct
    /// snapshot ticks count; a live walk or a tile change resets the window.
    /// Partial-hop progress can recover once movement stops.
    pub(super) fn note_walk_stall_idle(
        &self,
        hop: &mut WalkHop,
        snapshot: &GameSnapshot,
        here: WorldTile,
    ) {
        if hop.sent_tile.is_none() || walk_is_live(snapshot) {
            hop.stall_idle_ticks = 0;
            hop.stall_idle_last_tick = Some(snapshot.tick());
            hop.stall_idle_at = Some(here);
            return;
        }
        if hop.stall_idle_at != Some(here) {
            hop.stall_idle_at = Some(here);
            hop.stall_idle_ticks = 0;
            hop.stall_idle_last_tick = None;
        }
        let tick = snapshot.tick();
        if hop.stall_idle_last_tick == Some(tick) {
            return;
        }
        hop.stall_idle_last_tick = Some(tick);
        hop.stall_idle_ticks = hop.stall_idle_ticks.saturating_add(1);
    }

    /// Reissue the same aim without resetting `ticks_waited`, consuming
    /// another `max_hops` slot, or re-picking aim. Another delay or queued
    /// modal can block a recovery too, so start a fresh idle window while
    /// retaining the original finite hop budget.
    pub(super) fn recover_stalled_walk<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions<'_>,
        mut hop: WalkHop,
        here: WorldTile,
    ) -> Poll {
        let aim = hop.aim;
        let before = d.packet_commit_count();
        if !self.walk_packet_budget.allows(snapshot.tick(), before) {
            self.walk = Some(hop);
            return Poll::Watching;
        }
        let result = {
            let mut ix = Interactions::new(snapshot, d);
            ix.walk(aim)
        };
        self.walk_packet_budget
            .record(snapshot.tick(), before, d.packet_commit_count());
        report_walk(options, snapshot, here, aim, &result);
        match result {
            SendResult::Sent { .. } => {
                hop.sent = true;
                hop.sent_tick = snapshot.tick();
                hop.sent_tile = Some(here);
                hop.tries = hop.tries.max(1) + 1;
                hop.stall_idle_ticks = 0;
                hop.stall_idle_last_tick = Some(snapshot.tick());
                hop.stall_idle_at = Some(here);
                // Keep ticks_waited: recovery is not a fresh hop budget.
                self.walk = Some(hop);
                Poll::Watching
            }
            SendResult::Refused {
                reason:
                    SendReason::OffScene | SendReason::Unreachable | SendReason::SceneUnavailable,
                ..
            } => {
                // Wait another idle window before trying an unavailable
                // scene again; the original tick budget still bounds the hop.
                hop.stall_idle_ticks = 0;
                hop.stall_idle_last_tick = Some(snapshot.tick());
                hop.stall_idle_at = Some(here);
                self.walk = Some(hop);
                Poll::Watching
            }
            SendResult::Refused { reason, .. } => {
                fire_leg(options, &hop.leg(), LegPhase::Failed);
                Poll::Terminal(TravelOutcome::Refused { at: here, reason })
            }
        }
    }

    /// Frozen `'blocked'` (`WalkExecutor.ts:990–991, 1039–1040, 1092–1094`):
    /// credit one distinct tick while the client refuses the click onto the
    /// route's last tile `end` one step away and no walk of this follow was
    /// accepted (frozen `clicks === 0`); `true` once the frozen stall window
    /// ran out. Any other refusal restarts the window.
    fn end_blocked(
        &self,
        end: Option<WorldTile>,
        here: WorldTile,
        tick: u32,
        refused: &mut (u32, Option<u32>),
    ) -> bool {
        let adjacent = self.hops == 0
            && self.pending_leg.is_none()
            && self.legs.remaining_is_empty()
            && end.is_some_and(|end| {
                end != here
                    && end.level == here.level
                    && (end.x - here.x).abs().max((end.z - here.z).abs()) <= 1
            });
        if !adjacent {
            *refused = (0, None);
            return false;
        }
        // One tick per `PLAYER_INFO` packet since the last credit.
        let credit = refused
            .1
            .map_or(1, |last| TickCount::credit_since(last, tick));
        *refused = (refused.0.saturating_add(credit), Some(tick));
        refused.0 >= END_BLOCKED_STALL_TICKS
    }

    /// A swing door can move its open leaf onto the packed approach stand.
    /// That stand is no longer required: the next door leg already walks
    /// through an observed open door without sending its Close operation.
    fn open_door_occupies_walk_end(
        &self,
        snapshot: &GameSnapshot,
        end: WorldTile,
        here: WorldTile,
    ) -> bool {
        if end.level != here.level || cheb(end, here) > 1 {
            return false;
        }
        let matches = |edge: EdgeFactsRef<'_>| {
            let owned = edge.to_owned();
            edge.kind() == TransportKind::Door
                && edge.takeoff().is_none()
                && find_door_loc(snapshot, &owned)
                    .is_some_and(|loc| loc.id != edge.loc_id() && loc.tile == end)
                && SceneQuery::new(snapshot.scene(), Some(here))
                    .can_reach(edge.to(), &api::query::SceneReachOptions::default())
        };
        let plan_matches = |plan: &RoutePlanLease, index| match plan_retained_leg(plan, index) {
            Some(nav_planner::router::CompactRouteLeg::Transport(step)) => step
                .source()
                .is_some_and(|edge| matches(EdgeFactsRef::Compact(edge))),
            _ => false,
        };
        if let Some(leg) = &self.pending_leg {
            return match leg {
                FollowLeg::Legacy(Leg::Transport { edge }) => matches(EdgeFactsRef::Owned(edge)),
                FollowLeg::Legacy(Leg::Walk { .. } | Leg::Operate { .. }) => false,
                FollowLeg::Plan { plan, index } => plan_matches(plan, *index),
            };
        }
        match &self.legs {
            RouteLegSource::Legacy(legs) => match legs.front() {
                Some(Leg::Transport { edge }) => matches(EdgeFactsRef::Owned(edge)),
                _ => false,
            },
            RouteLegSource::Plan { plan, next_leg, .. } => plan_matches(plan, *next_leg),
        }
    }

    pub(super) fn send_walk_hop<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        options: &mut TravelOptions,
        mut hop: WalkHop,
        here: WorldTile,
    ) -> Poll {
        // A preceding transport may land directly on this walk's final
        // tile (cellar shifts can land one tile off their packed `to`).
        // Complete only on full endpoint equality, including level: an
        // intermediate/clipped self-aim still has route left to follow.
        if hop.tiles().last().copied() == Some(here) {
            fire_leg(options, &hop.leg(), LegPhase::Done);
            self.leg_index += 1;
            return Poll::LegDone;
        }
        let last_allowed = max_walk_index(&hop, options.route_index_limit);
        if last_allowed.is_none_or(|last_allowed| {
            last_allowed < hop.cursor
                || (options.route_index_limit.is_some() && hop.tiles()[last_allowed] == here)
        }) {
            // A route-safety hold is intentional, not a refused walk.
            hop.ticks_waited = TickCount::sent_at(snapshot.tick());
            self.walk = Some(hop);
            return Poll::Watching;
        }
        // Refusals happen before a packet is sent, but must not leave the
        // route armed forever. Reuse the configured hop allowance (60 game
        // ticks by default); accepted movement gets its own planned budget.
        // Basis: a map-rebuild refusal (`SceneUnavailable`) ends when the
        // client has its map squares. In the revision-289 live receipt of
        // CLIENT-PIN-F09FFBB (review-opus, pass 2) each of 8 rebuilds during a
        // walk showed the refusing scene state on one sampled tick, so 60 is
        // about 60 times that. `OffScene` and `Unreachable` refusals have no
        // engine timer (another player can keep a door closed): any finite
        // bound for them is policy, not content.
        if hop.ticks_waited.observe(snapshot.tick()) >= self.budget {
            self.log_walk_stall(&hop, snapshot, here, HopFailure::Dropped);
            fire_leg(options, &hop.leg(), LegPhase::Failed);
            return Poll::Terminal(TravelOutcome::Stalled {
                at: here,
                aiming: hop.aim,
                why: HopFailure::Dropped,
                tries: hop.tries,
                last_refusal: hop.closed_leaf.map(|(loc_id, tile)| {
                    TransportRefusal::DoorLeafCloseDidNotClear { loc_id, tile }
                }),
            });
        }
        if self.hops >= self.max_hops {
            fire_leg(options, &hop.leg(), LegPhase::Failed);
            return Poll::Terminal(TravelOutcome::GaveUp {
                at: here,
                hops: self.hops,
            });
        }
        let end = last_allowed.map(|index| hop.tiles()[index]);
        let mut refused = (hop.end_refused_ticks, hop.end_refused_last_tick);
        let tiles = hop.tiles();
        let here_index = player_path_index(tiles, here, hop.cursor);
        let here_i = here_index.unwrap_or(hop.cursor);
        let (mut aim, mut idx) = pick_aim_in_scene(
            tiles,
            here_index,
            hop.cursor,
            snapshot.scene(),
            last_allowed.expect("available walk cap"),
        );
        loop {
            if aim == here {
                (hop.end_refused_ticks, hop.end_refused_last_tick) = refused;
                self.walk = Some(hop);
                return Poll::Watching;
            }
            let before = d.packet_commit_count();
            if !self.walk_packet_budget.allows(snapshot.tick(), before) {
                (hop.end_refused_ticks, hop.end_refused_last_tick) = refused;
                self.walk = Some(hop);
                return Poll::Watching;
            }
            let result = {
                let mut ix = Interactions::new(snapshot, d);
                ix.walk(aim)
            };
            self.walk_packet_budget
                .record(snapshot.tick(), before, d.packet_commit_count());
            report_walk(options, snapshot, here, aim, &result);
            match result {
                SendResult::Sent { .. } => {
                    // Walk speed consumes one route step per game tick:
                    // engine/src/engine/entity/PathingEntity.ts:144-149.
                    // Click-ahead can put the player behind the cursor. Count
                    // those remaining steps from the player's actual route tile.
                    let planned_start = here_index
                        .or_else(|| tiles.iter().position(|tile| *tile == here))
                        .unwrap_or(here_i);
                    let planned_steps = idx.saturating_sub(planned_start);
                    hop.budget_ticks = self
                        .budget
                        .max(u32::try_from(planned_steps).unwrap_or(u32::MAX));
                    self.hops += 1;
                    hop.aim = aim;
                    hop.aim_index = idx;
                    hop.sent = true;
                    hop.send_refusal = None;
                    hop.closed_leaf = None;
                    hop.sent_tick = snapshot.tick();
                    hop.start_tile = here;
                    hop.first_sent_tick = snapshot.tick();
                    hop.ticks_waited = TickCount::sent_at(snapshot.tick());
                    hop.sent_tile = Some(here);
                    hop.stall_idle_ticks = 0;
                    hop.stall_idle_last_tick = Some(snapshot.tick());
                    hop.stall_idle_at = Some(here);
                    self.walk = Some(hop);
                    return Poll::Watching;
                }
                SendResult::Refused {
                    reason: SendReason::Unreachable,
                    ..
                } if end == Some(aim) && self.open_door_occupies_walk_end(snapshot, aim, here) => {
                    fire_leg(options, &hop.leg(), LegPhase::Done);
                    self.leg_index += 1;
                    return Poll::LegDone;
                }
                SendResult::Refused {
                    reason: SendReason::Unreachable,
                    ..
                } if self.end_blocked(end, here, snapshot.tick(), &mut refused) => {
                    // Frozen `'blocked'`: as close as the live scene allows.
                    fire_leg(options, &hop.leg(), LegPhase::Failed);
                    return Poll::Terminal(TravelOutcome::Stalled {
                        at: here,
                        aiming: aim,
                        why: HopFailure::EndBlocked,
                        tries: hop.tries,
                        last_refusal: hop.closed_leaf.map(|(loc_id, tile)| {
                            TransportRefusal::DoorLeafCloseDidNotClear { loc_id, tile }
                        }),
                    });
                }
                SendResult::Refused {
                    reason: SendReason::OffScene | SendReason::Unreachable,
                    ..
                } if idx > here_i + 1 => {
                    // Far hop left the scene or the local route died:
                    // walk the index back (the v1 traveller retried the
                    // tile after `here`). Click-ahead can outrun rebuild.
                    idx -= 1;
                    aim = tiles[idx];
                }
                SendResult::Refused {
                    reason:
                        reason @ (SendReason::OffScene
                        | SendReason::Unreachable
                        | SendReason::SceneUnavailable),
                    ..
                } => {
                    if reason == SendReason::Unreachable {
                        if let Err(reason) = close_blocking_door_step(
                            d,
                            snapshot,
                            here,
                            aim,
                            &mut hop.closed_leaf,
                            options,
                        ) {
                            fire_leg(options, &hop.leg(), LegPhase::Failed);
                            return Poll::Terminal(TravelOutcome::Refused { at: here, reason });
                        }
                    }
                    // Rebuild (`scene_state != 2`) refuses the walk before
                    // a packet goes out — wait, do not fail the follow.
                    (hop.end_refused_ticks, hop.end_refused_last_tick) = refused;
                    hop.aim = aim;
                    hop.aim_index = idx;
                    hop.send_refusal = Some(reason);
                    self.walk = Some(hop);
                    return Poll::Watching;
                }
                SendResult::Refused { reason, .. } => {
                    fire_leg(options, &hop.leg(), LegPhase::Failed);
                    return Poll::Terminal(TravelOutcome::Refused { at: here, reason });
                }
            }
        }
    }
}
