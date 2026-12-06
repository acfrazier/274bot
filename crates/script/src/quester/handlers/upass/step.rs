//! The step state machine of the Underground Pass grid: the hop between
//! lanes, the fall into a pit and the climb out.
use super::*;

// ---------------------------------------------------------------------------
// The step.

pub(super) struct Plan {
    pub(super) arrival: WorldTile,
    pub(super) hand_holds_id: i32,
}

impl StepPlan for Plan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let kept = cx.tick.cx.retained().quester().upass_grid.kept();
        if let Some(kept) = kept {
            upass_store::Loaded::Kept {
                columns: kept.memory.confirmed(),
                traps: kept.memory.traps(),
                unsaved: kept.store.unsaved(),
            }
            .log(cx.tick.state.map_or("", |state| state.account().account()));
        }
        Ok(Box::new(Run::new(self.arrival, self.hand_holds_id, kept)))
    }
}


#[derive(Clone, Copy)]
pub(super) enum After {
    /// Start the unproven part of this probe.
    Probe(Probe),
    /// The far side is reached.
    Finish,
    /// Read position and memory again.
    Decide,
}

#[derive(Clone, Copy)]
pub(super) enum Phase {
    /// Read the account's saved route, then decide.
    Load,
    /// Read the position and memory, choose what to do next.
    Decide,
    /// Walk proven tiles: one corner at a time, the last with `last_radius`,
    /// then `after`.
    Spine {
        route: Route,
        next: u8,
        last_radius: u16,
        after: After,
    },
    /// Walk the unproven tiles of a probe (`probe` is `None` for a retreat
    /// from an unproven tile that no proven route leaves).
    Explore {
        tiles: [Pt; 2],
        len: u8,
        next: u8,
        probe: Option<Probe>,
    },
    /// Stand on the probe tile until the timer would have fired.
    Observe { probe: Probe, until: u64 },
    /// The trap line came; wait for the pit teleport.
    Fallen { deadline: u64 },
    /// In the pit: one click on the hand holds per attempt, until the
    /// teleport back.
    Climb {
        pit_seen: u64,
        attempts: u8,
        click: Click,
    },
}

/// Where the current climb click is.
#[derive(Clone, Copy)]
pub(super) enum Click {
    /// None sent in this attempt.
    Ready,
    /// Emitted; the host has not settled it.
    Sent,
    /// The host sent it; wait for the teleport until this tick.
    Accepted { until: u64 },
}

impl Phase {
    pub(super) fn climb(pit_seen: u64) -> Self {
        Phase::Climb {
            pit_seen,
            attempts: 0,
            click: Click::Ready,
        }
    }
}

mod climb;
use self::climb::{ClimbClick, ClimbClickArgs};
mod hop;
use self::hop::Hop;

pub(super) struct Run {
    arrival: WorldTile,
    hand_holds_id: i32,
    phase: Phase,
    hop: Hop,
    /// The climb click's machine while one is in flight.
    click: Option<ActionHandle<ClimbClick>>,
    /// Chat sequence before the unproven part began; the trap line is newer.
    chat_mark: i32,
    stats_wait: u8,
    /// What this account's route is known to be (saved by `store`, and kept
    /// in the run's retained cell by [`Run::keep`]).
    memory: GridMemory,
    store: RouteStore,
    /// The step's end, held until its last write settled: the result, and the
    /// tick the wait began.
    hold: Option<(Result<(), ActionError>, u64)>,
}



pub(super) fn failed(detail: impl Into<String>) -> ActionError {
    ActionError::Failed(Arc::from(detail.into()))
}

impl Run {
    /// A step that reads the account's route before it decides anything, or
    /// takes the run's route and saved-route state `kept` when an earlier step
    /// of the run read it.
    pub(super) fn new(arrival: WorldTile, hand_holds_id: i32, kept: Option<RunRoute>) -> Self {
        let (memory, store, phase) = match kept {
            Some(RunRoute { memory, mut store }) => {
                store.resume();
                (memory, store, Phase::Decide)
            }
            None => (GridMemory::default(), RouteStore::loading(), Phase::Load),
        };
        Self {
            arrival,
            hand_holds_id,
            phase,
            hop: Hop::default(),
            click: None,
            chat_mark: 0,
            stats_wait: 0,
            memory,
            store,
            hold: None,
        }
    }

    /// Keep `memory` and save it, when it differs from what is kept.
    pub(super) fn learn(&mut self, memory: GridMemory) {
        if self.memory.to_payload() != memory.to_payload() {
            self.store.changed();
        }
        self.memory = memory;
    }

    pub(super) fn done(cx: &StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: None,
        }))
    }

    /// The trap's own signals: its first line, or the player in the pit.
    pub(super) fn trap_signal(&self, cx: &StepContext<'_, '_>, here: WorldTile) -> bool {
        in_pit(here) || reach::saw_game_message(&cx.tick.cx, self.chat_mark, TRAP_MESSAGE)
    }

    /// Current Hitpoints, `Pending` until the stats row is observed.
    pub(super) fn hitpoints(&mut self, cx: &StepContext<'_, '_>) -> Result<Option<i32>, ActionError> {
        let mut row = None;
        if let Some(stats) = cx.tick.cx.snapshot().stats() {
            for stat in stats.value.iter() {
                if stat.index == HITPOINTS && stat.used {
                    row = Some(stat.effective);
                    break;
                }
            }
        }
        if row.is_some() {
            self.stats_wait = 0;
            return Ok(row);
        }
        self.stats_wait += 1;
        if self.stats_wait > STATS_TICKS {
            return Err(failed(
                "Underground Pass grid: Hitpoints were not observed, so a trap's 15 damage cannot be ruled out",
            ));
        }
        Ok(None)
    }

    /// Start the unproven part of `probe` (or a retreat when `probe` is None).
    pub(super) fn begin_explore(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        tiles: [Pt; 2],
        len: usize,
        probe: Option<Probe>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let memory = self.memory;
        if memory.traps() >= MAX_TRAPS {
            return Poll::Ready(Err(failed(format!(
                "Underground Pass grid: {} traps taken and the route is still unknown; a fixed route needs at most {MAX_TRAPS}",
                memory.traps()
            ))));
        }
        let hitpoints = match self.hitpoints(cx) {
            Ok(Some(hitpoints)) => hitpoints,
            Ok(None) => return Poll::Pending,
            Err(error) => return Poll::Ready(Err(error)),
        };
        if !survives_trap(hitpoints) {
            return Poll::Ready(Err(failed(format!(
                "Underground Pass grid: {hitpoints} Hitpoints would not survive a trap's {TRAP_DAMAGE} damage; {} traps so far",
                memory.traps()
            ))));
        }
        self.chat_mark = reach::last_chat_seq(&cx.tick.cx);
        self.phase = Phase::Explore {
            tiles,
            len: len as u8,
            next: 0,
            probe,
        };
        Poll::Pending
    }

    pub(super) fn decide(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        tick: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if in_pit(here) {
            self.phase = Phase::climb(tick);
            return Poll::Pending;
        }
        if here.x < AREA_X.0 && reach::within(here, self.arrival, ARRIVAL_RADIUS) {
            return Self::done(cx);
        }
        if !in_window(here) {
            return self.approach_window(here);
        }
        self.plan_window(cx, here)
    }

    /// Outside the window: west of it the grid is behind the player, anywhere
    /// else the entrance is the way in. Neither crosses the area.
    fn approach_window(&mut self, here: WorldTile) -> Poll<Result<StepOutcome, ActionError>> {
        let mut route = Route::empty();
        if here.level == 0 && here.x < WIN_X.0 {
            route.push(pt(self.arrival.x, self.arrival.z));
            return self.start_spine(route, After::Finish, 0);
        }
        route.push(pt(ENTRY.x, ENTRY.z));
        self.start_spine(route, After::Decide, 0)
    }

    /// Inside the window: follow the learned route, or probe the next lane.
    fn plan_window(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let mut memory = self.memory;
        let here_xz = (here.x, here.z);
        match memory.next() {
            Next::Inconsistent => {
                api::host_log!(
                    api::hostlog::Category::ScriptTrace,
                    api::hostlog::Level::Info,
                    "quester upass grid: every allowed lane trapped; the stored route is stale, learning again ({} traps so far)",
                    memory.traps()
                );
                memory.clear_route();
                self.learn(memory);
                Poll::Pending
            }
            Next::Known => {
                let arrival = (self.arrival.x, self.arrival.z);
                let route = safe_route(&memory, here_xz, arrival);
                self.spine_or_retreat(cx, here, route, After::Finish)
            }
            Next::Probe(probe) => {
                let launch = launch_tile(&memory, probe);
                let route = safe_route(&memory, here_xz, launch);
                self.spine_or_retreat(cx, here, route, After::Probe(probe))
            }
        }
    }

    /// Walks the proven route, or retreats when no proven route leaves here.
    fn spine_or_retreat(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        route: Option<Route>,
        after: After,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match route {
            Some(route) => self.start_spine(route, after, 0),
            None => self.retreat(cx, here),
        }
    }

    /// From a tile no proven route leaves, step east along the row to the
    /// entrance side. A trap on the way only takes the player where the climb
    /// ends anyway, and counts; Hitpoints are checked first.
    pub(super) fn retreat(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.begin_explore(cx, [pt(LAUNCH_X[0], here.z), (0, 0)], 1, None)
    }

    pub(super) fn start_spine(
        &mut self,
        route: Route,
        after: After,
        last_radius: u16,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.hop.cancel();
        self.phase = Phase::Spine {
            route,
            next: 0,
            last_radius,
            after,
        };
        Poll::Pending
    }
}

impl Run {
    /// A trap fired: count it, learn from where it fired, wait for the pit.
    pub(super) fn fall(&mut self, here: WorldTile, tick: u64) -> Poll<Result<StepOutcome, ActionError>> {
        self.hop.cancel();
        let mut memory = self.memory;
        memory.count_trap();
        match self.phase {
            Phase::Explore {
                probe: Some(probe), ..
            }
            | Phase::Observe { probe, .. } => {
                memory.rule_out(probe);
                api::host_log!(
                    api::hostlog::Category::ScriptTrace,
                    api::hostlog::Level::Info,
                    "quester upass grid: trap in column {} lane {} (trap {})",
                    probe.col + 1,
                    probe.lane,
                    memory.traps()
                );
            }
            Phase::Explore { probe: None, .. } => {
                api::host_log!(
                    api::hostlog::Category::ScriptTrace,
                    api::hostlog::Level::Info,
                    "quester upass grid: trap while leaving an unproven tile (trap {})",
                    memory.traps()
                );
            }
            _ => {
                // A tile the route proved safe trapped: the stored route is
                // not this player's route any more.
                memory.clear_route();
                api::host_log!(
                    api::hostlog::Category::ScriptTrace,
                    api::hostlog::Level::Info,
                    "quester upass grid: trap on a tile the learned route proved safe; learning again (trap {})",
                    memory.traps()
                );
            }
        }
        self.learn(memory);
        self.phase = if in_pit(here) {
            Phase::climb(tick)
        } else {
            Phase::Fallen {
                deadline: tick + FALL_TICKS,
            }
        };
        Poll::Pending
    }

    pub(super) fn spine(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        route: Route,
        next: u8,
        last_radius: u16,
        after: After,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let corners = route.corners();
        if let Some(&point) = corners.get(usize::from(next)) {
            let radius = if usize::from(next) + 1 == corners.len() {
                last_radius
            } else {
                0
            };
            return match self.hop.poll(tile(point), radius, cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
                Poll::Ready(Ok(())) => {
                    self.phase = Phase::Spine {
                        route,
                        next: next + 1,
                        last_radius,
                        after,
                    };
                    Poll::Pending
                }
            };
        }
        match after {
            After::Finish => Self::done(cx),
            After::Decide => {
                self.phase = Phase::Decide;
                Poll::Pending
            }
            After::Probe(probe) => {
                let memory = self.memory;
                let (tiles, len) = explore_tiles(&memory, probe);
                self.begin_explore(cx, tiles, len, Some(probe))
            }
        }
    }

    pub(super) fn explore(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        tiles: [Pt; 2],
        len: u8,
        next: u8,
        probe: Option<Probe>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(&point) = tiles[..usize::from(len)].get(usize::from(next)) else {
            self.phase = Phase::Decide;
            return Poll::Pending;
        };
        match self.hop.poll(tile(point), 0, cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(())) => {
                let arrived = cx.tick.cx.evidence().tick;
                self.phase = match (next + 1 < len, probe) {
                    (true, _) => Phase::Explore {
                        tiles,
                        len,
                        next: next + 1,
                        probe,
                    },
                    (false, Some(probe)) => Phase::Observe {
                        probe,
                        until: arrived + OBSERVE_TICKS,
                    },
                    (false, None) => Phase::Decide,
                };
                Poll::Pending
            }
        }
    }

    pub(super) fn observe(
        &mut self,
        here: WorldTile,
        tick: u64,
        probe: Probe,
        until: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if tick < until {
            return Poll::Pending;
        }
        let probe_tile = WorldTile {
            x: PROBE_X[usize::from(probe.col)],
            z: lane_z(probe.lane),
            level: 0,
        };
        if here == probe_tile {
            let mut memory = self.memory;
            memory.confirm(probe);
            self.learn(memory);
            api::host_log!(
                api::hostlog::Category::ScriptTrace,
                api::hostlog::Level::Info,
                "quester upass grid: column {} is lane {} ({} traps so far)",
                probe.col + 1,
                probe.lane,
                memory.traps()
            );
        }
        self.phase = Phase::Decide;
        Poll::Pending
    }

    pub(super) fn climbing(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        tick: u64,
        pit_seen: u64,
        attempts: u8,
        click: Click,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if !in_pit(here) {
            if let Some(handle) = self.click.take() {
                cx.tick.actions.cancel(handle);
            }
            self.phase = Phase::Decide;
            return Poll::Pending;
        }
        if tick < pit_seen + POST_FALL_TICKS {
            return Poll::Pending;
        }
        match click {
            Click::Ready => self.climb_ready(cx, here, pit_seen, attempts),
            Click::Sent => self.climb_sent(cx, tick, pit_seen, attempts),
            Click::Accepted { until } => {
                if tick >= until {
                    self.phase = Phase::Climb {
                        pit_seen,
                        attempts,
                        click: Click::Ready,
                    };
                }
                Poll::Pending
            }
        }
    }

    /// Sends the next climb click on the hand hold under the player, within
    /// the attempt bound.
    fn climb_ready(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        pit_seen: u64,
        attempts: u8,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if attempts >= CLIMB_ATTEMPTS {
            return Poll::Ready(Err(failed(format!(
                "Underground Pass grid: {CLIMB_ATTEMPTS} climbs did not leave the pit"
            ))));
        }
        // The player stands on one of the four hand holds
        // (`0_37_149_27_23` plus 0 or 1 on x and z, `:94`).
        let args = ClimbClickArgs {
            x: here.x,
            z: here.z,
            level: here.level,
            id: self.hand_holds_id,
        };
        match cx.tick.actions.begin::<ClimbClick>(args, &mut cx.tick.cx) {
            Ok(handle) => {
                self.click = Some(handle);
                self.phase = Phase::Climb {
                    pit_seen,
                    attempts: attempts + 1,
                    click: Click::Sent,
                };
                Poll::Pending
            }
            // Another action or this tick's event allowance holds
            // the slot: try again next tick.
            Err(ActionError::Busy | ActionError::BudgetExhausted) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// Settles the climb click in flight on the host's receipt.
    fn climb_sent(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        tick: u64,
        pit_seen: u64,
        attempts: u8,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(handle) = self.click.as_ref() else {
            self.phase = Phase::Climb {
                pit_seen,
                attempts,
                click: Click::Ready,
            };
            return Poll::Pending;
        };
        match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(())) => {
                self.click = None;
                self.phase = Phase::Climb {
                    pit_seen,
                    attempts,
                    click: Click::Accepted {
                        until: tick + CLIMB_TICKS,
                    },
                };
                Poll::Pending
            }
            // The host dropped or refused the click (the scene may
            // still be loading after the fall): the same click is
            // tried again next tick, within the attempt bound.
            Poll::Ready(Err(ActionError::Failed(_))) => {
                self.click = None;
                self.phase = Phase::Climb {
                    pit_seen,
                    attempts,
                    click: Click::Ready,
                };
                Poll::Pending
            }
            Poll::Ready(Err(error)) => {
                self.click = None;
                Poll::Ready(Err(error))
            }
        }
    }
}


impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let result = self.step(cx);
        self.keep(cx);
        result
    }

    fn cancel(&mut self, actions: &mut NativeActions) {
        self.hop.cancel();
        if let Some(handle) = self.click.take() {
            actions.cancel(handle);
        }
    }
}

impl Run {
    /// Keep the route and its saved-route state in the run's retained cell, so
    /// that a step the runner builds again in this run (survival drops it)
    /// continues from them. Once per poll, and only when they changed; nothing
    /// is kept while the route is still being read.
    pub(super) fn keep(&self, cx: &mut StepContext<'_, '_>) {
        if self.store.is_loading() {
            return;
        }
        cx.tick.cx.retained().quester().upass_grid.keep(RunRoute {
            memory: self.memory,
            store: self.store,
        });
    }

    /// One poll of the step: the route's read and writes, then the crossing.
    pub(super) fn step(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let tick = cx.tick.cx.evidence().tick;
        if self.store.is_loading() {
            return self.finish_load(cx, tick);
        }
        self.store.pump(cx.tick.state, tick, &self.memory);
        if let Some(held) = self.hold.take() {
            return self.held_result(cx, tick, held);
        }
        let advanced = self.advance(cx, tick);
        // A route learned this tick is sent this tick.
        self.store.pump(cx.tick.state, tick, &self.memory);
        match advanced {
            Poll::Ready(result) if !self.store.settled() => {
                self.hold = Some((result.map(|_| ()), tick));
                Poll::Pending
            }
            other => other,
        }
    }

    /// The saved route has been read: the crossing starts from it.
    fn finish_load(&mut self, cx: &StepContext<'_, '_>, tick: u64) -> Poll<Result<StepOutcome, ActionError>> {
        let state = cx.tick.state;
        match self.store.load(state, tick) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok((memory, loaded))) => {
                loaded.log(state.map_or("", |state| state.account().account()));
                self.memory = memory;
                self.phase = Phase::Decide;
                Poll::Pending
            }
        }
    }

    /// A crossing that ended with its last write unsettled: its result waits
    /// for the write to settle, or for the confirm bound to pass.
    fn held_result(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        tick: u64,
        (result, since): (Result<(), ActionError>, u64),
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if !self.store.settled() {
            if tick < since + upass_store::CONFIRM_TICKS {
                self.hold = Some((result, since));
                return Poll::Pending;
            }
            cx.tick.output.log(
                api::hostlog::Level::Warn,
                &RouteStore::unconfirmed_line(cx.tick.state, tick - since),
            );
        }
        match result {
            Ok(()) => Self::done(cx),
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// One tick of the crossing itself.
    pub(super) fn advance(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        tick: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(here) = cx.tick.cx.snapshot().here().map(|observed| observed.value) else {
            return Poll::Pending;
        };
        let exposed = matches!(
            self.phase,
            Phase::Spine { .. } | Phase::Explore { .. } | Phase::Observe { .. }
        );
        if exposed && self.trap_signal(cx, here) {
            return self.fall(here, tick);
        }
        match self.phase {
            Phase::Load => Poll::Pending,
            Phase::Decide => {
                self.chat_mark = reach::last_chat_seq(&cx.tick.cx);
                self.decide(cx, here, tick)
            }
            Phase::Spine {
                route,
                next,
                last_radius,
                after,
            } => self.spine(cx, route, next, last_radius, after),
            Phase::Explore {
                tiles,
                len,
                next,
                probe,
            } => self.explore(cx, tiles, len, next, probe),
            Phase::Observe { probe, until } => self.observe(here, tick, probe, until),
            Phase::Fallen { deadline } => {
                if in_pit(here) {
                    self.phase = Phase::climb(tick);
                    Poll::Pending
                } else if tick >= deadline {
                    Poll::Ready(Err(failed(format!(
                        "Underground Pass grid: the trap line came but no fall to the pit followed within {FALL_TICKS} ticks"
                    ))))
                } else {
                    Poll::Pending
                }
            }
            Phase::Climb {
                pit_seen,
                attempts,
                click,
            } => self.climbing(cx, here, tick, pit_seen, attempts, click),
        }
    }
}


