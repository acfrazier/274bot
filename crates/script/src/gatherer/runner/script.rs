use super::*;
use crate::gatherer::card::Prepared;
use crate::gatherer::RecoveryState;
use crate::native::{
    ConfigError, Interrupt, NativeTick, PreparedConfig, Script, ScriptFailure, ScriptFlow,
    SettingsApply, StopReason,
};
use api::snapshot::WorldTile;
use std::sync::Arc;

impl Script for Gatherer {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.fence.tick == u64::MAX {
            // Start the first no-yield window on the session clock, not tick 0.
            self.scratch.last_yield_tick = tick.cx.evidence().tick;
        }
        self.fence.observe(tick.cx.evidence().tick);
        if self.run != tick.cx.run() {
            self.run_changed(tick);
        }
        if !tick.cx.eligible {
            // The host posts guardian holds through eligibility, including
            // frames with no explicit Interrupt::Hold callback.
            self.hold_revalidation();
        }
        if !tick.cx.eligible || self.paused {
            self.publish(tick);
            return Ok(ScriptFlow::Continue);
        }
        let recoveries = match self.tick_gate(tick) {
            Ok(recoveries) => recoveries,
            Err(flow) => return Ok(flow),
        };
        self.tick_owner(tick, recoveries);
        self.publish(tick);
        Ok(ScriptFlow::Continue)
    }

    fn configure(&mut self, next: Arc<PreparedConfig>) -> Result<SettingsApply, ConfigError> {
        let prepared = next
            .get::<Arc<Prepared>>()
            .ok_or_else(|| ConfigError::new("", "config-identity", "not Gatherer"))?;
        if self
            .prepared
            .settings
            .restart_required_changed(&prepared.settings)
        {
            // The slot replaces its pending revision with this edit. An older
            // boundary edit is no longer eligible to activate either.
            self.pending = None;
            return Ok(SettingsApply::RestartRequired);
        }
        if let Some(error) = &prepared.site_error {
            return Err(error.clone());
        }
        if self.prepared.settings.boundary_changed(&prepared.settings)
            && (self.scratch.parked.is_none() || !self.active_matches_none())
        {
            self.pending = Some(next);
            self.dirty = true;
            return Ok(SettingsApply::PendingBoundary);
        }
        self.prepared = Arc::clone(prepared);
        self.config = next;
        self.pending = None;
        self.needs_validate = true;
        self.scratch.replan_once |= self.scratch.parked.is_some();
        self.scratch.rebuild_park_request |= self.scratch.parked.is_some();
        self.dirty = true;
        Ok(SettingsApply::Applied)
    }

    fn interrupt(&mut self, event: Interrupt) {
        match event {
            Interrupt::Pause | Interrupt::Hold(true) | Interrupt::SessionEnded => {
                self.suspend_active();
                self.paused = true;
                self.dirty = true;
            }
            Interrupt::Resume => {
                self.paused = false;
                self.needs_validate = true;
                self.rebaseline_gameplay = true;
                self.scratch.replan_once = self.scratch.parked.is_some();
                self.dirty = true;
            }
            Interrupt::Hold(false) | Interrupt::SessionReady => {
                self.paused = false;
                self.needs_validate = true;
                self.rebaseline_gameplay = true;
                self.dirty = true;
            }
        }
    }

    fn user_input(&mut self) {
        // The same end as a walk cancelled by user input.
        self.cancel_active();
        if self.failure.is_none() {
            self.fail("manual-movement", "cancelled by user input");
        }
    }
    fn on_stop(&mut self, _reason: StopReason) {
        self.cancel_active();
        self.pending = None;
        self.scratch.parked = None;
    }

    fn recovery_anchor(&self) -> Option<WorldTile> {
        (self.trip == TripStep::Idle && self.retained.recovery == RecoveryState::Idle)
            .then_some(self.retained.anchor)
            .flatten()
    }

    fn waits_for_evidence(&self) -> bool {
        self.active_matches_none()
            && (self.survival.parked().is_some()
                || (self.scratch.parked.is_some()
                    && !self.scratch.replan_once
                    && self.failure.is_none()))
    }
}

impl Gatherer {
    /// Adopts a run key the host changed. A new session restarts the bank
    /// trip; the same owner's walks are suspended rather than cancelled.
    fn run_changed(&mut self, tick: &mut NativeTick<'_>) {
        let session_changed = self.run.session != tick.cx.run().session;
        let same_owner = self.run.slot == tick.cx.run().slot && self.run.run == tick.cx.run().run;
        self.run = tick.cx.run();
        self.observed_progress = None;
        if session_changed {
            // The restart message names the last access-walk failure the
            // cancelled run recorded.
            if let Active::Acquire(run) = &self.active {
                if let Some(reason) = run.last_access_reason() {
                    self.scratch.trip_reason = Some(reason);
                }
            }
        }
        if same_owner {
            self.suspend_active();
        } else {
            self.cancel_active();
        }
        self.tick_policy = Default::default();
        self.tick_applicability = None;
        self.tick_last_off = None;
        self.tick_last_sequence = 0;
        self.needs_validate = true;
        self.rebaseline_gameplay = true;
        self.death = crate::native::death::DeathLatch::from_watermark(self.retained.death_seq);
        self.survival = crate::survival::SurvivalStep::default();
        self.survival_deferred = false;
        self.survival_interrupting = false;
        self.set_event("run key changed; revalidating");
        if session_changed {
            self.restart_trip_after_session(self.run.session);
        }
    }

    fn hold_revalidation(&mut self) {
        self.suspend_active();
        self.needs_validate = true;
        self.rebaseline_gameplay = true;
        self.set_event("held; revalidation required");
    }

    /// The frame's gate ahead of its owners: death, survival, failure,
    /// progress, parked settings and recovery. Err ends the frame with the
    /// flow it returns; Ok carries the recovery count to compare afterwards.
    fn tick_gate(&mut self, tick: &mut NativeTick<'_>) -> Result<u8, ScriptFlow> {
        if self.observe_death(tick) {
            self.latch_recovery(tick);
        }
        let recovering = matches!(self.retained.recovery, RecoveryState::Pending { .. });
        let survival_wanted = !recovering && self.poll_survival(tick);
        if let Some(failure) = &self.failure {
            if !survival_wanted && self.survival.parked().is_none() {
                let failure = failure.clone();
                self.publish(tick);
                return Err(ScriptFlow::Blocked(failure));
            }
        }
        let recoveries = self.retained.recoveries;
        self.observe_progress(tick);
        if self.scratch.parked.is_some() {
            if self.active_matches_none() {
                if let Some(revision) = self.apply_pending(false) {
                    tick.output.settings_applied(revision);
                }
            }
            if self.poll_park(tick) {
                self.publish(tick);
                return Err(ScriptFlow::Continue);
            }
        }
        if matches!(self.retained.recovery, RecoveryState::Pending { .. }) {
            self.poll_recovery(tick);
            self.publish(tick);
            return Err(match &self.failure {
                Some(failure) => ScriptFlow::Blocked(failure.clone()),
                None => ScriptFlow::Continue,
            });
        }
        Ok(recoveries)
    }

    /// Runs the active owner, the survival re-poll and the idle selection.
    fn tick_owner(&mut self, tick: &mut NativeTick<'_>, recoveries: u8) {
        let bank_close_before_poll =
            self.last_event.as_ref() == "bank closed; validating equipment";
        let handoff = !self.active_matches_none();
        if handoff {
            self.poll_active(tick);
        }
        let bank_closed_this_tick = !bank_close_before_poll
            && self.last_event.as_ref() == "bank closed; validating equipment";
        // Preserve the close observation unless survival starts a higher-priority operation.
        if bank_closed_this_tick {
            self.set_event("bank closed; validating equipment");
        }
        if handoff
            && self.active_matches_none()
            && self.survival_deferred
            && tick.cx.may_continue_this_tick()
        {
            self.survival_deferred = false;
            self.poll_survival(tick);
        }
        if self.survival.parked().is_some() {
            return;
        }
        if self.active_matches_none()
            && !self.survival_deferred
            && tick.cx.may_continue_this_tick()
            && self.failure.is_none()
        {
            let disposal_due = tick.cx.snapshot().stock().pack_full() == Some(true);
            if let Some(revision) = self.apply_pending(disposal_due) {
                tick.output.settings_applied(revision);
            }
            // Even at expiry, re-observe first: a freshly regrown resource
            // takes precedence over waiting or widening.
            self.begin_idle(tick, handoff);
        }
        if self.retained.recoveries != recoveries {
            self.set_event(&format!("recovered after death {}", self.retained.deaths));
        }
    }
}
