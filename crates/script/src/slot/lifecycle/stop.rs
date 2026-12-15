//! Operator and lifecycle Stops: the reaping handshake, the cut restart
//! guard and the session-wide stop that retires every owned runtime.

use super::*;

impl SlotScript {
    /// The cell through which a control thread posts a Stop request to this
    /// slot's live run with no slot lock. The host takes it once, when it
    /// creates the slot, and keeps it beside the slot's lock.
    pub fn stop_post(&mut self) -> Arc<crate::surface::StopPost> {
        let post = Arc::clone(self.stop_post.get_or_insert_default());
        self.arm_stop_post();
        post
    }

    /// Give the cell the request handle of the live run, with the identity
    /// and the generation that a conditional Stop compares.
    pub(in crate::slot) fn arm_stop_post(&self) {
        let (Some(post), Some(run)) = (self.stop_post.as_ref(), self.surface.as_ref()) else {
            return;
        };
        if let Some(request) = run.stop_request() {
            post.arm(
                request,
                self.source_identity.clone(),
                self.runtime_generation,
            );
        }
    }

    pub(in crate::slot) fn begin_surface_stop(&mut self, after: AfterStop) -> bool {
        let Some(isolate) = self.surface.take() else {
            return false;
        };
        if let Some(post) = &self.stop_post {
            post.disarm();
        }
        self.teardown_api(StopReason::Replaced);
        let (tx, rx) = std::sync::mpsc::channel();
        isolate.stop(tx);
        self.stop_rx = Some(rx);
        self.surface_ready = false;
        self.setup_generation_base = None;
        self.state = RunState::Stopping;
        self.sync_runtime_state();
        self.after_stop = after.clone();
        match after {
            AfterStop::Idle => {
                self.surface_start = None;
                self.source_identity = None;
                self.runtime_generation = self.runtime_generation.wrapping_add(1);
                self.watchdog.cancel_clear();
                self.last_settings_fp = None;
            }
            AfterStop::Completed => {
                self.surface_start = None;
                self.source_identity = None;
                self.watchdog.cancel_clear();
                self.last_settings_fp = None;
            }
            _ => {}
        }
        true
    }

    fn finish_idle_stop(&mut self, bump_generation: bool) {
        self.teardown_compiled(StopReason::Operator);

        self.teardown_api(StopReason::Operator);

        self.compiled_interacts.clear();

        {
            self.compiled_interact_outcome_seqs.clear();
            self.last_world_id = None;
            self.surface_ready = false;
            self.stop_rx = None;
            self.after_stop = AfterStop::Idle;
            self.setup_generation_base = None;
            self.surface_start = None;
        }
        self.watchdog.cancel_clear();
        self.want_run = false;
        self.pending_withdraw_x = None;
        self.pending_bank_op = None;
        self.work_epoch = self.work_epoch.wrapping_add(1);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.state = RunState::Idle;
        self.surface_subject_generation = None;
        self.source_identity = None;
        if bump_generation {
            self.runtime_generation = self
                .runtime_generation
                .wrapping_add(1)
                .max(self.control_generation);
        }
        self.last_settings_fp = None;
        self.runtime_context.set_state(RuntimeRunState::Stopped);
    }

    pub(super) fn handle_script_cut(&mut self, now: Instant) {
        let times = self
            .cut_restart_times
            .get_or_insert_with(|| Box::new([None; CUT_RESTART_LIMIT]));
        times[self.cut_restart_next] = Some(now);
        self.cut_restart_next = (self.cut_restart_next + 1) % CUT_RESTART_LIMIT;
        let recent = times
            .iter()
            .flatten()
            .filter(|cut| now.saturating_duration_since(**cut) <= CUT_RESTART_WINDOW)
            .count();
        if recent >= CUT_RESTART_LIMIT {
            let error =
                "script stopped after 3 runaway JavaScript cuts within 5 minutes".to_string();
            self.pending_logs.push(error.clone());
            self.last_error = Some(error.clone());
            self.active_tick_error_generation = None;
            self.want_run = false;
            self.revoke_native_input();
            if !self.begin_surface_stop(AfterStop::CutLimit(error.clone())) {
                self.finish_cut_limit(error);
            }
            return;
        }
        if let Err(error) = self.apply_surface_restart(now) {
            self.pending_logs.push(error.clone());
            self.last_error = Some(error.clone());
            self.want_run = false;
            self.revoke_native_input();
            if !self.begin_surface_stop(AfterStop::CutLimit(error.clone())) {
                self.finish_cut_limit(error);
            }
        }
    }

    fn finish_cut_limit(&mut self, error: String) {
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        self.surface_start = None;
        self.source_identity = None;
        self.watchdog.cancel_clear();
        self.active_tick_error_generation = None;
        self.last_error = Some(error);
        self.want_run = false;
        self.state = RunState::Error;
        self.surface_subject_generation = None;
        self.sync_runtime_state();
        self.runtime_generation = self.runtime_generation.wrapping_add(1);
        self.last_settings_fp = None;
    }

    pub(super) fn complete_stop(&mut self) {
        self.stop_rx = None;
        self.last_world_id = None;
        self.pending_withdraw_x = None;
        self.pending_bank_op = None;
        self.work_epoch = self.work_epoch.wrapping_add(1);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        match std::mem::replace(&mut self.after_stop, AfterStop::Idle) {
            AfterStop::Idle | AfterStop::Completed => {
                if let Some(state) = &self.local_state {
                    state.clear_operator_loadouts();
                }
                self.teardown_compiled(StopReason::Operator);
                self.compiled_interacts.clear();
                self.compiled_interact_outcome_seqs.clear();
                self.watchdog.cancel_clear();
                self.want_run = false;
                self.state = RunState::Idle;
                self.surface_subject_generation = None;
                self.runtime_context.set_state(RuntimeRunState::Stopped);
            }
            AfterStop::Fail(e) => self.fail_setup(e),
            AfterStop::CutLimit(error) => self.finish_cut_limit(error),
            AfterStop::Restart => {
                self.respawn_retained_surface(true, "watchdog restart: no retained identity")
            }
            AfterStop::Start => self.respawn_retained_surface(false, "start: no retained identity"),
        }
        self.sync_runtime_state();
    }

    /// A queued Start or a watchdog restart respawns the retained surface;
    /// a missing identity is a failed setup.
    fn respawn_retained_surface(&mut self, bump: bool, missing: &str) {
        match self.surface_start.clone() {
            Some(identity) => {
                if let Err(e) = self.spawn_surface(identity, bump) {
                    self.fail_setup(e.to_string());
                }
            }
            None => self.fail_setup(missing.into()),
        }
    }

    /// A setup that never reached Ready: no runtime ran, so the slot returns
    /// to Idle with the diagnostic and gives back the generation it took.
    pub(in crate::slot) fn fail_setup(&mut self, e: String) {
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        self.last_error = Some(e.clone());
        self.active_tick_error_generation = None;
        self.pending_logs.push(e.clone());
        self.surface_start = None;
        self.source_identity = None;
        if let Some(base) = self.setup_generation_base.take() {
            self.runtime_generation = base;
        }
        self.watchdog.cancel_clear();
        self.last_settings_fp = None;
        self.want_run = false;
        self.state = RunState::Idle;
        self.surface_subject_generation = None;
        self.runtime_context.set_state(RuntimeRunState::Idle);
        self.settle_start(StartOutcome::Failed(e));
    }

    /// Operator Stop. JavaScript retires asynchronously on its reaper; Luau
    /// runs its bounded onStop hook on this caller before the receipt is read.
    /// Compiled teardown also runs here.
    pub fn stop(&mut self) {
        if let Some(run) = self.compiled.as_ref() {
            match catch_unwind(AssertUnwindSafe(|| run.script.prayer_cleanup())) {
                Ok(owned) => self.stop_prayer_cleanup.merge(owned),
                Err(payload) => {
                    self.pending_logs.push(format!(
                        "prayer cleanup snapshot panic: {}",
                        panic_message(&payload)
                    ));
                }
            }
        }
        self.stop_with_reason(StopReason::Operator, "operator stop");
    }

    /// Stop exactly the expected execution with the ordinary slot Stop.
    pub fn stop_expected_execution(
        &mut self,
        expected: &SlotExecutionRef,
        authorization: StopAuthorization,
    ) -> Result<RetirementTicket, ExpectedStopError> {
        if self.surface_subject().as_ref() != Some(expected) {
            return Err(ExpectedStopError::SubjectChanged);
        }
        let owned_execution =
            self.has_instance() || self.preparing.is_some() || self.pending_start.is_some();
        if self
            .surface_terminal
            .as_deref()
            .is_some_and(|record| record.ticket.is_some())
            || !owned_execution
            || !matches!(
                self.state,
                RunState::Starting | RunState::Running | RunState::Paused
            )
        {
            return Err(ExpectedStopError::StopNotAdmitted);
        }
        self.stop();
        let ticket = RetirementTicket {
            execution: *expected,
            authorization,
            after_generation: self.runtime_generation,
        };
        self.surface_terminal.get_or_insert_default().ticket = Some(ticket);
        self.observe_surface_lifecycle();
        Ok(ticket)
    }

    /// Transfer only accepted Combat raises to the ordinary host off-click pump.
    pub fn take_stop_prayer_cleanup(&mut self) -> crate::combat::RaisedPrayers {
        std::mem::take(&mut self.stop_prayer_cleanup)
    }

    /// Retire a removed slot, distinct from the operator's Stop command.
    pub fn stop_removed(&mut self) {
        self.stop_with_reason(StopReason::Removed, "removed");
    }

    pub(in crate::slot) fn stop_with_reason(&mut self, reason: StopReason, message: &'static str) {
        self.revoke_guardian_for_stop(reason);
        self.terminal_native_status = None;
        let native = self.compiled.is_some()
            || self.preparing.is_some()
            || self
                .pending_start
                .as_ref()
                .is_some_and(|pending| pending.compiled.is_some());
        if native {
            self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
                runtime_generation: self.control_generation.max(self.runtime_generation),
                state: ScriptTerminalState::Cancelled,
                tick: self.ticks,
                reason: message.into(),
            });
        }
        self.clear_stopped_slot_work();
        self.teardown_stop_native_owners(reason);
        if self.state == RunState::Stopping && matches!(self.after_stop, AfterStop::Fail(_)) {
            return;
        }
        self.last_error = None;
        self.teardown_compiled(reason);

        self.active_tick_error_generation = None;
        self.settle_start(StartOutcome::Cancelled);

        if self.state == RunState::Stopping {
            self.clear_stopping_slot_state();
            return;
        }

        let natural_completion = matches!(reason, StopReason::Completed);
        let after = if natural_completion {
            AfterStop::Completed
        } else {
            AfterStop::Idle
        };
        if self.begin_surface_stop(after) {
            self.want_run = false;
            return;
        }
        self.finish_idle_stop(!natural_completion);
    }

    fn clear_stopping_slot_state(&mut self) {
        self.after_stop = AfterStop::Idle;
        self.setup_generation_base = None;
        self.want_run = false;
        self.surface_start = None;
        self.source_identity = None;
        self.runtime_generation = self.runtime_generation.wrapping_add(1);
        self.watchdog.cancel_clear();
        self.last_settings_fp = None;
    }

    /// Each stop reason retires the Guardian Fight child with its own cancel.
    fn revoke_guardian_for_stop(&mut self, reason: StopReason) {
        match reason {
            StopReason::Operator => self.guardian_revoke(FightCancel::Stopped),
            StopReason::Removed => self.guardian_revoke(FightCancel::SessionEnded),
            StopReason::Replaced => self.guardian_revoke(FightCancel::Replaced),
            StopReason::Error => self.guardian_revoke(FightCancel::CardFailed),
            StopReason::Completed => {}
        }
    }

    /// The session-wide teardown a Stop owes, part one: pending work, the
    /// seat and its held deliveries, in the original stop order.
    fn clear_stopped_slot_work(&mut self) {
        self.control_generation = self.control_generation.saturating_add(1);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.preparing = None;
        self.pending_start = None;
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        self.pending_compiled_restart = false;
        self.held_walk_terminals.clear();
        if let Some(mut seat) = self.seat.take() {
            seat.stop();
        }
        self.seat_fence.revoke();
        self.seat_compiled_owner = None;
        self.seat_delivery.clear();
        self.seat_native_delivery.clear();
        self.seat_interact_delivery.clear();
        self.held_aborts.clear();
        self.clear_held_policy();
        self.seat_lifecycle.clear();
        self.held_channel_refusals.clear();
    }

    /// The session-wide teardown a Stop owes, part two: every native owner.
    fn teardown_stop_native_owners(&mut self, reason: StopReason) {
        self.teardown_api(reason);
        self.bank_runtime_boundary();
        self.bank_preferences = Default::default();
        self.shop_runtime_boundary();
        self.acquire_runtime_boundary();
        self.native_runtime.revoke();
        self.evidence_wait_run = None;
        self.retained = None;
        self.revoke_native_input();
        if !self.surface_active() && self.state != RunState::Stopping {
            self.card_stop_owed = true;
            self.card_abort_owed = false;
        }
    }
}
