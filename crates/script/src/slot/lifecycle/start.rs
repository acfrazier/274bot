//! Operator and queued surface Starts: admission into Running/Starting and
//! the spawn that installs one surface run with its immutable shared inputs.

use super::*;

impl SlotScript {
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
            RunState::Stopping => self.restart_surface_after_plain_stop(start),
            RunState::Idle | RunState::Error => self.start_surface_from_idle(start),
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

    /// A plain Stop (or a failed setup) being reaped may be followed by a
    /// Start: the queued identity waits for the reap to finish.
    fn restart_surface_after_plain_stop(
        &mut self,
        start: SurfaceStart,
    ) -> Result<(), StartLoadError> {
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

    fn start_surface_from_idle(&mut self, start: SurfaceStart) -> Result<(), StartLoadError> {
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

    /// Operator-Start bookkeeping shared by an immediate and a queued Start.
    pub(super) fn reset_for_fresh_start(&mut self) {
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

    pub(super) fn begin_start_outcome(&mut self) {
        self.start_pending = true;
        self.start_outcome = None;
    }

    /// Spawn the surface and enter Starting. A queued Start already moved
    /// the runtime generation, so its respawn does not bump it again.
    pub(in crate::slot) fn spawn_surface(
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
            return self.defer_surface_start(start, run_generation, bump);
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
        let runtime_context = self.fresh_runtime_context(run_generation);
        let raw_settings = (kind == SurfaceKind::Js).then(|| {
            let bag =
                bank_seat::bank_run_settings(start.settings_bag.as_deref(), self.bank_preferences);
            start.settings_bag.replace(Arc::new(bag))
        });
        let run = factory.spawn_with_state(
            &start,
            execution,
            Arc::clone(&self.recovery_hints),
            self.local_state.clone(),
            self.world_members,
        )?;
        if let Some(raw_settings) = raw_settings {
            start.settings_bag = raw_settings;
        }
        self.install_surface_run(start, run, runtime_context, run_generation, bump);
        Ok(())
    }

    /// A fresh runtime context for one spawned run, carrying the slot's
    /// native input and the admitted Start's source identity.
    fn fresh_runtime_context(&self, run_generation: u64) -> Arc<ScriptRuntimeContext> {
        let native_input = Arc::clone(self.runtime_context.native_input());
        let runtime_context = Arc::new(ScriptRuntimeContext::with_native_input(
            run_generation,
            native_input,
        ));
        runtime_context.set_source_identity(self.source_identity.clone());
        runtime_context
    }

    /// A queued Start waits for its loadouts: retain the Start and enter
    /// Starting without spawning; the generation moves with the bump.
    fn defer_surface_start(
        &mut self,
        start: SurfaceStart,
        run_generation: u64,
        bump: bool,
    ) -> Result<(), StartLoadError> {
        self.surface_start = Some(start);
        self.state = RunState::Starting;
        if bump {
            self.setup_generation_base = Some(self.runtime_generation);
            self.runtime_generation = run_generation;
        }
        Ok(())
    }

    /// Bind one spawned run to its fresh runtime context and reset the
    /// slot's per-start state around it.
    fn install_surface_run(
        &mut self,
        start: SurfaceStart,
        mut run: Box<dyn SurfaceRun>,
        runtime_context: Arc<ScriptRuntimeContext>,
        run_generation: u64,
        bump: bool,
    ) {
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
    }
}
