//! Survival custody: cancellation, poison stand/retreat and parked-step reconciliation.

use super::*;

impl Quester {
    pub(super) fn capture_prayer_cleanup(&mut self) {
        let raised = self
            .step
            .as_ref()
            .map_or_else(RaisedPrayers::empty, |step| step.prayer_cleanup());
        self.prayer_cleanup_owned.merge(raised);
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
    }
    pub(super) fn guarded_survival_step(&self) -> bool {
        self.step.is_some()
            && self
                .current_step()
                .is_some_and(|step| matches!(step.kind.as_ref(), "walk" | "combat"))
    }

    pub(super) fn survival_report(&self) -> crate::survival::SurvivalReport {
        self.survival
            .report()
            .with_action(self.step.as_ref().and_then(|step| step.survival_action()))
    }

    fn survival_transfer_in_flight(&self) -> bool {
        self.step
            .as_ref()
            .is_some_and(|step| step.transfer_in_flight())
            || self.provisioner.transfer_in_flight()
    }

    fn interrupt_survival_transfer(&mut self, tick: &mut NativeTick<'_>) {
        if self.survival_interrupting {
            return;
        }
        if let Some(step) = &mut self.step {
            if step.transfer_in_flight() {
                step.interrupt_transfer(tick.actions);
                self.survival_interrupting = true;
                return;
            }
        }
        if self.provisioner.transfer_in_flight() {
            self.provisioner.interrupt_transfer(tick.actions);
            self.survival_interrupting = true;
        }
    }

    fn cancel_detached_work_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        let mut cancelled_read = self.journal.take().is_some();
        cancelled_read |= self.journal_drain.take().is_some();
        if let Some(mut reader) = self.custom_reader.take() {
            reader.cancel(tick.actions);
            cancelled_read = true;
        }
        self.custom_read_after = None;
        if cancelled_read {
            self.needs_read = true;
            self.read_after_kill = None;
        }
        if let Some(mut admission) = self.pair_admission.take() {
            admission.cancel(tick.actions);
            self.pair_admitted = false;
        }
        self.pair_admission_since = None;
        self.pair_begin_since = None;
        self.gang_reader.cancel();
    }

    /// Drop the Provisioner's runs for survival, keeping the prayers its
    /// acquisition run raised for the owned prayer cleanup.
    fn cancel_provisioner_for_survival(&mut self) {
        self.prayer_cleanup_owned
            .merge(self.provisioner.prayer_cleanup());
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.provisioner.cancel();
    }

    fn cancel_step_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        self.capture_prayer_cleanup();
        if let Some(mut step) = self.step.take() {
            step.cancel(tick.actions);
        }
        self.cancel_provisioner_for_survival();
        self.last_outcome = None;
        self.cancel_detached_work_for_survival(tick);
        self.advances = false;
        self.attempts = 0;
        self.settling = false;
        self.settle_deadline = Duration::ZERO;
        self.needs_read = true;
        self.progress = None;
        // Survival, not a restart: the step it cancels resumes at its own
        // ordered cursor once progress is read again (`adopt_progress`).
        self.survival_resume = true;
        self.parked_step = None;
        if self.waiting.take().is_some() {
            self.dirty = true;
        }
        self.clear_last_error();
        self.dirty = true;
    }

    fn cancel_prayer_clear_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        if let Some(handle) = self.clear_prayers.take() {
            tick.actions.cancel(handle);
        }
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
    }

    fn begin_survival_click(&mut self, mut args: OneOpArgs, tick: &mut NativeTick<'_>) {
        if !tick.cx.may_continue_this_tick() {
            self.survival_deferred = true;
            return;
        }
        if let Some(close) = OneOpArgs::close_modal_if_open(tick.cx.snapshot()) {
            args = close;
        }
        let kind = args.kind;
        match tick.actions.begin::<OneOp>(args, &mut tick.cx) {
            Ok(handle) => {
                if api::hostlog::enabled(api::hostlog::Category::ScriptTrace) {
                    if let Some(((kind, deadline), snapshot)) = handle
                        .inspect(OneOp::trace_state)
                        .zip(tick.frame().snapshot())
                    {
                        api::host_log!(
                            api::hostlog::Category::ScriptTrace,
                            api::hostlog::Level::Debug,
                            "quester survival op event=begin tick={} kind={kind:?} applied=pending deadline={deadline} player_info={}",
                            tick.cx.evidence().tick,
                            snapshot.gens().player_info
                        );
                    }
                }
                self.survival_action = Some(handle);
                self.survival_deferred = false;
                self.survival.record_sent(kind, &tick.cx);
                self.dirty = true;
            }
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => self.survival_deferred = true,
            Err(error) => {
                self.parked = true;
                self.record_failure(error);
                self.dirty = true;
            }
        }
    }

    /// Cancel the work a survival click or park replaces. A park also ends a
    /// settle wait and asks for a fresh read; it can outlast the deadline.
    fn cancel_work_for_survival(&mut self, tick: &mut NativeTick<'_>, park: bool) {
        if self.step.is_some() || park {
            self.cancel_step_for_survival(tick);
        } else if self.provisioner.has_run() {
            self.cancel_provisioner_for_survival();
            self.cancel_detached_work_for_survival(tick);
        } else {
            self.cancel_detached_work_for_survival(tick);
        }
    }

    pub(super) fn poll_survival(&mut self, tick: &mut NativeTick<'_>) {
        let before = self.survival.report();
        let was_parked = self.survival.parked().is_some();
        let (here, here_inside, _) = self.danger_sides(tick);
        if let (Some(here), Some(false)) = (here, here_inside) {
            let scope = self.danger_scope();
            self.poison_stop.record_safe(here, scope);
        }
        let want = self.survival.want(
            &tick.cx,
            crate::survival::step::Upkeep {
                eat_floor: 0,
                hazard: self.selected_hazard.hazard,
            },
        );
        self.warn_undeclared_hazard(tick);
        if was_parked && self.survival.parked().is_none() {
            // The un-park resumes like `Interrupt::Resume`: a fresh read, no
            // step.
            self.needs_read = true;
            self.park_page_ticks = 0;
            self.park_page_seen = false;
            if let Some(stopped) = self.poison_stop.end_stop() {
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!(
                        "quester poison stop ended: the poison can no longer kill; resuming ({})",
                        stopped.reason
                    ),
                );
                self.dirty = true;
            }
        }
        self.apply_survival_want(want, tick);
        if self.survival.report() != before {
            self.dirty = true;
        }
    }

    pub(super) fn apply_survival_want(
        &mut self,
        want: crate::survival::step::SurvivalWant,
        tick: &mut NativeTick<'_>,
    ) {
        if self.survival_action.is_none() {
            match want {
                crate::survival::step::SurvivalWant::Nothing => {
                    if self.poison_stop.need_gone() {
                        tick.output.log(
                            api::hostlog::Level::Info,
                            "quester poison stop ended before the stop: the poison can no longer kill; resuming",
                        );
                        self.needs_read = true;
                        self.dirty = true;
                    }
                    if !self.survival_interrupting {
                        self.survival_deferred = false;
                    }
                }
                crate::survival::step::SurvivalWant::Hold => self.survival_deferred = true,
                crate::survival::step::SurvivalWant::Click(args) => {
                    self.cancel_prayer_clear_for_survival(tick);
                    if self.guarded_survival_step() {
                        self.survival.defer();
                        self.survival_deferred = true;
                    } else if self.survival_transfer_in_flight() {
                        self.interrupt_survival_transfer(tick);
                        self.survival.defer();
                        self.survival_deferred = true;
                    } else {
                        self.cancel_work_for_survival(tick, false);
                        self.begin_survival_click(args, tick);
                    }
                }
                crate::survival::step::SurvivalWant::Need(_) if self.poison_stop.busy() => {}
                crate::survival::step::SurvivalWant::Need(need) => {
                    if let Some(plan) = self.poison_stop_plan(need, tick) {
                        self.apply_poison_stop(plan, need, tick);
                    } else if self.guarded_survival_step() {
                        self.survival_deferred = true;
                    } else if self.survival_transfer_in_flight() {
                        self.interrupt_survival_transfer(tick);
                        self.survival.defer();
                        self.survival_deferred = true;
                    } else {
                        self.park_for_survival(need, None, tick);
                    }
                }
            }
        }
    }

    /// Park on a survival need. A D8 poison stop also records where it
    /// stopped and logs the reason once.
    fn park_for_survival(
        &mut self,
        need: crate::survival::math::SurvivalNeed,
        stopped: Option<super::super::poison_stop::Stopped>,
        tick: &mut NativeTick<'_>,
    ) {
        self.cancel_prayer_clear_for_survival(tick);
        self.cancel_work_for_survival(tick, true);
        self.survival.park(need, &tick.cx);
        self.park_page_ticks = 0;
        self.park_page_seen = false;
        self.park_bound_hp = tick
            .cx
            .condition()
            .map_or(0, |condition| i32::from(condition.hp));
        self.log_hazard_park_bound("edge", tick);
        if let Some(stopped) = stopped {
            tick.output.log(
                api::hostlog::Level::Warn,
                &format!("quester poison stop: {}", stopped.reason),
            );
            self.poison_stop.stop(stopped);
            self.dirty = true;
        }
    }

    /// The player's tile, whether it is inside the stage's danger area, and
    /// whether the running walk step's target is (D8, `poison_stop`).
    fn danger_sides(
        &self,
        tick: &NativeTick<'_>,
    ) -> (Option<api::WorldTile>, Option<bool>, Option<bool>) {
        let (stage, walk) = self.danger_cross();
        let area = super::super::poison_stop::DangerArea {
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
    fn danger_contains(&self, tick: &NativeTick<'_>, tile: api::WorldTile) -> Option<bool> {
        let (stage, walk) = self.danger_cross();
        super::super::poison_stop::DangerArea {
            stage,
            step: walk.map_or(&[][..], |(_, cross)| cross),
        }
        .contains(
            tick.frame().compiled().nav.and_then(|nav| nav.zones()),
            tile,
        )
    }

    /// The running step's plan.
    fn running_step_plan(&self) -> Option<&dyn super::super::compile::StepPlan> {
        self.step
            .as_ref()
            .and(self.current_step())
            .map(|step| step.plan.as_ref())
    }

    /// The stage `cross` ids, and the walk step's target and `cross`: the
    /// D8 episode's own step once one began, else the running step.
    fn danger_cross(
        &self,
    ) -> (
        &[Arc<str>],
        Option<super::super::poison_stop::WalkTarget<'_>>,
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

    fn stage_sequence(&self) -> Option<usize> {
        self.stage
            .as_ref()
            .and_then(|stage| sequence_for_stage(&self.path, &stage.0))
    }

    /// The identity of the current danger area (`poison_stop::Scope`).
    fn danger_scope(&self) -> super::super::poison_stop::Scope {
        let (stage, walk) = self.danger_cross();
        super::super::poison_stop::DangerArea {
            stage,
            step: walk.map_or(&[][..], |(_, cross)| cross),
        }
        .scope(self.stage_sequence())
    }

    /// The last safe tile of this danger area, checked against its zones
    /// now.
    fn valid_safe_tile(&self, tick: &NativeTick<'_>) -> Option<api::WorldTile> {
        let safe = self.poison_stop.safe_for(self.danger_scope())?;
        (self.danger_contains(tick, safe) == Some(false)).then_some(safe)
    }

    /// The D8 response to a survival need, or `None` when the need is not
    /// the D8 state or another owner handles it: a fight's combat machine
    /// owns its own no-food stop, and a bank transfer is interrupted first.
    fn poison_stop_plan(
        &self,
        need: crate::survival::math::SurvivalNeed,
        tick: &NativeTick<'_>,
    ) -> Option<super::super::poison_stop::StopPlan> {
        let food = tick.cx.condition()?.food;
        if !super::super::poison_stop::stranded(need, &food)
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
        Some(super::super::poison_stop::plan(
            here_inside,
            target_inside,
            safe,
        ))
    }

    fn apply_poison_stop(
        &mut self,
        plan: super::super::poison_stop::StopPlan,
        need: crate::survival::math::SurvivalNeed,
        tick: &mut NativeTick<'_>,
    ) {
        use super::super::poison_stop::StopPlan;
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

    fn running_step_arc(&self) -> Option<Arc<dyn super::super::compile::StepPlan>> {
        self.step
            .as_ref()
            .and(self.current_step())
            .map(|step| Arc::clone(&step.plan))
    }

    /// End host work and the server's queued movement: the stop's stand
    /// click follows (`poison_stop::StandStill`). The stop is reported only
    /// when the player is seen standing still.
    fn begin_stand(
        &mut self,
        need: crate::survival::math::SurvivalNeed,
        expect: Option<super::super::poison_stop::InDanger>,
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
    fn send_stand_click(&mut self, tick: &mut NativeTick<'_>) {
        use super::super::poison_stop::{StandStill, Stopped, MAX_STAND_CLICKS};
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
    pub(super) fn poll_poison_stand(&mut self, tick: &mut NativeTick<'_>) {
        if let Some(stood) = self.poison_stop.watched_tile() {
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
                let detail = match error {
                    ActionError::Failed(detail) => detail,
                    other => Arc::from(other.to_string()),
                };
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
    fn confirm_stand(&mut self, tile: api::WorldTile, tick: &mut NativeTick<'_>) {
        use super::super::poison_stop::{InDanger, Stopped};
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
    fn begin_retreat(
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
    fn send_retreat_walk(&mut self, tick: &mut NativeTick<'_>) {
        use super::super::poison_stop::InDanger;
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
            super::super::families::reach::walk_request(target, 0, None, tick.cx.evidence());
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
            Err(error) => {
                if let Some(retreat) = self.poison_stop.end_retreat() {
                    self.begin_stand(
                        retreat.need,
                        Some(InDanger::WalkOutFailed),
                        Some(Arc::from(error.to_string())),
                        tick,
                    );
                }
            }
        }
    }

    /// Poll the D8 walk out with the shared bounded walk recovery
    /// (`native::WalkRetryState`): a retryable failure walks again from a
    /// fresh observation on a later tick; the last failure stays in the
    /// stop reason.
    pub(super) fn poll_poison_retreat(&mut self, tick: &mut NativeTick<'_>) {
        use super::super::poison_stop::InDanger;
        use crate::native::WalkEnd;
        let now = tick.cx.evidence().tick;
        let result = {
            let Some(retreat) = self.poison_stop.retreat_mut() else {
                return;
            };
            match retreat.handle.as_ref() {
                None if retreat.retry.waiting_for_next_tick(now) => return,
                None => None,
                Some(handle) => match tick.actions.poll(handle, &mut tick.cx) {
                    Poll::Pending => return,
                    Poll::Ready(result) => Some(result),
                },
            }
        };
        let Some(result) = result else {
            self.send_retreat_walk(tick);
            return;
        };
        let failure = match result {
            Ok(receipt) if receipt.end == WalkEnd::Arrived => None,
            Ok(receipt) if matches!(receipt.end, WalkEnd::UserInput | WalkEnd::Cancelled) => {
                self.poison_stop.replan();
                self.dirty = true;
                return;
            }
            Err(ActionError::UserInput | ActionError::Cancelled) => {
                // The operator took the walk over: the next survival poll
                // plans again.
                self.poison_stop.replan();
                self.dirty = true;
                return;
            }
            Ok(receipt) => {
                let detail = receipt.failure_detail_or_fallback();
                if let Some(retreat) = self.poison_stop.retreat_mut() {
                    retreat.handle = None;
                    if retreat.retry.observe_failure(&receipt, now) {
                        let attempt = retreat.retry.retry_attempt_number();
                        retreat.failure = Some(Arc::clone(&detail));
                        tick.output.log(
                            api::hostlog::Level::Info,
                            &format!(
                                "quester poison stop: the walk out failed ({detail}); attempt {attempt}/{}",
                                crate::native::QUEST_WALK_MAX_ATTEMPTS
                            ),
                        );
                        return;
                    }
                }
                Some(detail)
            }
            Err(error) => Some(Arc::from(error.to_string())),
        };
        let Some(retreat) = self.poison_stop.end_retreat() else {
            return;
        };
        match failure {
            // Arrival: the stand-still judges the tile the player stands on.
            None => self.begin_stand(retreat.need, None, retreat.failure, tick),
            Some(detail) => self.begin_stand(
                retreat.need,
                Some(InDanger::WalkOutFailed),
                Some(detail),
                tick,
            ),
        }
    }

    fn warn_undeclared_hazard(&mut self, tick: &mut NativeTick<'_>) {
        if self.selected_hazard.hazard.is_some()
            || self.selected_hazard.slot.is_none()
            || self.selected_hazard.handled
        {
            return;
        }
        let Some(hit) = self.survival.unattributed_hit(&tick.cx) else {
            return;
        };
        let Some(step) = self.current_step() else {
            return;
        };
        tick.output.log(
            api::hostlog::Level::Warn,
            &format!(
                "quester undeclared damage step={} hit={hit} hp={}",
                step.id.0,
                tick.cx.condition().map_or(0, |condition| condition.hp)
            ),
        );
        self.selected_hazard.handled = true;
    }

    fn log_hazard_park_bound(&self, cause: &'static str, tick: &mut NativeTick<'_>) {
        let Some(hazard) = self.selected_hazard.hazard else {
            return;
        };
        if !matches!(
            self.survival.parked(),
            Some(crate::survival::math::SurvivalNeed::Food { .. })
        ) || !self.survival.quiet_hazard_recovery(&tick.cx)
        {
            return;
        }
        let Some(condition) = tick.cx.condition().filter(|condition| condition.hp_known) else {
            return;
        };
        let hp = i32::from(condition.hp);
        let Some(release_hp) = hazard.release_hitpoints(hp, i32::from(condition.hp_max), 0) else {
            return;
        };
        let Some(step) = self.current_step() else {
            return;
        };
        // login.rs2:38 installs health_regen at 100 ticks. stat.rs2:59-60
        // heals one point. The final tick lets the poll observe the release.
        let bound_ticks = (release_hp - hp) * 100 + 1;
        tick.output.log(
            api::hostlog::Level::Info,
            &format!(
                "quester hazard park step={} cause={cause} anchor_tick={} hp={hp} release_hp={release_hp} bound_ticks={bound_ticks}",
                step.id.0,
                tick.cx.evidence().tick
            ),
        );
    }

    pub(super) fn reconcile_park_page(&mut self, tick: &mut NativeTick<'_>) {
        if self.survival.parked().is_none() || self.parked {
            return;
        }
        if let Some(condition) = tick.cx.condition().filter(|condition| condition.hp_known) {
            let hp = i32::from(condition.hp);
            if hp < self.park_bound_hp {
                self.park_bound_hp = hp;
                self.log_hazard_park_bound("hit", tick);
            }
        }
        let close = OneOpArgs::close_modal_if_open(tick.cx.snapshot());
        let page_open = close.is_some();
        if !page_open && self.park_page_seen {
            self.log_hazard_park_bound("close", tick);
        }
        if let Some(close) = close {
            self.park_page_ticks = self.park_page_ticks.saturating_add(1);
            if self.park_page_ticks > PARK_PAGE_LIMIT {
                self.parked = true;
                self.record_failure(ActionError::Blocked(Arc::from(
                    "survival park: the page did not close within 24 parked ticks",
                )));
                self.dirty = true;
            } else if self.survival_action.is_none() {
                self.begin_survival_click(close, tick);
            }
        }
        self.park_page_seen = page_open;
    }

    /// Poll the survival op. Returns true while it stays live, or when it
    /// failed and parked the runner, so the caller ends this tick. An op that
    /// settles or is not applied in this poll returns false: the survival
    /// poll after it decides this tick's next click or hold, and ordinary work
    /// takes the tick when survival wants nothing more.
    pub(super) fn poll_survival_action(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let Some(handle) = self.survival_action.as_ref() else {
            return false;
        };
        let trace = api::hostlog::enabled(api::hostlog::Category::ScriptTrace)
            .then(|| {
                let ((kind, deadline), snapshot) = handle
                    .inspect(OneOp::trace_state)
                    .zip(tick.frame().snapshot())?;
                Some((kind, deadline, snapshot.gens().player_info))
            })
            .flatten();
        let result = tick.actions.poll(handle, &mut tick.cx);
        if let (Some((kind, deadline, player_info)), Poll::Ready(result)) = (trace, &result) {
            api::host_log!(
                api::hostlog::Category::ScriptTrace,
                api::hostlog::Level::Debug,
                "quester survival op event=end tick={} kind={kind:?} applied={} deadline={deadline} player_info={}",
                tick.cx.evidence().tick,
                matches!(result, Ok(true)),
                player_info
            );
        }
        let applied = match result {
            Poll::Pending => {
                self.publish(tick.output);
                return true;
            }
            Poll::Ready(Ok(settled)) => settled,
            Poll::Ready(Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            )) => false,
            Poll::Ready(Err(error)) => {
                self.survival.record_settled(false, &tick.cx);
                self.survival_action = None;
                self.parked = true;
                self.record_failure(error);
                self.dirty = true;
                self.publish(tick.output);
                return true;
            }
        };
        // Anchor the click's delays on the frame that showed its effect
        // (`SurvivalStep::record_settled`).
        self.survival.record_settled(applied, &tick.cx);
        self.survival_action = None;
        self.survival_deferred = true;
        self.dirty = true;
        self.publish(tick.output);
        false
    }

    pub(super) fn finish_survival_transfer(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if !self.survival_interrupting || self.survival_transfer_in_flight() {
            return false;
        }
        self.survival_interrupting = false;
        if self.step.is_some() {
            self.cancel_step_for_survival(tick);
        } else if self.provisioner.has_run() {
            self.cancel_provisioner_for_survival();
            self.cancel_detached_work_for_survival(tick);
        }
        self.survival_deferred = true;
        true
    }
}
