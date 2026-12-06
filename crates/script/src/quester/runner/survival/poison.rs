//! Poison retreat and stand: the walk out of a poisoned or danger area, and the
//! stand that holds the player still until the poison clears.
use super::*;
use crate::native::ActionError;
use crate::quester::poison_stop::InDanger;
use crate::quester::select::sequence_for_stage;
use std::task::Poll;

impl Quester {
    pub(in crate::quester::runner) fn danger_sides(
        &self,
        tick: &NativeTick<'_>,
    ) -> (Option<api::WorldTile>, Option<bool>, Option<bool>) {
        let (stage, walk) = self.danger_cross();
        let area = crate::quester::poison_stop::DangerArea {
            stage,
            step: walk.map_or(&[][..], |(_, cross)| cross),
        };
        let zones = tick.frame().compiled().nav.and_then(|nav| nav.zones());
        let here = tick.cx.snapshot().here().map(|here| here.value);
        let here_inside = here.and_then(|here| area.contains(zones, here));
        // A cancelled step keeps its zones in the episode's area, but its
        // target is no walk out any more.
        let target_inside = walk
            .filter(|_| self.running_step_plan().is_some())
            .and_then(|(target, _)| area.contains(zones, target));
        (here, here_inside, target_inside)
    }

    /// Whether `tile` is inside the current danger area.
    pub(in crate::quester::runner) fn danger_contains(
        &self,
        tick: &NativeTick<'_>,
        tile: api::WorldTile,
    ) -> Option<bool> {
        let (stage, walk) = self.danger_cross();
        crate::quester::poison_stop::DangerArea {
            stage,
            step: walk.map_or(&[][..], |(_, cross)| cross),
        }
        .contains(
            tick.frame().compiled().nav.and_then(|nav| nav.zones()),
            tile,
        )
    }

    /// The running step's plan.
    pub(in crate::quester::runner) fn running_step_plan(
        &self,
    ) -> Option<&dyn crate::quester::compile::StepPlan> {
        self.step
            .as_ref()
            .and(self.current_step())
            .map(|step| step.plan.as_ref())
    }

    /// The stage `cross` ids, and the walk step's target and `cross`: the
    /// D8 episode's own step once one began, else the running step.
    pub(in crate::quester::runner) fn danger_cross(
        &self,
    ) -> (
        &[Arc<str>],
        Option<crate::quester::poison_stop::WalkTarget<'_>>,
    ) {
        let stage = self
            .stage_sequence()
            .map_or(&[][..], |index| &self.path.sequences[index].cross[..]);
        let plan = match self.poison_stop.episode_step() {
            Some(step) => step,
            None => self.running_step_plan(),
        };
        (stage, plan.and_then(|plan| plan.walk_target()))
    }

    pub(in crate::quester::runner) fn stage_sequence(&self) -> Option<usize> {
        self.stage
            .as_ref()
            .and_then(|stage| sequence_for_stage(&self.path, &stage.0))
    }

    /// The identity of the current danger area (`poison_stop::Scope`).
    pub(in crate::quester::runner) fn danger_scope(&self) -> crate::quester::poison_stop::Scope {
        let (stage, walk) = self.danger_cross();
        crate::quester::poison_stop::DangerArea {
            stage,
            step: walk.map_or(&[][..], |(_, cross)| cross),
        }
        .scope(self.stage_sequence())
    }

    /// The last safe tile of this danger area, checked against its zones
    /// now.
    pub(in crate::quester::runner) fn valid_safe_tile(
        &self,
        tick: &NativeTick<'_>,
    ) -> Option<api::WorldTile> {
        let safe = self.poison_stop.safe_for(self.danger_scope())?;
        (self.danger_contains(tick, safe) == Some(false)).then_some(safe)
    }

    /// The D8 response to a survival need, or `None` when the need is not
    /// the D8 state or another owner handles it: a fight's combat machine
    /// owns its own no-food stop, and a bank transfer is interrupted first.
    pub(in crate::quester::runner) fn poison_stop_plan(
        &self,
        need: crate::survival::math::SurvivalNeed,
        tick: &NativeTick<'_>,
    ) -> Option<crate::quester::poison_stop::StopPlan> {
        let food = tick.cx.condition()?.food;
        if !crate::quester::poison_stop::stranded(need, &food)
            || self.survival_transfer_in_flight()
            || (self.step.is_some()
                && self
                    .current_step()
                    .is_some_and(|step| step.kind.as_ref() == "combat"))
        {
            return None;
        }
        let (here, here_inside, target_inside) = self.danger_sides(tick);
        let safe = self
            .valid_safe_tile(tick)
            .filter(|safe| Some(*safe) != here);
        Some(crate::quester::poison_stop::plan(
            here_inside,
            target_inside,
            safe,
        ))
    }

    pub(in crate::quester::runner) fn apply_poison_stop(
        &mut self,
        plan: crate::quester::poison_stop::StopPlan,
        need: crate::survival::math::SurvivalNeed,
        tick: &mut NativeTick<'_>,
    ) {
        use crate::quester::poison_stop::StopPlan;
        match plan {
            StopPlan::KeepWalking => {
                self.survival_deferred = true;
                let step = self.running_step_arc();
                if self.poison_stop.walk_out(step) {
                    tick.output.log(
                        api::hostlog::Level::Warn,
                        "quester poison stop: poisoned at low HP with no food and no antipoison; the current walk leaves the danger area, stopping outside it",
                    );
                }
            }
            StopPlan::Park => self.begin_stand(need, None, None, tick),
            StopPlan::ParkInDanger(why) => self.begin_stand(need, Some(why), None, tick),
            StopPlan::Retreat(safe) => self.begin_retreat(safe, need, tick),
        }
    }

    pub(in crate::quester::runner) fn running_step_arc(
        &self,
    ) -> Option<Arc<dyn crate::quester::compile::StepPlan>> {
        self.step
            .as_ref()
            .and(self.current_step())
            .map(|step| Arc::clone(&step.plan))
    }

    /// End host work and the server's queued movement: the stop's stand
    /// click follows (`poison_stop::StandStill`). The stop is reported only
    /// when the player is seen standing still.
    pub(in crate::quester::runner) fn begin_stand(
        &mut self,
        need: crate::survival::math::SurvivalNeed,
        expect: Option<crate::quester::poison_stop::InDanger>,
        failure: Option<Arc<str>>,
        tick: &mut NativeTick<'_>,
    ) {
        let step = self.running_step_arc();
        self.poison_stop.begin_episode(step);
        self.cancel_prayer_clear_for_survival(tick);
        self.cancel_work_for_survival(tick, true);
        self.poison_stop.stand(need, expect, failure);
        self.dirty = true;
        self.send_stand_click(tick);
    }

    /// Send the next stand click, or stop unconfirmed when the episode's
    /// click budget is spent.
    pub(in crate::quester::runner) fn send_stand_click(&mut self, tick: &mut NativeTick<'_>) {
        use crate::quester::poison_stop::{StandStill, Stopped, MAX_STAND_CLICKS};
        if self
            .poison_stop
            .standing_mut()
            .is_none_or(|standing| standing.handle.is_some())
        {
            return;
        }
        let here = tick.cx.snapshot().here().map(|here| here.value);
        if self.poison_stop.clicks() >= MAX_STAND_CLICKS {
            if let Some(standing) = self.poison_stop.end_standing() {
                self.park_for_survival(
                    standing.need,
                    Some(Stopped::unconfirmed(here, standing.failure.as_deref())),
                    tick,
                );
            }
            return;
        }
        // No tile: not in game. The click waits for the scene.
        let Some(here) = here else {
            return;
        };
        match tick.actions.begin::<StandStill>(here, &mut tick.cx) {
            Ok(handle) => {
                self.poison_stop.take_click();
                if let Some(standing) = self.poison_stop.standing_mut() {
                    standing.handle = Some(handle);
                }
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!(
                        "quester poison stop: stand click {}/{MAX_STAND_CLICKS} at {},{},{}",
                        self.poison_stop.clicks(),
                        here.x,
                        here.z,
                        here.level
                    ),
                );
            }
            // Another action is still live, or this tick's budget is spent.
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => {}
            Err(error) => {
                self.poison_stop.take_click();
                if let Some(standing) = self.poison_stop.standing_mut() {
                    standing.failure = Some(Arc::from(error.to_string()));
                }
            }
        }
    }

    /// Poll the stand-still, and watch a stop's tile: a tile change ends the
    /// stop's claim and the survival poll plans again.
    /// A player who moves off the stood tile after the stop is planned again.
    fn watch_stood_tile(&mut self, tick: &mut NativeTick<'_>, stood: api::WorldTile) {
        let here = tick.cx.snapshot().here().map(|here| here.value);
        if let Some(here) = here.filter(|here| *here != stood) {
            tick.output.log(
                api::hostlog::Level::Warn,
                &format!(
                    "quester poison stop: the player moved from {},{},{} to {},{},{} after the stop; planning again",
                    stood.x, stood.z, stood.level, here.x, here.z, here.level
                ),
            );
            self.survival.unpark(&tick.cx);
            self.poison_stop.replan();
            self.dirty = true;
        }
    }

    pub(in crate::quester::runner) fn poll_poison_stand(&mut self, tick: &mut NativeTick<'_>) {
        if let Some(stood) = self.poison_stop.watched_tile() {
            self.watch_stood_tile(tick, stood);
            return;
        }
        let result = {
            let Some(standing) = self.poison_stop.standing_mut() else {
                return;
            };
            match standing.handle.as_ref() {
                None => None,
                Some(handle) => match tick.actions.poll(handle, &mut tick.cx) {
                    Poll::Pending => return,
                    Poll::Ready(result) => Some(result),
                },
            }
        };
        match result {
            None => self.send_stand_click(tick),
            Some(Ok(tile)) => self.confirm_stand(tile, tick),
            Some(Err(error)) => {
                let detail = stand_failure_detail(error);
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!("quester poison stop: the stand-still was not seen ({detail})"),
                );
                if let Some(standing) = self.poison_stop.standing_mut() {
                    standing.handle = None;
                    standing.failure = Some(detail);
                }
                self.send_stand_click(tick);
            }
        }
    }

    /// The player stands still on `tile`. Judge that tile against the
    /// current zones before the stop claims safety.
    pub(in crate::quester::runner) fn confirm_stand(
        &mut self,
        tile: api::WorldTile,
        tick: &mut NativeTick<'_>,
    ) {
        use crate::quester::poison_stop::{InDanger, Stopped};
        let inside = self.danger_contains(tick, tile);
        let Some(standing) = self.poison_stop.end_standing() else {
            return;
        };
        let stopped = match (inside, standing.expect) {
            (Some(false), _) => Stopped::new(Some(tile), None, None),
            (None, _) => Stopped::new(Some(tile), Some(InDanger::AreaUnknown), None),
            (Some(true), Some(why)) => {
                Stopped::new(Some(tile), Some(why), standing.failure.as_deref())
            }
            (Some(true), None) => {
                // The walk out or the stand click ended inside the area:
                // the survival poll plans again from this tile.
                tick.output.log(
                    api::hostlog::Level::Warn,
                    &format!(
                        "quester poison stop: the player stood still at {},{},{} inside the danger area; planning again",
                        tile.x, tile.z, tile.level
                    ),
                );
                self.dirty = true;
                return;
            }
        };
        self.park_for_survival(standing.need, Some(stopped), tick);
    }

    /// Walk back to the last safe tile of this danger area.
    pub(in crate::quester::runner) fn begin_retreat(
        &mut self,
        safe: api::WorldTile,
        need: crate::survival::math::SurvivalNeed,
        tick: &mut NativeTick<'_>,
    ) {
        let step = self.running_step_arc();
        self.poison_stop.begin_episode(step);
        self.cancel_prayer_clear_for_survival(tick);
        self.cancel_work_for_survival(tick, true);
        self.poison_stop.start_retreat(safe, need);
        tick.output.log(
            api::hostlog::Level::Warn,
            &format!(
                "quester poison stop: poisoned at low HP with no food and no antipoison; walking out of the danger area to {},{},{}",
                safe.x, safe.z, safe.level
            ),
        );
        self.dirty = true;
        self.send_retreat_walk(tick);
    }

    /// Send the walk out from a fresh observation: the player may already
    /// be outside, and the target must still be this area's safe tile.
    pub(in crate::quester::runner) fn send_retreat_walk(&mut self, tick: &mut NativeTick<'_>) {
        use crate::quester::poison_stop::InDanger;
        let (here, here_inside, _) = self.danger_sides(tick);
        let target = self
            .valid_safe_tile(tick)
            .filter(|safe| Some(*safe) != here);
        let expect = match (here_inside, target) {
            (Some(false), _) => Some(None),
            (_, None) => Some(Some(InDanger::NoSafeTile)),
            (_, Some(_)) => None,
        };
        if let Some(expect) = expect {
            self.settle_retreat_in_safe(tick, expect);
            return;
        }
        let Some(target) = target else {
            return;
        };
        let cross: Box<[Arc<str>]> = {
            let (stage, walk) = self.danger_cross();
            let step = walk.map_or(&[][..], |(_, cross)| cross);
            stage.iter().chain(step).cloned().collect()
        };
        let mut request =
            crate::quester::families::reach::walk_request(target, 0, None, tick.cx.evidence());
        request.cross = cross;
        match tick
            .actions
            .begin::<crate::native::walk::Walk>(request, &mut tick.cx)
        {
            Ok(handle) => {
                if let Some(retreat) = self.poison_stop.retreat_mut() {
                    retreat.target = target;
                    retreat.handle = Some(handle);
                    retreat.retry.action_submitted();
                }
            }
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => {}
            Err(error) => self.fail_retreat_walk(tick, error),
        }
    }

    /// The retreat stands still when the player is out of danger, or the walk out
    /// is refused for good.
    fn settle_retreat_in_safe(&mut self, tick: &mut NativeTick<'_>, expect: Option<InDanger>) {
        if let Some(retreat) = self.poison_stop.end_retreat() {
            let expect = expect.map(|why| {
                if retreat.failure.is_some() {
                    InDanger::WalkOutFailed
                } else {
                    why
                }
            });
            self.begin_stand(retreat.need, expect, retreat.failure, tick);
        }
    }

    /// A walk out that failed for good ends the retreat and stands the player still.
    fn fail_retreat_walk(&mut self, tick: &mut NativeTick<'_>, error: ActionError) {
        if let Some(retreat) = self.poison_stop.end_retreat() {
            self.begin_stand(
                retreat.need,
                Some(InDanger::WalkOutFailed),
                Some(Arc::from(error.to_string())),
                tick,
            );
        }
    }

    /// Poll the D8 walk out with the shared bounded walk recovery
    /// (`native::WalkRetryState`): a retryable failure walks again from a
    /// fresh observation on a later tick; the last failure stays in the
    /// stop reason.
    pub(in crate::quester::runner) fn poll_poison_retreat(&mut self, tick: &mut NativeTick<'_>) {
        let now = tick.cx.evidence().tick;
        match self.poll_retreat_walk(tick) {
            RetreatPoll::Waiting => {}
            RetreatPoll::Walk => self.send_retreat_walk(tick),
            RetreatPoll::Settled(result) => self.settle_retreat(tick, result, now),
        }
    }

    /// Polls the retreat's walk out in flight: still waiting, a walk to send, or
    /// the walk's result.
    fn poll_retreat_walk(&mut self, tick: &mut NativeTick<'_>) -> RetreatPoll {
        let now = tick.cx.evidence().tick;
        let Some(retreat) = self.poison_stop.retreat_mut() else {
            return RetreatPoll::Waiting;
        };
        match retreat.handle.as_ref() {
            None if retreat.retry.waiting_for_next_tick(now) => RetreatPoll::Waiting,
            None => RetreatPoll::Walk,
            Some(handle) => match tick.actions.poll(handle, &mut tick.cx) {
                Poll::Pending => RetreatPoll::Waiting,
                Poll::Ready(result) => RetreatPoll::Settled(result),
            },
        }
    }

    /// Settles a finished walk out: the stand-still judges where the player is,
    /// or the failure stands the player still with its reason.
    fn settle_retreat(
        &mut self,
        tick: &mut NativeTick<'_>,
        result: Result<crate::native::WalkReceipt, ActionError>,
        now: u64,
    ) {
        let Some(failure) = self.retreat_failure(tick, result, now) else {
            return;
        };
        let Some(retreat) = self.poison_stop.end_retreat() else {
            return;
        };
        match failure {
            // Arrival: the stand-still judges the tile the player stands on.
            None => self.begin_stand(retreat.need, None, retreat.failure, tick),
            Some(detail) => self.begin_stand(
                retreat.need,
                Some(crate::quester::poison_stop::InDanger::WalkOutFailed),
                Some(detail),
                tick,
            ),
        }
    }

    /// The failure a walk out ended with: `None` for arrival, `Some(None)` for a
    /// walk to retry on a later tick, `Some(Some(reason))` for a failure. `None`
    /// when the walk ended without a failure to settle (replanned or retried).
    fn retreat_failure(
        &mut self,
        tick: &mut NativeTick<'_>,
        result: Result<crate::native::WalkReceipt, ActionError>,
        now: u64,
    ) -> Option<Option<Arc<str>>> {
        use crate::native::WalkEnd;
        match result {
            Ok(receipt) if receipt.end == WalkEnd::Arrived => Some(None),
            Ok(receipt) if matches!(receipt.end, WalkEnd::UserInput | WalkEnd::Cancelled) => {
                self.replan_retreat();
                None
            }
            Err(ActionError::UserInput | ActionError::Cancelled) => {
                // The operator took the walk over: the next survival poll
                // plans again.
                self.replan_retreat();
                None
            }
            Ok(receipt) => {
                let detail = receipt.failure_detail_or_fallback();
                if self.retry_retreat_walk(tick, &receipt, &detail, now) {
                    return None;
                }
                Some(Some(detail))
            }
            Err(error) => Some(Some(Arc::from(error.to_string()))),
        }
    }

    /// The operator took the retreat over: the next survival poll plans again.
    fn replan_retreat(&mut self) {
        self.poison_stop.replan();
        self.dirty = true;
    }

    /// A failed walk out walks again on a later tick while its retry budget
    /// lasts. `true` when it will retry.
    fn retry_retreat_walk(
        &mut self,
        tick: &mut NativeTick<'_>,
        receipt: &crate::native::WalkReceipt,
        detail: &Arc<str>,
        now: u64,
    ) -> bool {
        let Some(retreat) = self.poison_stop.retreat_mut() else {
            return false;
        };
        retreat.handle = None;
        if !retreat.retry.observe_failure(receipt, now) {
            return false;
        }
        let attempt = retreat.retry.retry_attempt_number();
        retreat.failure = Some(Arc::clone(detail));
        tick.output.log(
            api::hostlog::Level::Info,
            &format!(
                "quester poison stop: the walk out failed ({detail}); attempt {attempt}/{}",
                crate::native::QUEST_WALK_MAX_ATTEMPTS
            ),
        );
        true
    }
}

/// What one poll of the retreat's walk out found.
enum RetreatPoll {
    Waiting,
    Walk,
    Settled(Result<crate::native::WalkReceipt, ActionError>),
}

/// The detail of a stand-still that was not seen.
fn stand_failure_detail(error: ActionError) -> Arc<str> {
    match error {
        ActionError::Failed(detail) => detail,
        other => Arc::from(other.to_string()),
    }
}
