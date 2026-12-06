//! Start, restart and poll of a compiled card.

use super::*;

impl SlotScript {
    pub fn start_compiled(
        &mut self,
        account: &str,
        id: crate::CompiledId,
        bag: Arc<SettingsBag>,
        selected: Arc<api::game_data::SelectedGameData>,
        banks: Arc<api::named_banks::NamedBankFacts>,
        nav: Option<nav_planner::contract::NavLease>,
    ) -> Result<(), StartError> {
        self.start_compiled_inner(
            account,
            CompiledStartInputs {
                id,
                bag,
                selected,
                banks,
                nav,
            },
            None,
            None,
        )
    }

    /// Admit a native Start while its immutable loadout lease is still loading.
    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the existing native Start inputs and its one asynchronous loadout owner together."
    )]
    pub fn start_compiled_with_loadout_readback(
        &mut self,
        account: &str,
        id: crate::CompiledId,
        bag: Arc<SettingsBag>,
        selected: Arc<api::game_data::SelectedGameData>,
        banks: Arc<api::named_banks::NamedBankFacts>,
        nav: Option<nav_planner::contract::NavLease>,
        loadouts: Box<dyn crate::loadouts_store::StartLoadouts>,
    ) -> Result<(), StartError> {
        self.start_compiled_inner(
            account,
            CompiledStartInputs {
                id,
                bag,
                selected,
                banks,
                nav,
            },
            None,
            Some(loadouts),
        )
    }

    pub fn start_manual_walk_handover(
        &mut self,
        account: &str,
        handover: WalkHandover,
        route_run: Option<RunKey>,
        selected: Arc<api::game_data::SelectedGameData>,
        banks: Arc<api::named_banks::NamedBankFacts>,
    ) -> Result<(), StartError> {
        self.start_compiled_inner(
            account,
            CompiledStartInputs {
                id: crate::CompiledId("WalkTo"),
                bag: Arc::new(SettingsBag::new()),
                selected,
                banks,
                nav: None,
            },
            Some((handover, route_run)),
            None,
        )
    }

    pub(super) fn start_compiled_inner(
        &mut self,
        account: &str,
        inputs: CompiledStartInputs,
        manual_handover: Option<(WalkHandover, Option<RunKey>)>,
        loadouts: Option<Box<dyn crate::loadouts_store::StartLoadouts>>,
    ) -> Result<(), StartError> {
        let CompiledStartInputs {
            id,
            bag,
            selected,
            banks,
            nav,
        } = inputs;
        let (handover, route_run) = match manual_handover {
            Some((handover, route_run)) => (Some(handover), route_run),
            None => (None, None),
        };
        let card = self.admissible_card(id, &bag, &selected)?;
        let (generation, start_serial) = self.next_start_serials()?;
        let manual_bank_fetch = handover
            .as_ref()
            .map(|handover| handover.outer.allow_bank_fetch);
        let run = RunKey {
            slot: self.incarnation,
            run: generation,
            session: self.work_epoch,
        };
        let retained = self.retained_memory();
        let handover_reserved = reserve_handover(&retained, run, handover)?;
        self.admit_compiled_start(
            PendingCompiledStart {
                card,
                run,
                bag,
                selected,
                banks,
                retained,
                account: account.to_owned(),
                nav,
            },
            loadouts.is_some(),
            handover_reserved,
        )?;
        self.control_generation = generation;
        self.terminal_native_status = None;
        self.want_run = true;
        self.start_pending = true;
        self.start_outcome = None;
        let execution = self.record_execution_admission(generation, start_serial);
        if let Some(source) = loadouts {
            self.pending_start
                .as_mut()
                .expect("pending native Start")
                .loadouts = Some(PendingLoadouts { execution, source });
            if let Some(state) = &self.local_state {
                state.clear_operator_loadouts();
            }
        }
        self.state = RunState::Starting;
        self.set_manual_route_run(route_run);
        self.set_manual_route_bank_fetch(manual_bank_fetch);
        Ok(())
    }

    /// The compiled card a Start may admit: the slot is idle, bound and not
    /// blocked by a pair or a partner-capability requirement.
    fn admissible_card(
        &self,
        id: crate::CompiledId,
        bag: &SettingsBag,
        selected: &api::game_data::SelectedGameData,
    ) -> Result<&'static crate::native::CompiledCard, StartError> {
        if self.quest_pairs.as_ref().is_some_and(|pairs| pairs.busy()) {
            return Err(StartError::Unavailable("Stop this pair first".into()));
        }
        if !matches!(self.state, RunState::Idle | RunState::Error) || self.surface_active() {
            return Err(StartError::Busy);
        }
        if self.incarnation == 0 {
            return Err(StartError::Unavailable("slot worker is not bound".into()));
        }
        let card = crate::compiled_card(id)
            .ok_or_else(|| StartError::Unavailable(format!("not ported: {}", id.0).into()))?;
        if id == crate::CompiledId("Quester")
            && self.quest_pairs.is_none()
            && crate::quester::card::requires_pairs(bag, selected).map_err(StartError::Config)?
        {
            return Err(StartError::Unavailable(
                "partner capability is not installed in this Play".into(),
            ));
        }
        Ok(card)
    }

    /// The next run generation and execution start serial, in that order.
    fn next_start_serials(&mut self) -> Result<(u64, u64), StartError> {
        let generation = self
            .control_generation
            .max(self.runtime_generation)
            .checked_add(1)
            .ok_or_else(|| StartError::Unavailable("run generation exhausted".into()))?;
        let start_serial = self
            .next_execution_start_serial()
            .map_err(|error| StartError::Unavailable(error.to_string().into()))?;
        Ok((generation, start_serial))
    }

    fn retained_memory(&mut self) -> Arc<Mutex<RetainedMemory>> {
        Arc::clone(
            self.retained
                .get_or_insert_with(|| Arc::new(Mutex::new(RetainedMemory::default()))),
        )
    }

    /// Admits the start for preparation, or queues it when the worker is
    /// full or a loadout lease is still loading. A refused admission returns
    /// its walk handover reservation first.
    fn admit_compiled_start(
        &mut self,
        demand: PendingCompiledStart,
        loadouts_pending: bool,
        handover_reserved: Option<RunKey>,
    ) -> Result<(), StartError> {
        let job = if loadouts_pending {
            Err(PrepareRunError::Full)
        } else {
            demand.try_admit()
        };
        match job {
            Ok(job) => self.preparing = Some(Box::new(job)),
            Err(PrepareRunError::Full) => {
                self.pending_start = Some(Box::new(PendingStart {
                    compiled: Some(demand),
                    loadouts: None,
                }));
            }
            Err(PrepareRunError::Other(error)) => {
                if let Some(run) = handover_reserved {
                    if let Ok(mut memory) = demand.retained.lock() {
                        memory.take_walk_handover(run);
                    }
                }
                return Err(error);
            }
        }
        Ok(())
    }

    pub(in crate::slot) fn restart_compiled(&mut self, now: Instant) -> Result<(), String> {
        let current = self.compiled.as_ref().ok_or("no compiled identity")?;
        let card =
            crate::compiled_card(current.config.card()).ok_or("compiled card unavailable")?;
        let generation = self
            .control_generation
            .max(self.runtime_generation)
            .checked_add(1)
            .ok_or("run generation exhausted")?;
        let start_serial = self
            .next_execution_start_serial()
            .map_err(|error| error.to_string())?;
        let run = RunKey {
            slot: self.incarnation,
            run: generation,
            session: self.work_epoch,
        };
        // Only the accepted configuration is effective; pending edits must not
        // become active merely because the watchdog recreates the instance.
        // An accepted pending revision is not dropped: the new instance is
        // offered it again below, as a settings edit would offer it.
        let snapshot = RestartSnapshot::capture(current);
        let retained = Arc::clone(self.retained.as_ref().ok_or("no retained memory")?);
        let (input, slot) = restart_input(generation, run, &snapshot)?;
        // Do not tear down the running identity until replacement admission
        // actually succeeds. Full retains one retry demand on this slot.
        let worker = preparation::submit(
            PreparationKind::Card,
            api::identity::Scope::Slot(slot),
            input,
            move |_| PreparationResult(Some(build_restarted_run(card, run, snapshot, &retained))),
        );
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => return self.refuse_restart(error),
        };
        self.pending_compiled_restart = false;
        self.revoke_native_input();
        self.teardown_compiled(StopReason::Replaced);
        self.control_generation = generation;
        self.preparing = Some(Box::new(Preparation { generation, worker }));
        self.record_execution_admission(generation, start_serial);
        self.state = RunState::Starting;
        self.watchdog.on_restart_applied(now);
        Ok(())
    }

    /// A restart the worker could not take: a full worker keeps one retry
    /// demand for the slot, any other failure fails the compiled card.
    fn refuse_restart(&mut self, error: preparation::PreparationError) -> Result<(), String> {
        if let preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full) = error {
            self.pending_compiled_restart = true;
            self.revoke_native_input();
            return Ok(());
        }
        let message = error.to_string();
        self.fail_compiled(ScriptFailure {
            code: "restart-worker".into(),
            message: message.clone().into(),
        });
        Err(message)
    }

    pub(super) fn poll_compiled(&mut self) {
        if self
            .pending_start
            .as_ref()
            .is_some_and(|pending| pending.loadouts.is_some())
        {
            return;
        }
        if !self.admit_queued_native_start() {
            return;
        }
        if self.pending_compiled_restart && self.compiled.is_some() {
            if let Err(error) = self.restart_compiled(Instant::now()) {
                self.last_error = Some(error);
            }
            return;
        }
        self.install_finished_preparation();
    }

    /// Admits a queued native Start. Returns false when polling must stop.
    fn admit_queued_native_start(&mut self) -> bool {
        let Some(pending) = self.pending_start.take() else {
            return true;
        };
        let Some(native) = &pending.compiled else {
            return false;
        };
        if native.run.run != self.control_generation {
            return false;
        }
        match native.try_admit() {
            Ok(job) => {
                self.preparing = Some(Box::new(job));
                true
            }
            Err(PrepareRunError::Full) => {
                self.pending_start = Some(pending);
                false
            }
            Err(PrepareRunError::Other(error)) => {
                self.reject_native_start(error);
                false
            }
        }
    }

    /// Installs the finished preparation of the current generation, or
    /// rejects its Start. A finished job of an older generation is joined and
    /// dropped.
    fn install_finished_preparation(&mut self) {
        if !self.preparing.as_ref().is_some_and(|job| job.is_finished()) {
            return;
        }
        let job = self.preparing.take().expect("finished preparation");
        if job.generation != self.control_generation {
            // Joining also avoids leaving a finished packet to JoinHandle::drop.
            let _ = job.join();
            return;
        }
        let identity = job.worker.identity();
        let result = job
            .join()
            .and_then(|run| commit_pending_registry(run, identity));
        match result {
            Ok(run) => {
                self.install_compiled(run);
                self.settle_start(StartOutcome::Ready);
            }
            Err(error) => self.reject_native_start(error),
        }
    }

    pub(super) fn reject_native_start(&mut self, error: StartError) {
        self.last_error = Some(error.to_string());
        self.want_run = false;
        self.state = RunState::Idle;
        self.surface_subject_generation = None;
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        self.settle_start(StartOutcome::Rejected(error));
    }

    pub(super) fn install_compiled(&mut self, run: CompiledRun) {
        self.guardian_revoke(api::random::FightCancel::Replaced);
        if self.watchdog.state() == crate::WatchdogState::Idle {
            self.watchdog.arm_fresh(Instant::now());
        }
        self.source_identity = Some(crate::compiled_identity_key(run.config.card()));
        self.runtime_generation = run.run.run;
        self.arm_compiled_seat(run.run, run.config.card());
        self.compiled = Some(Box::new(run));
        self.last_error = None;
        self.lifecycle_receipt = None;
        self.terminal_native_status = None;
        self.ticks = 0;
        self.pending_withdraw_x = None;
        self.withdraw_x_result_seq = 0;
        self.withdraw_x_result = false;
        self.pending_bank_op = None;
        self.bank_op_result_seq = 0;
        self.bank_op_result = false;
        self.last_settings_fp = None;
        {
            self.compiled_interacts.clear();
            self.compiled_interact_outcome_seqs.clear();
            self.active_tick_error_generation = None;
        }
        self.state = if self.want_run {
            RunState::Running
        } else {
            RunState::Paused
        };
        if self.want_run {
            self.runtime_context.native_input().publish_live();
        }
    }
}

/// The captured settings of a running identity that a restart rebuilds.
struct RestartSnapshot {
    config: Arc<PreparedConfig>,
    pending: Option<PendingConfig>,
    selected: Arc<api::game_data::SelectedGameData>,
    revision: ClientRevision,
    account: Option<Box<str>>,
}

impl RestartSnapshot {
    /// The accepted configuration, its pending revision (if any) and the
    /// identity the replacement instance is built for.
    fn capture(current: &CompiledRun) -> Self {
        Self {
            config: Arc::clone(&current.config),
            pending: current.pending.as_ref().map(|pending| PendingConfig {
                config: Arc::clone(&pending.config),
                boundary: pending.boundary,
            }),
            selected: Arc::clone(&current.selected),
            revision: current.revision,
            account: current.output.account.clone(),
        }
    }
}

/// The settings admission input and slot binding of a restart.
fn restart_input(
    generation: u64,
    run: RunKey,
    snapshot: &RestartSnapshot,
) -> Result<(PreparationInput, api::identity::SlotKey), String> {
    let input = PreparationInput::for_settings(generation, snapshot.config.bag())
        .map_err(|error| error.to_string())?;
    let slot =
        api::identity::SlotKey::from_incarnation(run.slot).ok_or("slot worker is not bound")?;
    Ok((input, slot))
}

/// Creates the replacement card for a restart on the preparation worker.
fn build_restarted_run(
    card: &'static crate::native::CompiledCard,
    run: RunKey,
    snapshot: RestartSnapshot,
    shared: &Mutex<RetainedMemory>,
) -> Result<CompiledRun, StartError> {
    let RestartSnapshot {
        config,
        pending,
        selected,
        revision,
        account,
    } = snapshot;
    let mut retained = try_retained(shared)?;
    let script = catch_unwind(AssertUnwindSafe(|| {
        (card.create)(run, Arc::clone(&config), &mut retained)
    }))
    .map_err(|payload| {
        StartError::Unavailable(format!("factory panic: {}", panic_message(&payload)).into())
    })??;
    let mut script = ScriptOwner(Some(script));
    let mut output = Output {
        account,
        ..Default::default()
    };
    let (config, pending) = reoffer_pending(&mut script, &mut output, config, pending)?;
    Ok(CompiledRun {
        script,
        config,
        pending,
        pending_registry: None,
        run,
        selected,
        revision,
        output,
        actions: NativeActions { _private: () },
    })
}

/// Reserves a walk handover for a run and returns that run, or none without one.
fn reserve_handover(
    retained: &Mutex<RetainedMemory>,
    run: RunKey,
    handover: Option<WalkHandover>,
) -> Result<Option<RunKey>, StartError> {
    let Some(handover) = handover else {
        return Ok(None);
    };
    retained
        .lock()
        .map_err(|_| StartError::Unavailable("walk handover storage unavailable".into()))?
        .set_walk_handover(run, handover)?;
    Ok(Some(run))
}

/// Applies a finished run's registry snapshot before it is installed.
fn commit_pending_registry(
    mut run: CompiledRun,
    identity: api::identity::WorkIdentity,
) -> Result<CompiledRun, StartError> {
    if let Some(candidate) = run.pending_registry.take() {
        crate::quester::registry::commit_snapshot(*candidate, identity, identity)
            .map_err(prepare::registry_error)?;
    }
    Ok(run)
}
