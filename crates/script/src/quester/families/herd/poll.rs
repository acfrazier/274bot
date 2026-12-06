//! The herd run's poll: each observed tick tracks the pinned NPC, settles the Prod in flight, and
//! submits the next stand walk or Prod.
use super::super::super::compile::{StepContext, StepOutcome, StepRun};
use super::super::reach;
use super::geometry::{distance, push_tile, stand, walk_length, PushOccupants};
use super::prod::{Push, PushArgs, PushOutcome};
use super::progress::DistanceProgress;
use super::run::{RetryDetail, Run};
use super::walk::{StandArgs, StandWalk};
use super::*;
use crate::native::NativeActions;
use crate::quester::npc_pin::NpcSighting;
use std::num::NonZeroU64;
use std::task::Poll;

/// The tick at which a goal Prod was submitted, when it is a goal Prod.
fn goal_submit_tick(push: &Push) -> Option<u64> {
    push.goal_signal.then_some(push.submitted)
}

type Outcome = Poll<Result<StepOutcome, ActionError>>;

impl Run {
    /// Tracks the NPC observed this tick and drives the approach or the Prod.
    fn poll_with_npcs(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        snapshot: &api::snapshot::SnapshotView<'_>,
        here: WorldTile,
        npcs: &[api::snapshot::NpcView],
    ) -> Outcome {
        let now = cx.tick.cx.evidence().tick;
        let selected = match self.pin {
            Some(pin) => npcs
                .iter()
                .find(|npc| npc.index == pin.index() && pin.admits(npc)),
            None => reach::choose_npc(
                &cx.tick.cx,
                self.plan.id,
                Some(&self.plan.op),
                reach::Area::new(Some(self.plan.anchor), self.plan.radius),
                &reach::Avoid::default(),
            )
            .any(),
        };
        let Some(npc) = selected else {
            return self.lost_npc(cx, now);
        };
        let tile = npc.network;
        let Some(pin) = self.follow_pin(npc) else {
            return Poll::Pending;
        };
        self.pin = Some(pin);
        self.observe_motion(tile);
        self.timer.observe(npc.overhead_text.as_deref(), now);
        if let Some(ended) = self.track_recovery(cx, tile) {
            return ended;
        }
        if let Some(ended) = self.track_push(cx, here, tile) {
            return ended;
        }
        self.approach(cx, snapshot, here, tile, pin)
    }

    /// The pinned NPC is not observed: a goal Prod waits for its delayed signal, and a lost pin
    /// ends the attempt.
    fn lost_npc(&mut self, cx: &mut StepContext<'_, '_>, now: u64) -> Outcome {
        let goal_submitted = self
            .pushed
            .as_ref()
            .and_then(|push| push.inspect(goal_submit_tick))
            .flatten();
        if let Some(submitted) = goal_submitted {
            // The gate script teleports, deletes and replaces the sheep
            // before its delayed message (diseased_sheep.rs2:90-100).
            if now.saturating_sub(submitted) < GOAL_SIGNAL_TICKS {
                return Poll::Pending;
            }
            return self.finish(
                cx,
                Err(ActionError::Failed(
                    "herd goal Prod lost its NPC without the delayed content signal".into(),
                )),
            );
        }
        if self.pin.is_some() {
            return self.finish(
                cx,
                Err(ActionError::Failed(
                    "herd pinned NPC was lost or changed".into(),
                )),
            );
        }
        Poll::Pending
    }

    /// The pin that follows this observation: the same NPC, or a new sighting of it.
    fn follow_pin(&mut self, npc: &api::snapshot::NpcView) -> Option<NpcSighting> {
        match self.pin {
            Some(mut pin) => {
                pin.follow(npc);
                Some(pin)
            }
            None => NpcSighting::of(npc),
        }
    }

    /// The distance, recovery and run-off checks of this tick. `Some` ends the poll.
    fn track_recovery(&mut self, cx: &mut StepContext<'_, '_>, tile: WorldTile) -> Option<Outcome> {
        let now = cx.tick.cx.evidence().tick;
        if let Some(ended) = self.observe_distance(cx, tile) {
            return Some(ended);
        }
        if self
            .recovery
            .as_ref()
            .is_some_and(|recovery| now.saturating_sub(recovery.started) >= RECOVERY_TICKS)
        {
            let error = self.retry_error();
            return Some(self.finish(cx, Err(error)));
        }
        if let Some(ended) = self.ensure_run_off(cx) {
            return Some(ended);
        }
        if self.cadence_late(now) && self.recovery.is_none() {
            self.recover(now, RetryDetail::Cadence);
        }
        None
    }

    /// Distance progress for this tick: a regressed window ends the attempt when it follows another
    /// loss. `Some` ends the poll.
    fn observe_distance(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        tile: WorldTile,
    ) -> Option<Outcome> {
        let now = cx.tick.cx.evidence().tick;
        let to_goal = distance(&self.plan.boxes, tile)?;
        let (window, previous) = self
            .progress
            .get_or_insert_with(|| DistanceProgress::new(to_goal, now))
            .observe(to_goal, now)?;
        let detail = RetryDetail::Regression(window);
        if let Some(previous) = previous {
            return Some(self.finish(
                cx,
                Err(ActionError::Failed(
                    format!("{detail}; previous losing window: {previous}").into(),
                )),
            ));
        }
        // This recovery lasts through the next complete distance window,
        // not the separate 25-tick approach-failure budget. This rule
        // also decides an escaped timer return: the home wait below
        // suspends the 25-tick bound until the NPC stops.
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-regression-recovery tick={now} detail={detail}",
        );
        None
    }

    /// The run-off a Prod needs, once per run-mode change. `Some` ends the poll.
    fn ensure_run_off(&mut self, cx: &mut StepContext<'_, '_>) -> Option<Outcome> {
        if self.run_on.is_some() && self.run_toggle.is_none() {
            return None;
        }
        match self.run_off(cx) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(self.finish(cx, Err(error))),
            Poll::Ready(Ok(())) => None,
        }
    }

    /// The Prod that settles this tick: a move, a still Prod, or a failure. `Some` ends the poll.
    fn settle_push(&mut self, cx: &mut StepContext<'_, '_>, tile: WorldTile) -> Option<Outcome> {
        let now = cx.tick.cx.evidence().tick;
        let push = self.pushed.as_ref()?;
        let polled = cx.tick.actions.poll(push, &mut cx.tick.cx);
        match polled {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(self.finish(cx, Err(error))),
            Poll::Ready(Ok(PushOutcome::Moved)) => {
                self.pushed = None;
                self.completed_push = true;
                self.recovery = None;
                self.still_prods = 0;
                None
            }
            Poll::Ready(Ok(PushOutcome::Still { push_tile, refused })) => {
                self.pushed = None;
                self.still_prods += 1;
                self.recover(
                    now,
                    RetryDetail::Still {
                        accepted: self.still_prods,
                        npc: tile,
                        push: push_tile,
                        refused,
                    },
                );
                if self.still_prods >= MAX_STILL_PRODS {
                    let error = self.retry_error();
                    return Some(self.finish(cx, Err(error)));
                }
                None
            }
        }
    }

    /// The Prod budget is spent: a pending recovery reports its own failure first.
    fn push_budget_spent(&mut self, cx: &mut StepContext<'_, '_>) -> Outcome {
        if self.recovery.is_some() {
            let error = self.retry_error();
            return self.finish(cx, Err(error));
        }
        self.end_attempt(cx, "herd exceeded its push budget")
    }

    /// The Prod-side checks of this tick: the settle of the Prod in flight, then the budget, then
    /// the home wait. `Some` ends the poll.
    fn track_push(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        tile: WorldTile,
    ) -> Option<Outcome> {
        if let Some(ended) = self.settle_push(cx, tile) {
            return Some(ended);
        }
        if self.prods >= self.plan.max_prods {
            return Some(self.push_budget_spent(cx));
        }
        self.home_walk(cx, here, tile)
    }

    /// The timer-return wait: the NPC walking home is followed until it stops, and a walk that
    /// outlasts its bound starts the wait again. `Some` ends the poll.
    fn home_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        tile: WorldTile,
    ) -> Option<Outcome> {
        let now = cx.tick.cx.evidence().tick;
        if let Some(wait) = self.home_wait {
            if self.npc_stepped && now < wait.until.get() {
                return Some(self.follow(cx, here, tile, now));
            }
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-home-wait-end tick={now} waited_ticks={} bound_ticks={} stopped={} npc={tile:?} player={here:?}",
                now - wait.started(),
                wait.bound,
                !self.npc_stepped,
            );
            self.home_wait = None;
            if self.npc_stepped {
                // The walk outlasted the bound from its first tile. Bound the
                // rest of it from the tile it reached; R2-1 and max_ticks end
                // the pass if the NPC keeps walking.
                self.start_home_wait(tile, now);
                return Some(self.follow(cx, here, tile, now));
            }
            // Approach afresh from the observed tiles.
            self.walk = None;
            None
        } else if self.npc_homeward {
            self.walk = None;
            self.start_home_wait(tile, now);
            Some(self.follow(cx, here, tile, now))
        } else {
            None
        }
    }

    /// The approach to the cardinal stand that pushes the NPC, and the Prod once that stand is
    /// reached.
    fn approach(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        snapshot: &api::snapshot::SnapshotView<'_>,
        here: WorldTile,
        tile: WorldTile,
        pin: NpcSighting,
    ) -> Outcome {
        let now = cx.tick.cx.evidence().tick;
        let Some(view) =
            crate::reach_rules::flood::live(snapshot.reach().map(|r| r.value), Some(here))
        else {
            return Poll::Pending;
        };
        let Some(current_stand) = stand(&self.plan.boxes, tile, here, view, Some(*snapshot)) else {
            self.walk = None;
            if let Some(at) = stand(&self.plan.boxes, tile, here, view, None) {
                let push = push_tile(tile, at);
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-push-occupied tick={now} npc={tile:?} push={push:?} occupants={:?}",
                    PushOccupants {
                        snapshot: *snapshot,
                        tile: push
                    },
                );
                self.recover(now, RetryDetail::Occupied(push));
            }
            return Poll::Pending;
        };
        if here == current_stand {
            if self.arrived_walk_failed(cx, here) {
                return Poll::Pending;
            }
        } else {
            return self.walk_to_stand(cx, view, here, current_stand, tile);
        }
        self.submit_prod(cx, here, tile, pin)
    }

    /// A stand walk that failed while already on its stand spends one Prod attempt. `true` when it
    /// did, and the walk is dropped either way.
    fn arrived_walk_failed(&mut self, cx: &mut StepContext<'_, '_>, here: WorldTile) -> bool {
        let now = cx.tick.cx.evidence().tick;
        if let Some(walk) = &self.walk {
            if walk.inspect(|walk| walk.target == here) == Some(true) {
                if let Poll::Ready(Err(error)) = cx.tick.actions.poll(walk, &mut cx.tick.cx) {
                    self.walk = None;
                    self.prods += 1;
                    self.recover(now, RetryDetail::Walk(error));
                    return true;
                }
            }
        }
        self.walk = None;
        false
    }

    /// Walks one step at a time to the stand, then waits for the Prod's timer slot.
    fn walk_to_stand(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        view: &api::query::ReachQueryView,
        here: WorldTile,
        target: WorldTile,
        tile: WorldTile,
    ) -> Outcome {
        let now = cx.tick.cx.evidence().tick;
        if let Some(walk) = &self.walk {
            match cx.tick.actions.poll(walk, &mut cx.tick.cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => {
                    self.walk = None;
                    self.prods += 1;
                    self.recover(now, RetryDetail::Walk(error));
                    return Poll::Pending;
                }
                Poll::Ready(Ok(())) => self.walk = None,
            }
        }
        let Some(steps) = walk_length(view, here, target) else {
            return Poll::Pending;
        };
        let goal_signal = self.signal_armed && distance(&self.plan.boxes, tile) == Some(0);
        // Do not defer the gate Prod to a new timer cycle.
        if steps == 1 && !goal_signal && self.timer.pace_stand(now) {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-stand-phase-wait tick={now} next_timer_tick={:?}",
                self.timer.next_timer(now),
            );
            return Poll::Pending;
        }
        match crate::native::defer_budget(cx.tick.actions.begin::<StandWalk>(
            StandArgs {
                from: here,
                target,
                steps,
            },
            &mut cx.tick.cx,
        )) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(walk)) => {
                self.walk = Some(walk);
                Poll::Pending
            }
        }
    }

    /// Submits the Prod from the stand, unless the timer says to hold it for its slot.
    fn submit_prod(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        tile: WorldTile,
        pin: NpcSighting,
    ) -> Outcome {
        let now = cx.tick.cx.evidence().tick;
        let goal_signal = self.signal_armed && distance(&self.plan.boxes, tile) == Some(0);
        let moved_on_submit = self.player_moved;
        if !goal_signal && self.timer.wait_for_prod(now, moved_on_submit) {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-prod-phase-wait tick={now} moved_on_submit={moved_on_submit} next_timer_tick={:?}",
                self.timer.next_timer(now),
            );
            return Poll::Pending;
        }
        match crate::native::defer_budget(cx.tick.actions.begin::<Push>(
            PushArgs {
                plan: Arc::clone(&self.plan),
                pin,
                from: tile,
                push_tile: push_tile(tile, here),
                goal_signal,
                moved_on_submit,
            },
            &mut cx.tick.cx,
        )) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(push)) => {
                self.pushed = Some(push);
                self.timer.prod_script = NonZeroU64::new(now + prod_script_lag(moved_on_submit));
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-prod-gap tick={now} ticks={:?}",
                    self.last_prod.map(|last| now.saturating_sub(last)),
                );
                self.prods += 1;
                self.last_prod = Some(now);
                Poll::Pending
            }
        }
    }
}

impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let now = cx.tick.cx.evidence().tick;
        if self.polled && self.last_tick == now {
            return Poll::Pending;
        }
        let previous_poll = self.polled.then_some(self.last_tick);
        self.last_tick = now;
        self.polled = true;
        if self.terminal.is_some() {
            return self.poll_finish(cx);
        }
        if self.signal(cx) || (self.at_goal(cx) && !self.signal_armed) {
            return self.finish(cx, Ok(()));
        }
        if now.saturating_sub(self.started) >= u64::from(self.plan.max_ticks) {
            return self.end_attempt(cx, "herd exceeded its observed tick budget");
        }
        let snapshot = cx.tick.cx.snapshot();
        let here = snapshot.local_player().map(|p| p.value.player.network);
        self.observe_player(here, now, previous_poll);
        match (here, snapshot.npcs()) {
            (Some(here), Some(npcs)) => self.poll_with_npcs(cx, &snapshot, here, npcs.value),
            _ => Poll::Pending,
        }
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.walk = None;
        self.pushed = None;
        self.run_toggle = None;
        self.policy = None;
    }

    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        Some(("Herding NPC", &self.plan.name))
    }
}
