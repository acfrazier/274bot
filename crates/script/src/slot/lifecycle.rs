//! Surface admission, start, stop, pause/resume and session boundaries.

use super::*;

impl SlotScript {
    /// True when either a compiled script or a JS isolate is installed.
    pub(super) fn has_instance(&self) -> bool {
        self.compiled.is_some() || self.surface_active()
    }

    pub(super) fn surface_subject(&self) -> Option<SlotExecutionRef> {
        self.surface_subject_generation
            .map(|runtime_generation| SlotExecutionRef {
                slot_incarnation: self.incarnation,
                runtime_generation: runtime_generation.get(),
                start_serial: self.surface_start_serial,
            })
    }

    /// Read the next per-slot execution serial without admitting an execution.
    pub(crate) fn next_execution_start_serial(&self) -> Result<u64, StartLoadError> {
        self.surface_start_serial
            .checked_add(1)
            .ok_or_else(|| StartLoadError::RuntimeLoad("execution Start serial exhausted".into()))
    }

    /// Read the next surface Start identity. This creates neither ownership nor a VM.
    pub fn next_surface_start_identity(&self) -> Result<SurfaceStartIdentity, StartLoadError> {
        Ok(SurfaceStartIdentity {
            slot_incarnation: self.incarnation,
            run_key: self
                .runtime_generation
                .checked_add(1)
                .ok_or_else(|| StartLoadError::RuntimeLoad("run generation exhausted".into()))?,
            start_serial: self.next_execution_start_serial()?,
        })
    }

    pub(super) fn record_surface_admission(
        &mut self,
        identity: SurfaceStartIdentity,
    ) -> SlotExecutionRef {
        self.record_execution_admission(identity.run_key, identity.start_serial)
    }

    pub(crate) fn record_execution_admission(
        &mut self,
        runtime_generation: u64,
        start_serial: u64,
    ) -> SlotExecutionRef {
        let subject = SlotExecutionRef {
            slot_incarnation: self.incarnation,
            runtime_generation,
            start_serial,
        };
        self.surface_start_serial = start_serial;
        self.surface_subject_generation = NonZeroU64::new(subject.runtime_generation);
        self.surface_terminal = None;
        subject
    }

    /// Admit one owner Start without invoking its factory.
    pub fn admit_surface_loading(
        &mut self,
        start: SurfaceStart,
        identity: SurfaceStartIdentity,
    ) -> Result<AdmittedSurfaceStart, StartLoadError> {
        if self.state != RunState::Idle
            || self.has_instance()
            || self.preparing.is_some()
            || self
                .pending_start
                .as_ref()
                .is_some_and(|pending| pending.compiled.is_some())
            || identity != self.next_surface_start_identity()?
        {
            return Err(StartLoadError::Refused(
                "surface Loading did not match the Idle slot frontier".into(),
            ));
        }
        let subject = self.record_surface_admission(identity);
        self.reset_for_fresh_start();
        self.setup_generation_base = Some(self.runtime_generation);
        self.runtime_generation = identity.run_key;
        self.last_settings_fp = start.settings_bag.as_deref().map(settings_fp);
        self.surface_start = Some(start);
        self.state = RunState::Starting;
        self.begin_start_outcome();
        Ok(AdmittedSurfaceStart(subject))
    }

    /// Compile and Load only after the caller released the admission guards.
    pub fn load_admitted_surface(
        &mut self,
        token: AdmittedSurfaceStart,
    ) -> Result<(), StartLoadError> {
        if self.state != RunState::Starting
            || self.surface.is_some()
            || self.surface_subject() != Some(token.0)
        {
            return Err(StartLoadError::Refused(
                "surface Load no longer owns the admitted execution".into(),
            ));
        }
        let start = self
            .surface_start
            .take()
            .ok_or_else(|| StartLoadError::Refused("surface Load has no retained Start".into()))?;
        let extension_card = start.card.extension_dock().map(|_| Arc::clone(&start.card));
        if let Err(error) = self.spawn_surface(start, false) {
            if let Some(end) = extension_card
                .as_deref()
                .and_then(crate::surface::SurfaceCard::extension_dock)
                .and_then(|dock| dock.end())
            {
                self.surface_terminal.get_or_insert_default().extension_end = Some(end);
            }
            self.fail_setup(error.to_string());
            return Err(error);
        }
        self.observe_surface_lifecycle();
        if let Some(StartOutcome::Failed(reason)) = &self.start_outcome {
            return Err(StartLoadError::RuntimeLoad(reason.clone()));
        }
        Ok(())
    }

    /// Read the owner and the terminal frontier together under the slot lock.
    pub fn surface_execution_observation(&self) -> SlotExecutionObservation {
        let terminal = self.surface_terminal.as_deref();
        SlotExecutionObservation {
            state: self.state,
            slot_incarnation: self.incarnation,
            start_serial: self.surface_start_serial,
            runtime_generation: self.runtime_generation,
            execution: self.surface_subject(),
            retirement_ticket: terminal.and_then(|record| record.ticket),
            extension_end: terminal.and_then(|record| record.extension_end.clone()),
        }
    }

    /// Start one surface card with its immutable shared inputs.
    pub fn start_surface(&mut self, start: SurfaceStart) -> Result<(), StartLoadError> {
        if start.card.extension_dock().is_some() {
            return Err(StartLoadError::Refused(
                "an extension card requires an explicit owner Loading admission".into(),
            ));
        }
        let result = match self.state {
            RunState::Running | RunState::Paused | RunState::Starting => Err(
                StartLoadError::Refused("script already active: stop it first".to_string()),
            ),
            RunState::Stopping => {
                if self.compiled.is_some() {
                    return Err(StartLoadError::Refused(
                        "compiled script active: stop it first".to_string(),
                    ));
                }
                // A queued Start or a watchdog restart already owns the
                // reap; only a plain Stop (or a failed setup) may be followed.
                if matches!(self.after_stop, AfterStop::Start | AfterStop::Restart) {
                    return Err(StartLoadError::Refused(
                        "script already active: stop it first".to_string(),
                    ));
                }
                if let AfterStop::Fail(e) = &self.after_stop {
                    // The failed setup is being reaped; keep its diagnostic
                    // in the log instead of silently replacing it.
                    self.pending_logs.push(e.clone());
                }
                let identity = self.next_surface_start_identity()?;
                self.record_surface_admission(identity);
                self.surface_start = Some(start);
                self.after_stop = AfterStop::Start;
                self.reset_for_fresh_start();
                // The generation moves now, not when the reap finishes, so
                // the value a caller reads after Start is the one it runs.
                self.setup_generation_base = Some(self.runtime_generation);
                self.runtime_generation = identity.run_key;
                self.last_settings_fp = None;
                self.begin_start_outcome();
                Ok(())
            }
            RunState::Idle | RunState::Error => {
                if self.compiled.is_some() {
                    return Err(StartLoadError::Refused(
                        "compiled script active: stop it first".to_string(),
                    ));
                }
                let identity = self.next_surface_start_identity()?;
                self.record_surface_admission(identity);
                if let Err(error) = self.spawn_surface(start, true) {
                    self.surface_subject_generation = None;
                    return Err(error);
                }
                self.reset_for_fresh_start();
                self.begin_start_outcome();
                Ok(())
            }
        };
        if result.is_ok() {
            self.last_settings_fp = self
                .surface_start
                .as_ref()
                .and_then(|start| start.settings_bag.as_deref())
                .map(settings_fp);
        }
        result
    }

    /// Operator-Start bookkeeping shared by an immediate and a queued Start.
    fn reset_for_fresh_start(&mut self) {
        self.guardian_revoke(FightCancel::Replaced);
        self.watchdog.arm_fresh(Instant::now());
        self.want_run = true;
        self.last_error = None;
        self.active_tick_error_generation = None;
        self.lifecycle_receipt = None;
        self.terminal_native_status = None;
        self.ticks = 0;
        self.pending_withdraw_x = None;
        self.withdraw_x_result_seq = 0;
        self.withdraw_x_result = false;
        self.pending_bank_op = None;
        self.bank_op_result_seq = 0;
        self.bank_op_result = false;
        self.cut_restart_times = [None; CUT_RESTART_LIMIT];
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.cut_restart_next = 0;
    }

    fn begin_start_outcome(&mut self) {
        self.start_pending = true;
        self.start_outcome = None;
    }

    pub(super) fn settle_start(&mut self, outcome: StartOutcome) {
        if std::mem::take(&mut self.start_pending) {
            self.start_outcome = Some(outcome);
        }
    }

    /// Resolve the lifecycle and read the latest operator Load Start in one
    /// step, so no observe can settle it between the outcome read and the
    /// in-flight check (the slot thread observes every frame).
    pub fn poll_start(&mut self) -> StartPoll {
        self.observe_lifecycle();
        match self.start_outcome.take() {
            Some(outcome) => StartPoll::Settled(outcome),
            None if self.start_pending => StartPoll::Pending,
            None => StartPoll::NotOwed,
        }
    }

    pub(super) fn sync_runtime_state(&self) {
        let state = match self.state {
            RunState::Idle => match self.lifecycle_receipt.as_ref().map(|receipt| receipt.state) {
                Some(ScriptTerminalState::Failed) => RuntimeRunState::Crashed,
                Some(
                    ScriptTerminalState::Stopped
                    | ScriptTerminalState::Completed
                    | ScriptTerminalState::Cancelled,
                ) => RuntimeRunState::Stopped,
                None => {
                    let current = self.runtime_context.state();
                    if current.aborted() {
                        current
                    } else {
                        RuntimeRunState::Idle
                    }
                }
            },
            RunState::Starting | RunState::Running => RuntimeRunState::Running,
            RunState::Paused if !self.want_run => RuntimeRunState::Paused,
            RunState::Paused => RuntimeRunState::Running,
            RunState::Stopping => RuntimeRunState::Stopping,
            RunState::Error => RuntimeRunState::Crashed,
        };
        self.runtime_context.set_state(state);
    }

    /// Spawn the surface and enter Starting. A queued Start already moved
    /// the runtime generation, so its respawn does not bump it again.
    pub(super) fn spawn_surface(
        &mut self,
        mut start: SurfaceStart,
        bump: bool,
    ) -> Result<(), StartLoadError> {
        self.bank_runtime_boundary();
        self.shop_runtime_boundary();
        let run_generation = self
            .runtime_generation
            .checked_add(u64::from(bump))
            .ok_or_else(|| StartLoadError::RuntimeLoad("run generation exhausted".to_string()))?;
        if self
            .pending_start
            .as_ref()
            .is_some_and(|pending| pending.loadouts.is_some())
        {
            self.surface_start = Some(start);
            self.state = RunState::Starting;
            if bump {
                self.setup_generation_base = Some(self.runtime_generation);
                self.runtime_generation = run_generation;
            }
            return Ok(());
        }
        let execution = ExecutionId::first(api::selected::RunKey {
            slot: self.incarnation,
            run: run_generation,
            session: self.work_epoch,
        });
        let kind = start.card.kind();
        let factory = self.factories[kind.index()]
            .as_ref()
            .ok_or(SurfaceError::NoFactory(kind))?;
        let native_input = Arc::clone(self.runtime_context.native_input());
        let runtime_context = Arc::new(ScriptRuntimeContext::with_native_input(
            run_generation,
            native_input,
        ));
        runtime_context.set_source_identity(self.source_identity.clone());
        let raw_settings = (kind == SurfaceKind::Js).then(|| {
            let bag =
                bank_seat::bank_run_settings(start.settings_bag.as_deref(), self.bank_preferences);
            start.settings_bag.replace(Arc::new(bag))
        });
        let mut run = factory.spawn_with_state(
            &start,
            execution,
            Arc::clone(&self.recovery_hints),
            self.local_state.clone(),
            self.world_members,
        )?;
        if let Some(raw_settings) = raw_settings {
            start.settings_bag = raw_settings;
        }
        runtime_context.set_state(RuntimeRunState::Running);
        run.bind_runtime_context(Arc::clone(&runtime_context));
        self.runtime_context = runtime_context;
        self.surface = Some(run);
        self.surface_ready = false;
        self.surface_start = Some(start);
        self.last_world_id = None;
        self.reach_cache.clear();
        self.last_error = None;
        self.active_tick_error_generation = None;
        self.lifecycle_receipt = None;
        self.runtime_context.set_stop_reason(None);
        self.ticks = 0;
        self.state = RunState::Starting;
        if bump {
            self.setup_generation_base = Some(self.runtime_generation);
            self.runtime_generation = run_generation;
            self.last_settings_fp = None;
        }
        Ok(())
    }

    pub(super) fn begin_surface_stop(&mut self, after: AfterStop) -> bool {
        let Some(isolate) = self.surface.take() else {
            return false;
        };
        self.teardown_api(StopReason::Replaced);
        let (tx, rx) = std::sync::mpsc::channel();
        isolate.stop(tx);
        self.stop_rx = Some(rx);
        self.surface_ready = false;
        self.setup_generation_base = None;
        self.state = RunState::Stopping;
        self.sync_runtime_state();
        self.after_stop = after.clone();
        if matches!(after, AfterStop::Idle) {
            self.surface_start = None;
            self.source_identity = None;
            self.runtime_generation = self.runtime_generation.wrapping_add(1);
            self.watchdog.cancel_clear();
            self.last_settings_fp = None;
        }
        true
    }

    fn finish_idle_stop(&mut self) {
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
        self.runtime_generation = self
            .runtime_generation
            .wrapping_add(1)
            .max(self.control_generation);
        self.last_settings_fp = None;
        self.runtime_context.set_state(RuntimeRunState::Stopped);
    }

    /// Resolve Start/Stop without blocking. The slot thread and UI pump
    /// call this once per frame.
    pub(super) fn observe_surface_lifecycle(&mut self) {
        if let Some(isolate) = self.surface.as_ref() {
            if !self.surface_ready {
                match isolate.poll_ready() {
                    SurfaceReady::Pending => {}
                    SurfaceReady::Ready => {
                        self.surface_ready = true;
                        self.setup_generation_base = None;
                        if self.state == RunState::Starting {
                            if self.want_run {
                                self.state = RunState::Running;
                                self.runtime_context.native_input().publish_live();
                            } else {
                                isolate.pause();
                                self.state = RunState::Paused;
                            }
                        }
                        if self.incarnation != 0 {
                            self.arm_seat(api::selected::RunKey {
                                slot: self.incarnation,
                                run: self.runtime_generation,
                                session: self.work_epoch,
                            });
                        }
                        self.settle_start(StartOutcome::Ready);
                    }
                    SurfaceReady::Failed(e) => {
                        let isolate = self
                            .surface
                            .take()
                            .expect("failed setup still owns isolate");
                        self.teardown_api(StopReason::Replaced);
                        let (tx, rx) = std::sync::mpsc::channel();
                        isolate.stop(tx);
                        self.stop_rx = Some(rx);
                        self.surface_ready = false;
                        self.state = RunState::Stopping;
                        self.after_stop = AfterStop::Fail(e);
                        self.want_run = false;
                    }
                }
            }
        }
        self.sync_runtime_state();
        let script_cut = self
            .surface
            .as_ref()
            .is_some_and(|surface| surface.take_script_cut());
        if script_cut {
            self.handle_script_cut(Instant::now());
        }
        let Some(rx) = self.stop_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(completion) => {
                if let Some(end) = completion.extension_end {
                    self.surface_terminal.get_or_insert_default().extension_end = Some(end);
                }
                self.pending_logs.extend(completion.logs);
                if let Some(failure) = completion.hook_failure {
                    let diagnostic =
                        format!("onStop failed ({}): {}", failure.code, failure.message);
                    self.pending_logs.push(diagnostic.clone());
                    self.last_error = Some(match self.last_error.take() {
                        Some(reason) => format!("{reason}\n{diagnostic}"),
                        None => diagnostic,
                    });
                }
                self.complete_stop();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => self.stop_rx = Some(rx),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.complete_stop(),
        }
    }

    fn handle_script_cut(&mut self, now: Instant) {
        self.cut_restart_times[self.cut_restart_next] = Some(now);
        self.cut_restart_next = (self.cut_restart_next + 1) % CUT_RESTART_LIMIT;
        let recent = self
            .cut_restart_times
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

    fn complete_stop(&mut self) {
        self.stop_rx = None;
        self.last_world_id = None;
        self.pending_withdraw_x = None;
        self.pending_bank_op = None;
        self.work_epoch = self.work_epoch.wrapping_add(1);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        match std::mem::replace(&mut self.after_stop, AfterStop::Idle) {
            AfterStop::Idle => {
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
            // The cooldown was stamped when the restart was decided.
            AfterStop::Restart => match self.surface_start.clone() {
                Some(identity) => {
                    if let Err(e) = self.spawn_surface(identity, true) {
                        self.fail_setup(e.to_string());
                    }
                }
                None => self.fail_setup("watchdog restart: no retained identity".into()),
            },
            AfterStop::Start => match self.surface_start.clone() {
                Some(identity) => {
                    if let Err(e) = self.spawn_surface(identity, false) {
                        self.fail_setup(e.to_string());
                    }
                }
                None => self.fail_setup("start: no retained identity".into()),
            },
        }
        self.sync_runtime_state();
    }

    /// A setup that never reached Ready: no runtime ran, so the slot returns
    /// to Idle with the diagnostic and gives back the generation it took.
    pub(super) fn fail_setup(&mut self, e: String) {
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

    /// Operator Pause: `want_run` stays false (survives login) until
    /// Resume. Instance kept. The host ends the script's route and carries
    /// it to Resume; a watchdog recovery walk is re-armed on Resume instead
    /// ([`ProgressWatchdog::defer_recovery`]).
    pub fn pause(&mut self) {
        self.guardian_revoke(FightCancel::Paused);
        self.want_run = false;
        self.evidence_wait_run = None;
        self.native_runtime.clear_note_progress();
        self.native_runtime
            .observe_eligibility(Instant::now(), false);
        self.revoke_native_input();
        self.interrupt_compiled(Interrupt::Pause);

        self.interrupt_api(Interrupt::Pause);
        if let Some(pending) = &mut self.pending_withdraw_x {
            pending.freeze();
        }
        if let Some(pending) = &mut self.pending_bank_op {
            pending.freeze();
        }
        if self.has_instance() && matches!(self.state, RunState::Running | RunState::Starting) {
            if let Some(isolate) = &self.surface {
                isolate.pause();
            }
            {
                // A recovery walk is resumed with the script, not dropped.
                let _ = self.watchdog.defer_recovery();
                let _ = self.watchdog.set_frozen(true, Instant::now());
            }
            self.state = RunState::Paused;
            self.sync_runtime_state();
        }
    }

    /// Operator Resume: `want_run` back on. Assumes the client is up; the
    /// next `on_is_up(false)` re-gates if it is not. No-op when there is
    /// no instance or the slot errored.
    pub fn resume(&mut self) {
        if self.state == RunState::Error {
            return;
        }
        self.native_runtime.consume_manual_takeover();

        self.interrupt_compiled(Interrupt::Resume);

        self.interrupt_api(Interrupt::Resume);
        if self.state == RunState::Error {
            return;
        }
        self.want_run = true;
        if let Some(pending) = &mut self.pending_withdraw_x {
            pending.resume();
        }
        if let Some(pending) = &mut self.pending_bank_op {
            pending.resume();
        }
        if self.has_instance() && self.state == RunState::Paused {
            if let Some(isolate) = &self.surface {
                isolate.resume();
            }
            {
                let _ = self.watchdog.set_frozen(false, Instant::now());
            }
            self.state = if self.surface.is_some() && !self.surface_ready {
                RunState::Starting
            } else {
                RunState::Running
            };
            self.runtime_context.native_input().resume();
        }
        self.sync_runtime_state();
    }
    /// Deliver one client-loop frame to a live surface. This is independent
    /// of game ticks and remains gated by the slot-owned lifecycle.
    pub fn on_client_frame(&mut self) -> bool {
        self.begin_client_frame()
            .is_some_and(|dispatch| dispatch.wait_for_ack())
    }
    /// Queue a live surface's client frame without waiting for its isolate.
    /// The caller must release the slot lock before waiting on the returned
    /// dispatch.
    pub fn begin_client_frame(&mut self) -> Option<Arc<dyn crate::surface::ClientFrameDispatch>> {
        if !matches!(
            self.state,
            RunState::Starting | RunState::Running | RunState::Paused
        ) {
            return None;
        }
        self.surface
            .as_deref_mut()
            .and_then(SurfaceRun::begin_client_frame)
    }
    /// Whether the current surface has requested projection locs.
    pub fn loc_projection_wanted(&self) -> bool {
        matches!(
            self.state,
            RunState::Starting | RunState::Running | RunState::Paused
        ) && self
            .surface
            .as_deref()
            .is_some_and(SurfaceRun::loc_projection_wanted)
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

    pub(super) fn stop_with_reason(&mut self, reason: StopReason, message: &'static str) {
        match reason {
            StopReason::Operator => self.guardian_revoke(FightCancel::Stopped),
            StopReason::Removed => self.guardian_revoke(FightCancel::SessionEnded),
            StopReason::Replaced => self.guardian_revoke(FightCancel::Replaced),
            StopReason::Error => self.guardian_revoke(FightCancel::CardFailed),
            StopReason::Completed => {}
        }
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
        self.teardown_api(reason);
        self.bank_runtime_boundary();
        self.bank_preferences = Default::default();
        self.shop_runtime_boundary();
        self.native_runtime.revoke();
        self.evidence_wait_run = None;
        self.retained = None;
        self.revoke_native_input();
        // The compiled clue machine's abort belongs to the pump thread: mark it
        // here and let `sync_compiled_clue` apply it. Stop is a fresh task
        // instance; `reset_session_work` is only a connection boundary.
        if !self.surface_active() && self.state != RunState::Stopping {
            self.card_stop_owed = true;
            self.card_abort_owed = false;
        }
        // A failed setup already ends Idle with its diagnostic; a Stop
        // during its reap must not turn that into a silent cancel.
        if self.state == RunState::Stopping && matches!(self.after_stop, AfterStop::Fail(_)) {
            return;
        }
        self.last_error = None;
        self.teardown_compiled(reason);

        self.active_tick_error_generation = None;
        // A Start that has not reached Ready never ran: nothing to commit.
        self.settle_start(StartOutcome::Cancelled);

        if self.state == RunState::Stopping {
            // Already reaping: a queued Start or a watchdog restart after
            // it is dropped, and the reap ends Idle.
            self.after_stop = AfterStop::Idle;
            self.setup_generation_base = None;
            self.want_run = false;
            self.surface_start = None;
            self.source_identity = None;
            self.runtime_generation = self.runtime_generation.wrapping_add(1);
            self.watchdog.cancel_clear();
            self.last_settings_fp = None;
            return;
        }

        if self.begin_surface_stop(AfterStop::Idle) {
            self.want_run = false;
            return;
        }
        self.finish_idle_stop();
    }

    /// Recompute the gate from client presence. With an instance, the slot
    /// is Running only when `up && want_run`; every other combination is
    /// Paused. Without an instance the state is untouched (Idle, or Error
    /// after a panic — `is_up` must not resurrect or wipe an error).
    pub fn on_is_up(&mut self, up: bool) {
        if !up {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            self.runtime_context.native_input().sync_live(false);

            self.discard_mouse_interacts();
            if self.pending_withdraw_x.is_some() {
                self.complete_withdraw_x(false);
            }
            if self.pending_bank_op.is_some() {
                self.complete_bank_op(false);
            }
            self.work_epoch = self.work_epoch.wrapping_add(1);
        }
        if !self.has_instance() {
            return;
        }
        if matches!(self.state, RunState::Starting | RunState::Stopping) {
            return;
        }
        self.state = if up && self.want_run {
            RunState::Running
        } else {
            RunState::Paused
        };
        self.sync_runtime_state();
    }

    /// Re-gate a started script and invalidate deferred actions and snapshot
    /// deltas at a deliberate connection boundary (operator logout, Stop, or
    /// removal): a Load script's in-flight machine rows and task runtimes end.
    /// Operator run intent is retained.
    pub fn reset_session_work(&mut self) {
        self.session_boundary(false);
    }

    /// The connection dropped unexpectedly: like `reset_session_work`, but a
    /// Load script's work is held whole for the next session. Returns whether
    /// the host should re-arm the script walk on the new session.
    pub fn reconnect_session_work(&mut self) -> bool {
        self.session_boundary(true)
    }

    fn session_boundary(&mut self, reconnect: bool) -> bool {
        self.guardian_revoke(FightCancel::SessionEnded);
        self.native_runtime.revoke();
        self.evidence_wait_run = None;
        self.native_runtime
            .observe_eligibility(Instant::now(), false);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.on_is_up(false);

        let discarded_walks = if reconnect {
            let seat_walks = self
                .seat
                .as_ref()
                .into_iter()
                .flat_map(|seat| seat.undelivered_walk_ids().map(|id| id.get()));
            let delivered_walks = self
                .seat_interact_delivery
                .iter()
                .filter_map(|queued| seat_walk_id(&queued.req, None).map(|id| id.get()));
            let mut ids = Vec::with_capacity(api::script_contract::MAX_WALK_RELEASES);
            for id in seat_walks.chain(delivered_walks) {
                if ids.len() == api::script_contract::MAX_WALK_RELEASES {
                    break;
                }
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        } else {
            Vec::new()
        };
        // The same run continues in a new session: evidence, owners and
        // receipts stamped before the boundary cannot meet a fence after it.
        if let Some(run) = self.compiled.as_mut() {
            run.rekey_session(self.work_epoch);
        }
        if let Some(seat) = &mut self.seat {
            if reconnect {
                seat.reconnect(self.work_epoch);
            } else {
                let mut run = seat.run();
                run.session = self.work_epoch;
                seat.reset(run);
                self.seat_compiled_owner = None;
            }
        }
        if reconnect {
            self.discard_seat_gameplay_delivery();
        } else {
            self.seat_delivery.clear();
            self.seat_native_delivery.clear();
            self.seat_interact_delivery.clear();
            self.held_aborts.clear();
            self.clear_held_policy();
        }
        self.seat_lifecycle.clear();
        self.held_channel_refusals.clear();
        self.seat_fence.revoke();
        self.api_session_boundary(reconnect);
        self.bank_session_boundary(reconnect);
        self.update_bank_preferences(Default::default());
        self.shop_session_boundary(reconnect);
        if !self.surface_active() {
            // As with Stop, registered hooks run on the pump thread.
            // A connection boundary aborts live work but retains session
            // state. It does not request a whole-card instance reset.
            self.card_abort_owed = true;
        }

        let execution = ExecutionId::first(api::selected::RunKey {
            slot: self.incarnation,
            run: self.runtime_generation,
            session: self.work_epoch,
        });
        let carried_error = self.active_tick_error_generation.is_some();
        let held = reconnect && self.surface.is_some();
        if let Some(isolate) = &mut self.surface {
            let generation = if held {
                isolate.reconnect_session_work(Some(execution))
            } else {
                isolate.reset_session_work(Some(execution))
            };
            if held {
                for token in &discarded_walks {
                    isolate.rearm_host_discarded_walk(*token);
                }
            }
            self.active_tick_error_generation = carried_error.then_some(generation);
        } else {
            self.active_tick_error_generation = None;
        }
        self.last_world_id = None;
        self.reach_cache.clear();

        let abort = self.watchdog.abort_owned_recovery();
        let _ = self.watchdog.on_session_reset(Instant::now());
        held && abort != WatchdogAction::AbortWalk
    }
}
