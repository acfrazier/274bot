//! `Script` implementation for `Quester`.

use super::*;
use crate::combat::{begin_clear_owned_prayers, Hygiene};
use crate::native::death::death_cap_exceeded;
use crate::native::{ActionError, Interrupt, Script, ScriptFailure, StopReason};
use api::{DetectedRandom, RandomClaim};
use std::task::Poll;

impl Quester {
    /// A new run key: the step, progress and survival state start afresh, and
    /// the trace is sized for the new run.
    fn restart_run(&mut self, tick: &mut NativeTick<'_>) {
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: run key changed from {:?} to {:?}; dropping the step and progress",
            self.path.id.0,
            self.run,
            tick.cx.run()
        );
        self.run = tick.cx.run();
        // A new run starts a fresh trace: print the ending run's pending
        // repeat counts first, then give the current stage its own budget.
        // `stage` does not change here, so the stage hook will not run
        // again for it and this is the only place the new run is sized.
        self.trace.flush_repeats(tick.output);
        let units = self.stage_units();
        self.trace = RunTrace::default();
        self.trace.begin_stage(tick.output, units);
        self.watchdog = Watchdog::default();
        self.cancel_step(tick);
        self.survival = crate::survival::SurvivalStep::default();
        self.survival_action = None;
        self.poison_stop = super::super::poison_stop::PoisonStop::default();
        self.survival_deferred = false;
        self.survival_interrupting = false;
        self.selected_hazard.clear();
        self.park_page_ticks = 0;
        self.park_page_seen = false;
        self.pair_admission = None;
        self.pair_admission_since = None;
        self.waiting = None;
        self.pair_admitted = false;
        self.last_combat = None;
        self.read_after_kill = None;
        self.needs_read = true;
        self.progress = None;
        self.survival_resume = false;
        // The pin belongs to one login session.
        self.new_npc_scope(tick);
    }

    /// The player died: the step and progress are dropped, and the quest parks
    /// when the death cap is exceeded.
    fn record_death(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: the player died; dropping the step and progress (deaths so far {})",
            self.path.id.0,
            self.prior_deaths.saturating_add(self.deaths)
        );
        let exceeded = death_cap_exceeded(
            self.prior_deaths.saturating_add(self.deaths),
            self.max_deaths,
        );
        self.watchdog = Watchdog::default();
        self.cancel_step(tick);
        self.survival = crate::survival::SurvivalStep::default();
        self.survival_action = None;
        self.poison_stop = super::super::poison_stop::PoisonStop::default();
        self.survival_deferred = false;
        self.survival_interrupting = false;
        self.selected_hazard.clear();
        self.park_page_ticks = 0;
        self.park_page_seen = false;
        self.prayer_cleanup_owned = RaisedPrayers::empty();
        self.prayer_cleanup_pending = false;
        self.last_combat = None;
        self.deaths = self.deaths.saturating_add(1);
        tick.cx.retained().quester().deaths = self.prior_deaths.saturating_add(self.deaths);
        self.provisioner.reset(tick.actions);
        self.active_loadout = None;
        self.needs_read = true;
        self.progress = None;
        self.survival_resume = false;
        self.dirty = true;
        if exceeded {
            self.parked = true;
            self.set_last_error(
                QuesterFailureKind::MaxDeaths,
                Arc::from("maximum deaths exceeded; Stop/Start required"),
            );
            self.trace_parked(tick.output);
            self.emit_status(tick.output, NativePhase::Blocked);
            return Some(ScriptFlow::Blocked(self.blocked_failure()));
        }
        None
    }

    /// The tick inputs, the run change, the NPC pin, and the tick trace.
    fn prepare_tick(&mut self, tick: &mut NativeTick<'_>) {
        tick.cx.walk_prereq = self.path.prereq;
        tick.cx.protected_items = self
            .path
            .provisioning
            .food_reserves
            .as_ref()
            .map(Arc::clone);
        // The frame carries this Quester's NPC-pin scope, so the chooser
        // admits only a pin set in it. Scope changes inside the tick publish
        // the new scope themselves (`new_npc_scope`).
        tick.cx.quester_npc_scope = self.npc_scope;
        if tick.cx.run() != self.run {
            self.restart_run(tick);
        }
        // The pin follows its NPC, and is cleared when the NPC is gone or no
        // longer the same instance.
        let npcs = tick.cx.snapshot().npcs().map(|npcs| npcs.value);
        tick.cx
            .retained()
            .quester()
            .npc_pin
            .follow(self.npc_scope, npcs);
        self.trace_start(tick.output);
    }

    /// The ineligible, death and damage gates of a tick.
    fn gate_tick(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if !tick.cx.eligible {
            self.watchdog = Watchdog::default();
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        }
        if self.prayer_cleanup_pending && self.step.is_some() {
            self.cancel_step(tick);
            self.dirty = true;
        }
        if tick.cx.take_hold_teleport() {
            self.drop_step_for_teleport();
        }
        if self.anchor.is_none() {
            self.anchor = tick.cx.snapshot().here().map(|here| here.value);
        }
        let died = self.death.observe(tick.cx.snapshot());
        {
            let retained = tick.cx.retained().quester();
            retained.anchor = self.anchor;
            retained.death_seq = self.death.watermark();
        }
        if died {
            if let Some(flow) = self.record_death(tick) {
                return Some(flow);
            }
        }
        if !self.parked
            && crate::native::death::hitpoints_zero(
                tick.cx.snapshot().stats().map(|stats| stats.value),
            )
        {
            // Damage precedes the content's death message. Do not poll a live
            // dialogue/step into a combat failure while that message is owed.
            self.watchdog = Watchdog::default();
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        }
        None
    }

    /// The survival op and the survival checks of a tick.
    fn survival_turn(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        // Poll the survival op first: when it settles, the survival poll below
        // takes this tick's interaction event for the next click (tick 0 close,
        // tick 1 drink).
        let survival_op_live = self.poll_survival_action(tick);
        if !self.parked {
            // The walk out and stand-still run before the survival poll, so
            // that poll can end them when the need is gone.
            self.poll_poison_retreat(tick);
            self.poll_poison_stand(tick);
            self.poll_survival(tick);
            self.reconcile_park_page(tick);
            if self.poison_stop.busy() {
                self.publish(tick.output);
                return Some(ScriptFlow::Continue);
            }
        }
        if self.parked && self.survival.parked().is_some() {
            self.publish(tick.output);
            return Some(ScriptFlow::Blocked(self.blocked_failure()));
        }
        if survival_op_live || self.survival_action.is_some() {
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        }
        None
    }

    /// The prayer clear in flight, and the cancel that precedes it.
    fn clear_prayers_turn(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if self.prayer_cleanup_pending
            && self.step.is_some()
            && !self.survival_deferred
            && !self.survival_interrupting
        {
            self.cancel_step(tick);
            self.dirty = true;
        }
        if let Some(result) = self
            .clear_prayers
            .as_ref()
            .map(|handle| tick.actions.poll(handle, &mut tick.cx))
        {
            match result {
                Poll::Pending if !self.survival_interrupting => {
                    self.publish(tick.output);
                    return Some(ScriptFlow::Continue);
                }
                Poll::Pending => {}
                Poll::Ready(Ok(report)) => {
                    self.clear_prayers = None;
                    if report.timed_out != 0 {
                        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
                        self.parked = true;
                        self.record_failure(ActionError::Blocked(Arc::from(
                            "prayer cleanup timed out",
                        )));
                        self.publish(tick.output);
                        return Some(ScriptFlow::Blocked(self.blocked_failure()));
                    }
                    self.prayer_cleanup_owned = RaisedPrayers::empty();
                    self.prayer_cleanup_pending = false;
                }
                Poll::Ready(Err(
                    ActionError::Busy
                    | ActionError::Held
                    | ActionError::Stale
                    | ActionError::Cancelled
                    | ActionError::BudgetExhausted,
                )) => {
                    self.clear_prayers = None;
                    self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
                    self.publish(tick.output);
                    return Some(ScriptFlow::Continue);
                }
                Poll::Ready(Err(error)) => {
                    self.clear_prayers = None;
                    self.parked = true;
                    self.record_failure(error);
                    self.publish(tick.output);
                    return Some(ScriptFlow::Blocked(self.blocked_failure()));
                }
            }
        }
        None
    }

    /// Starts the owed prayer cleanup when the step is clear.
    fn prayer_cleanup_turn(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if self.prayer_cleanup_pending
            && self.step.is_none()
            && !self.settling
            && self.survival.parked().is_none()
            && !self.survival_deferred
            && !self.survival_interrupting
        {
            match begin_clear_owned_prayers(&self.selected, self.prayer_cleanup_owned, tick) {
                Hygiene::Clean => {
                    self.prayer_cleanup_owned = RaisedPrayers::empty();
                    self.prayer_cleanup_pending = false;
                }
                Hygiene::Started(handle) => {
                    self.clear_prayers = Some(handle);
                    self.publish(tick.output);
                    return Some(ScriptFlow::Continue);
                }
                Hygiene::Deferred => {
                    self.publish(tick.output);
                    return Some(ScriptFlow::Continue);
                }
                Hygiene::Failed(error) => {
                    self.parked = true;
                    self.record_failure(error);
                    self.publish(tick.output);
                    return Some(ScriptFlow::Blocked(self.blocked_failure()));
                }
            }
        }
        None
    }

    /// The parked and deferred states of a tick.
    fn park_turn(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if self.parked {
            self.publish(tick.output);
            return Some(ScriptFlow::Blocked(self.blocked_failure()));
        }
        if self.survival.parked().is_some() {
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        }
        if self.survival_deferred
            && self.step.is_none()
            && !self.provisioner.has_run()
            && !self.survival_interrupting
        {
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        }
        None
    }

    /// Advances the active step, then settles the survival transfer.
    fn finish_tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        let guarded_survival_step = self.survival_deferred && self.guarded_survival_step();
        let previous_cross = tick.cx.stage_cross.take();
        let previous_progress = tick.cx.stage_progress.take();
        let flow = self.advance(tick, 0);
        tick.cx.stage_cross = previous_cross;
        tick.cx.stage_progress = previous_progress;
        let flow = flow?;
        let transfer_boundary = self.finish_survival_transfer(tick);
        let guarded_step_finished = guarded_survival_step && self.step.is_none();
        if transfer_boundary || guarded_step_finished {
            self.survival_deferred = false;
            self.poll_survival(tick);
            if self.poll_survival_action(tick) {
                return Ok(ScriptFlow::Continue);
            }
            if self.survival.parked().is_some() || self.survival_deferred {
                self.publish(tick.output);
                return Ok(ScriptFlow::Continue);
            }
        }
        Ok(flow)
    }
    /// The operator resumed or a new session is ready: the step and progress
    /// restart from the top, unless a survival park is kept.
    fn resume_interrupt(&mut self, event: &Interrupt, preserve_survival_park: bool) {
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: {event:?} interrupt; dropping the step and progress so the operator's takeover or the new session re-reads from the top",
            self.path.id.0
        );
        if !preserve_survival_park {
            self.survival = crate::survival::SurvivalStep::default();
            self.poison_stop.clear();
        }
        self.poison_stop.cancel_pending();
        self.survival_action = None;
        self.survival_deferred = false;
        self.survival_interrupting = false;
        self.capture_prayer_cleanup();
        self.needs_read = true;
        self.step = None;
        self.provisioner.cancel();
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.last_outcome = None;
        self.last_combat = None;
        self.settling = false;
        self.journal = None;
        self.journal_drain = None;
        self.progress = None;
        self.survival_resume = false;
        self.unreadable_since = None;
        self.journal_attempts = 0;
        self.journal_drains = 0;
        self.journal_drain_since = None;
        self.journal_retry_pending = false;
        self.journal_quiet_since = None;
        self.selection_since = None;
        self.dirty = true;
        self.waiting = None;
    }

    /// The session ended: the step and progress are dropped.
    fn end_session(&mut self) {
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: session ended; dropping the step and progress",
            self.path.id.0
        );
        self.survival = crate::survival::SurvivalStep::default();
        self.survival_action = None;
        self.poison_stop.clear();
        self.survival_deferred = false;
        self.survival_interrupting = false;
        self.selected_hazard.clear();
        self.park_page_ticks = 0;
        self.park_page_seen = false;
        self.capture_prayer_cleanup();
        self.step = None;
        self.provisioner.cancel();
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.last_outcome = None;
        self.last_combat = None;
        self.journal = None;
        self.journal_drain = None;
        self.progress = None;
        self.survival_resume = false;
        self.settling = false;
        self.needs_read = true;
        self.journal_attempts = 0;
        self.journal_drains = 0;
        self.journal_drain_since = None;
        self.journal_retry_pending = false;
        self.journal_quiet_since = None;
        self.waiting = None;
    }
}

impl Script for Quester {
    fn pair_binding(&self) -> Option<super::super::pair::PairBinding<'_>> {
        let declaration = self.path.partner.as_ref()?;
        Some(super::super::pair::PairBinding {
            path: &self.path.id,
            protocol: &declaration.protocol,
            digest: &self.path.digest,
            role: self.path.role.as_ref()?,
        })
    }
    fn protected_items(&self) -> Option<Arc<[crate::combat::FoodReserve]>> {
        self.path
            .provisioning
            .food_reserves
            .as_ref()
            .map(Arc::clone)
    }
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        self.prepare_tick(tick);
        if let Some(flow) = self.gate_tick(tick) {
            return Ok(flow);
        }
        if let Some(flow) = self.survival_turn(tick) {
            return Ok(flow);
        }
        if let Some(flow) = self.clear_prayers_turn(tick) {
            return Ok(flow);
        }
        if let Some(flow) = self.prayer_cleanup_turn(tick) {
            return Ok(flow);
        }
        if let Some(flow) = self.park_turn(tick) {
            return Ok(flow);
        }
        self.finish_tick(tick)
    }

    fn interrupt(&mut self, event: Interrupt) {
        self.custom_reader = None;
        self.custom_read_after = None;
        let cancel_pair_work = matches!(event, Interrupt::Pause | Interrupt::SessionEnded);
        let pair_work_pending = self.pair_work_pending();
        if !matches!(event, Interrupt::Hold(_)) {
            self.pair_admission = None;
            self.pair_admission_since = None;
            self.pair_begin_since = None;
        }
        if cancel_pair_work {
            self.pair_admitted = false;
            if self.pair_step_active() {
                self.step = None;
            }
            if pair_work_pending {
                self.waiting = None;
            }
        }
        let preserve_survival_park =
            matches!(event, Interrupt::Resume) && self.survival.parked().is_some();
        self.gang_reader.cancel();
        self.watchdog = Watchdog::default();
        self.dirty = true;
        match event {
            Interrupt::Resume | Interrupt::SessionReady => {
                self.resume_interrupt(&event, preserve_survival_park);
            }
            Interrupt::SessionEnded => self.end_session(),
            Interrupt::Pause | Interrupt::Hold(_) => {}
        }
    }
    /// A random event keeps the quest's progress and in-flight step. The engine
    /// spawns it about 500 ticks after login (`login.rs2:40`,
    /// `macro_events.rs2:2-12`), so every bot meets one mid-step; dropping
    /// progress there made the next read restart at cursor 0.
    ///
    /// The guardian holds the script while it answers the event, and the step's
    /// own checks judge a held tick. After the hold, an interrupted action
    /// re-issues once if its goal is unmet, and a teleport drops the step handle
    /// while progress and cursor stay. With `settings.random_events` off the
    /// guardian neither holds nor acts.
    fn on_random(&mut self, event: &DetectedRandom) -> RandomClaim {
        self.watchdog = Watchdog::default();
        self.custom_reader = None;
        self.custom_read_after = None;
        self.gang_reader.cancel();
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: random event {:?} {:?} keeps the step, progress and cursor {} (step in flight: {}, partner work pending: {})",
            self.path.id.0,
            event.kind,
            event.name,
            self.cursor,
            self.step.is_some(),
            self.pair_work_pending()
        );
        self.dirty = true;
        RandomClaim::Host
    }

    fn on_stop(&mut self, _reason: StopReason) {
        self.custom_reader = None;
        self.custom_read_after = None;
        self.pair_admission = None;
        self.pair_admission_since = None;
        self.pair_begin_since = None;
        self.pair_admitted = false;
        self.gang_reader.cancel();
        self.step = None;
        self.provisioner.cancel();
        self.journal = None;
        self.journal_drain = None;
        self.settling = false;
        self.dirty = true;
        self.waiting = None;
        self.clear_prayers = None;
        self.prayer_cleanup_pending = false;
        self.last_outcome = None;
        self.last_combat = None;
        self.survival_action = None;
        self.poison_stop.clear();
        self.survival_deferred = false;
        self.survival_interrupting = false;
    }
    fn on_stop_with_output(&mut self, reason: StopReason, output: &mut dyn NativeOutput) {
        self.trace.flush_repeats(output);
        self.trace.terminal(
            output,
            api::hostlog::Level::Info,
            format_args!("quester {}: stop {reason:?}", self.path.id.0),
        );
        self.on_stop(reason);
    }

    fn recovery_anchor(&self) -> Option<api::WorldTile> {
        self.anchor
    }

    fn waits_for_evidence(&self) -> bool {
        self.survival.parked().is_some()
            && !self.parked
            && self.survival_action.is_none()
            && self.step.is_none()
            && !self.provisioner.has_run()
            && self.clear_prayers.is_none()
            && self.journal.is_none()
            && self.journal_drain.is_none()
            && self.custom_reader.is_none()
            && self.pair_admission.is_none()
            && !self.survival_interrupting
    }

    fn read_journal(&mut self) -> Result<(), ScriptFailure> {
        self.read_requested = true;
        self.dirty = true;
        Ok(())
    }
    fn prayer_cleanup(&self) -> RaisedPrayers {
        let mut owned = self.prayer_cleanup_owned;
        if let Some(step) = self.step.as_ref() {
            owned.merge(step.prayer_cleanup());
        }
        owned
    }
}
