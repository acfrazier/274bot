//! Control reads, configuration, interrupts and teardown of a compiled card.

use super::*;

impl SlotScript {
    /// Bind to the owning host worker lifetime. A replaced profile gets a
    /// different incarnation even when its visible name is reused. A slot
    /// with no instance may be rebound: a helper can insert it before the
    /// worker binds its arm's incarnation.
    pub fn bind_incarnation(&mut self, incarnation: u64) {
        assert!(incarnation != 0 && !self.has_instance());
        if self.incarnation != incarnation {
            self.incarnation = incarnation;
            self.seat_mismatch_logged = false;
        }
    }

    /// Log once that the host gate's session belongs to another slot
    /// incarnation, so a seat it holds is never held silently.
    pub(in crate::slot) fn note_seat_mismatch(&mut self, ready: Option<api::identity::SessionKey>) {
        let Some(gate) = ready.map(|key| key.slot().incarnation().get()) else {
            return;
        };
        if gate == self.incarnation || std::mem::replace(&mut self.seat_mismatch_logged, true) {
            return;
        }
        self.pending_logs.push(format!(
            "seat held: gate slot {gate} != script slot {}",
            self.incarnation
        ));
    }

    /// Whether [`Self::align_seat_session`] holds the seat for a missing or
    /// foreign host session.
    #[cfg(feature = "test-hooks")]
    pub fn seat_session_held_for_test(&self) -> bool {
        self.seat_session_held
    }

    /// The WorkAdmission scope for requests owned by this slot lifetime.
    ///
    /// An unbound slot has no work identity and must not submit slot-scoped
    /// background work.
    pub fn work_scope(&self) -> Option<api::identity::Scope> {
        api::identity::SlotKey::from_incarnation(self.incarnation).map(api::identity::Scope::Slot)
    }

    pub fn observe_lifecycle(&mut self) {
        self.poll_loadouts();
        self.poll_compiled();
        self.observe_surface_lifecycle();
        match self.runtime_context.take_control_request() {
            Some(RuntimeControlRequest::Pause)
                if matches!(self.state, RunState::Starting | RunState::Running) =>
            {
                self.pause();
            }
            Some(RuntimeControlRequest::Resume) if self.state == RunState::Paused => {
                self.resume();
            }
            Some(_) | None => {}
        }
    }

    pub fn native_run(&self) -> Option<RunKey> {
        self.compiled.as_ref().map(|run| run.run)
    }

    /// Permissions frozen in this compiled instance's effective committed revision.
    /// Pending boundary/restart edits are not grants until the card applies them.
    pub fn native_walk_permissions(&self) -> Option<crate::native::WalkPermissions> {
        self.compiled
            .as_ref()
            .map(|run| run.config.walk_permissions())
    }

    pub fn native_status(&self) -> Option<Arc<ScriptStatus>> {
        let status = self
            .compiled
            .as_ref()
            .and_then(|run| run.output.status.clone());
        let status = status.or_else(|| self.api_status());
        status.or_else(|| self.terminal_native_status.clone())
    }

    pub fn native_settings_revision(&self) -> Option<u64> {
        self.compiled
            .as_ref()
            .map(|run| run.latest_config().revision())
    }

    pub fn control_key(&self) -> (u64, u64) {
        (
            self.incarnation,
            self.control_generation.max(self.runtime_generation),
        )
    }

    pub fn configure_compiled(
        &mut self,
        config: Arc<PreparedConfig>,
        target: RunKey,
    ) -> CompiledDelivery {
        if self.native_run() != Some(target) {
            return CompiledDelivery::Stale;
        }
        if !matches!(self.state, RunState::Running | RunState::Paused) {
            return CompiledDelivery::NotRunning;
        }
        let Some(run) = self.compiled.as_mut() else {
            return CompiledDelivery::NotRunning;
        };
        if let Some(delivery) = configure_refusal(run, &config) {
            return delivery;
        }
        match catch_unwind(AssertUnwindSafe(|| {
            run.script.configure(Arc::clone(&config))
        })) {
            Ok(Ok(apply)) => {
                let delivery = apply_settings(run, config, apply);
                run.sync_settings_status();
                delivery
            }
            Ok(Err(error)) => CompiledDelivery::Rejected(error),
            Err(payload) => {
                let error = ConfigError::new("", "configure-panic", panic_message(&payload));
                self.fail_compiled(ScriptFailure {
                    code: error.code.clone(),
                    message: error.message.clone(),
                });
                CompiledDelivery::Rejected(error)
            }
        }
    }

    pub(in crate::slot) fn interrupt_compiled(&mut self, event: Interrupt) {
        let Some(run) = self.compiled.as_mut() else {
            return;
        };
        if matches!(event, Interrupt::Pause | Interrupt::SessionEnded) {
            if let Some(pairs) = &self.quest_pairs {
                pairs.invalidate(run.run);
            }
        }
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| run.script.interrupt(event))) {
            self.fail_compiled(ScriptFailure {
                code: "interrupt-panic".into(),
                message: panic_message(&payload).into(),
            });
        }
    }

    pub(in crate::slot) fn teardown_compiled(&mut self, reason: StopReason) {
        self.evidence_wait_run = None;
        self.native_runtime.clear_note_progress();
        if reason != StopReason::Completed {
            self.native_runtime.revoke();
        }
        if let (Some(pairs), Some(run)) = (&self.quest_pairs, &self.compiled) {
            pairs.invalidate(run.run);
        }
        self.pair_evidence = None;
        if let Some(run) = self.compiled.take() {
            if let Some(error) = destroy_run(run, reason) {
                self.last_error = Some(error);
            }
        }
        if matches!(reason, StopReason::Completed | StopReason::Error) {
            if let Some(state) = &self.local_state {
                state.clear_operator_loadouts();
            }
        }
    }

    pub(in crate::slot) fn fail_compiled(&mut self, failure: ScriptFailure) {
        self.guardian_revoke(api::random::FightCancel::CardFailed);
        self.revoke_native_input();
        {
            self.compiled_interacts.clear();
            self.compiled_interact_outcome_seqs.clear();
            self.card_abort_owed = true;
        }
        self.pending_logs.push(failure.message.to_string());
        self.last_error = Some(failure.message.to_string());
        self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
            runtime_generation: self.runtime_generation,
            state: ScriptTerminalState::Failed,
            tick: self.ticks,
            reason: failure.message.to_string(),
        });
        let terminal_status = self.publish_terminal_native_failure(failure);
        self.state = RunState::Error;
        self.want_run = false;
        self.teardown_compiled(StopReason::Error);
        self.watchdog.cancel_clear();
        self.terminal_native_status = terminal_status;
    }

    /// Same run/session fence as other native controls. A successful request
    /// asks the active script for one fresh journal read at its next safe
    /// boundary; it never revives a terminal run or clears its status.
    pub fn read_journal_compiled(&mut self, target: RunKey) -> Result<(), ScriptFailure> {
        let run = self
            .compiled
            .as_mut()
            .filter(|run| run.run == target)
            .ok_or_else(|| ScriptFailure {
                code: "read-journal-refused".into(),
                message: "stale native run".into(),
            })?;
        match catch_unwind(AssertUnwindSafe(|| run.script.read_journal())) {
            Ok(result) => {
                result?;
                Ok(())
            }
            Err(payload) => {
                let failure = ScriptFailure {
                    code: "read-journal-panic".into(),
                    message: panic_message(&payload).into(),
                };
                self.fail_compiled(failure.clone());
                Err(failure)
            }
        }
    }

    /// Behavioral fixtures use the same compiled instance/tick path, without
    /// adding test cards or constructors to the production registry.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn start_test_script(
        &mut self,
        script: Box<dyn Script>,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) -> Result<(), String> {
        if !matches!(self.state, RunState::Idle | RunState::Error) || self.surface_active() {
            return Err(StartError::Busy.to_string());
        }
        let selected = match selected {
            Some(selected) => selected,
            None => api::game_data::for_revision(api::selected::ClientRevision::R289)
                .map_err(|error| error.to_string())?,
        };
        let revision = selected_revision(&selected).map_err(|error| error.to_string())?;
        self.control_generation = self
            .control_generation
            .max(self.runtime_generation)
            .checked_add(1)
            .ok_or("generation exhausted")?;
        self.retained
            .get_or_insert_with(|| Arc::new(Mutex::new(RetainedMemory::default())));
        self.want_run = true;
        self.install_compiled(CompiledRun {
            script: ScriptOwner(Some(script)),
            config: PreparedConfig::new(
                crate::CompiledId("test"),
                1,
                1,
                Arc::new(SettingsBag::new()),
                (),
            ),
            pending: None,
            pending_registry: None,
            run: RunKey {
                slot: self.incarnation,
                run: self.control_generation,
                session: self.work_epoch,
            },
            selected,
            revision,
            output: Output::default(),
            actions: NativeActions { _private: () },
        });
        Ok(())
    }
}

/// The delivery that refuses a configuration before the card sees it: a
/// different card or schema, a revision no newer than the latest, or the
/// same settings. None when the configuration should be applied.
fn configure_refusal(run: &CompiledRun, config: &PreparedConfig) -> Option<CompiledDelivery> {
    if config.card() != run.config.card() || config.schema_version() != run.config.schema_version()
    {
        return Some(CompiledDelivery::Rejected(ConfigError::new(
            "",
            "config-identity",
            "configuration belongs to a different card/schema",
        )));
    }
    let latest = run.latest_config();
    if config.revision() <= latest.revision() {
        return Some(CompiledDelivery::Stale);
    }
    if config.bag() == latest.bag() {
        return Some(CompiledDelivery::Unchanged);
    }
    None
}

/// Records the card's answer to a configuration: applied, pending a boundary
/// or a restart, with the pending revision kept until it is applied.
fn apply_settings(
    run: &mut CompiledRun,
    config: Arc<PreparedConfig>,
    apply: SettingsApply,
) -> CompiledDelivery {
    match apply {
        SettingsApply::Applied => {
            run.config = config;
            run.pending = None;
            CompiledDelivery::Applied
        }
        SettingsApply::PendingBoundary | SettingsApply::RestartRequired => {
            let boundary = apply == SettingsApply::PendingBoundary;
            run.pending = Some(PendingConfig { config, boundary });
            if boundary {
                CompiledDelivery::PendingBoundary
            } else {
                CompiledDelivery::RestartRequired
            }
        }
    }
}
