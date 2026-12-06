//! API-owned Gatherer seat: admission, preparation, the running native tick
//! and teardown of this slot's one gather session.
use super::*;

impl SlotScript {
    pub(in crate::slot) fn start_api_gather(&mut self, token: u64, settings: &Arc<SettingsBag>) {
        if !self.surface_active() {
            return;
        }
        {
            let seat = self.api.get_or_insert_with(|| Box::new(ApiSeat::default()));
            seat.reap();
            if seat.gather.token() == Some(token)
                || seat
                    .terminal
                    .as_ref()
                    .is_some_and(|terminal| terminal.token() == token)
            {
                return;
            }
            if seat.busy() || seat.retiring.len() + seat.progress_retiring.len() >= 4 {
                // Genuine callers keep their family Busy until consuming the old
                // terminal; this also fails closed if a reserved control races it.
                seat.terminal = Some(gather_refused(token, "busy"));
                return;
            }
        }
        self.admit_api_gather(token, settings);
    }

    pub(in crate::slot) fn stop_api_gather(&mut self, token: u64) {
        if !self
            .api
            .as_ref()
            .is_some_and(|seat| seat.gather.token() == Some(token))
        {
            return;
        }
        let seat = self.api.as_mut().expect("live seat");
        let state = std::mem::take(&mut seat.gather);
        let counts = counts(seat.page.as_ref().and_then(|page| page.status.as_deref()));
        self.native_runtime.revoke();
        match state {
            GatherSeat::AwaitingAdmission { .. } => {}
            GatherSeat::Preparing { job, .. } => seat.retiring.push(job),
            GatherSeat::Running { run, .. } => {
                if let Some(error) = compiled::destroy_run(run, StopReason::Operator) {
                    self.pending_logs.push(error);
                }
            }
            GatherSeat::Idle => unreachable!(),
        }
        if let Some(retained) = &self.retained {
            *retained
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .gather() = Default::default();
        }
        seat.page = None;
        seat.terminal = Some(GatherEnd::Stopped { token, counts });
    }

    /// Deliver a lifecycle signal to the installed Gatherer card; a panic
    /// ends the session `failed`.
    pub(in crate::slot) fn signal_api_gather(&mut self, signal: impl FnOnce(&mut dyn Script)) {
        let Some(seat) = self.api.as_mut() else {
            return;
        };
        let GatherSeat::Running { run, token } = &mut seat.gather else {
            return;
        };
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| signal(&mut *run.script))) {
            let terminal = GatherEnd::Failed {
                token: *token,
                counts: counts(run.output.status.as_deref()),
                reason: panic_message(&payload).into(),
            };
            self.native_runtime.revoke();
            let GatherSeat::Running { run, .. } = std::mem::take(&mut seat.gather) else {
                unreachable!()
            };
            if let Some(error) = compiled::destroy_run(run, StopReason::Error) {
                self.pending_logs.push(error);
            }
            seat.page = None;
            seat.terminal = Some(terminal);
        }
    }

    /// Permissions from a running Load API Gather card's committed config.
    /// Applies to its native Gatherer walks, not the Load script's own rows.
    pub fn api_gather_walk_permissions(&self) -> Option<crate::native::WalkPermissions> {
        let seat = self.api.as_ref()?;
        match &seat.gather {
            GatherSeat::Running { run, .. } => Some(run.config.walk_permissions()),
            GatherSeat::Idle
            | GatherSeat::AwaitingAdmission { .. }
            | GatherSeat::Preparing { .. } => None,
        }
    }

    pub(in crate::slot) fn api_recovery_anchor(&mut self) -> Option<Option<WatchdogTile>> {
        let GatherSeat::Running { run, .. } = &self.api.as_ref()?.gather else {
            return None;
        };
        match catch_unwind(AssertUnwindSafe(|| run.script.recovery_anchor())) {
            Ok(anchor) => Some(anchor.map(|tile| WatchdogTile {
                x: tile.x,
                z: tile.z,
                level: tile.level,
            })),
            Err(payload) => {
                let seat = self.api.as_mut().expect("running seat");
                let GatherSeat::Running { token, run } = std::mem::take(&mut seat.gather) else {
                    unreachable!()
                };
                let terminal = GatherEnd::Failed {
                    token,
                    counts: counts(run.output.status.as_deref()),
                    reason: format!("gather recovery anchor panic: {}", panic_message(&payload))
                        .into(),
                };
                self.native_runtime.revoke();
                if let Some(error) = compiled::destroy_run(run, StopReason::Error) {
                    self.pending_logs.push(error);
                }
                seat.page = None;
                seat.terminal = Some(terminal);
                Some(None)
            }
        }
    }

    /// Try to promote one `AwaitingAdmission` gather into a running
    /// preparation. A full worker pool leaves the seat parked; a refused
    /// preparation clears it and publishes the refusal terminal.
    pub(in crate::slot) fn tick_api_gather_admit(&mut self, seat: &mut ApiSeat) {
        let GatherSeat::AwaitingAdmission {
            token,
            run,
            settings,
            selected,
            banks,
            retained,
            user_input,
        } = &seat.gather
        else {
            return;
        };
        match compiled::prepare_run(compiled::PendingCompiledStart {
            card: &crate::gatherer::CARD,
            run: *run,
            bag: Arc::clone(settings),
            selected: Arc::clone(selected),
            banks: Arc::clone(banks),
            retained: Arc::clone(retained),
            account: String::new(),
            nav: None,
        }) {
            Ok(job) => {
                seat.gather = GatherSeat::Preparing {
                    token: *token,
                    job,
                    user_input: *user_input,
                };
            }
            Err(compiled::PrepareRunError::Full) => {}
            Err(compiled::PrepareRunError::Other(error)) => {
                let token = *token;
                seat.gather = GatherSeat::Idle;
                seat.page = None;
                seat.terminal = Some(gather_refused(token, refusal(error)));
            }
        }
    }

    /// Install one finished preparation as a running gather. Returns
    /// `(installed, user_input)`: when `installed`, the caller republishes the
    /// seat and replays `user_input` on the card before the first native tick.
    pub(in crate::slot) fn tick_api_gather_join(&mut self, seat: &mut ApiSeat) -> (bool, bool) {
        if !matches!(
            &seat.gather,
            GatherSeat::Preparing { job, .. } if job.is_finished()
        ) {
            return (false, false);
        }
        let GatherSeat::Preparing {
            token,
            job,
            user_input,
        } = std::mem::take(&mut seat.gather)
        else {
            unreachable!()
        };
        match job.join() {
            Ok(mut run) => {
                run.rekey_session(self.api_session_epoch());
                seat.page = Some(Arc::new(GatherPage {
                    token,
                    phase: GatherPhase::Running,
                    status: None,
                }));
                seat.gather = GatherSeat::Running {
                    token,
                    run: Box::new(run),
                };
                (true, user_input)
            }
            Err(error) => {
                seat.page = None;
                seat.terminal = Some(gather_refused(token, refusal(error)));
                (false, false)
            }
        }
    }

    /// Tick one running gather seat and publish its terminal when the card
    /// completes, blocks or fails.
    pub(in crate::slot) fn tick_api_gather_running(
        &mut self,
        seat: &mut ApiSeat,
        ctx: &mut ScriptCtx<'_>,
    ) {
        let GatherSeat::Running { token, run } = &mut seat.gather else {
            return;
        };
        ctx.compiled.interacts = None;
        let result = {
            let mut retained = self
                .retained
                .as_ref()
                .expect("seat retention")
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (result, interacts) = run.tick(
                ctx,
                &mut retained,
                &mut self.native_runtime,
                None,
                self.local_state.as_deref(),
                compiled::SeatTickPorts {
                    authority: None,
                    prompt: self
                        .seat
                        .as_mut()
                        .map(|seat| seat.as_mut() as &mut dyn crate::native::SeatPromptPort),
                },
            );
            ctx.compiled.interacts = interacts;
            run.finish_tick();
            result
        };
        let changed = match seat.page.as_ref().and_then(|page| page.status.as_ref()) {
            Some(status) => run
                .output
                .status
                .as_ref()
                .is_none_or(|next| !Arc::ptr_eq(status, next)),
            None => run.output.status.is_some(),
        };
        if changed {
            seat.page = Some(Arc::new(GatherPage {
                token: *token,
                phase: GatherPhase::Running,
                status: run.output.status.clone(),
            }));
        }
        let gather_counts = counts(run.output.status.as_deref());
        let terminal = match result {
            Ok(ScriptFlow::Continue) => None,
            Ok(ScriptFlow::Complete) => Some((
                GatherEnd::Stopped {
                    token: *token,
                    counts: gather_counts,
                },
                StopReason::Completed,
            )),
            Ok(ScriptFlow::Blocked(failure)) => Some((
                GatherEnd::Blocked {
                    token: *token,
                    counts: gather_counts,
                    failure: GatherFailure {
                        code: failure.code,
                        message: failure.message,
                    },
                },
                StopReason::Error,
            )),
            Err(failure) => Some((
                GatherEnd::Failed {
                    token: *token,
                    counts: gather_counts,
                    reason: failure.message,
                },
                StopReason::Error,
            )),
        };
        if let Some((terminal, reason)) = terminal {
            self.finish_api_gather_run(seat, terminal, reason);
        }
    }

    /// Tear down one finished running gather: revoke the native runtime,
    /// destroy the run, and record the terminal page outcome.
    fn finish_api_gather_run(
        &mut self,
        seat: &mut ApiSeat,
        terminal: GatherEnd,
        reason: StopReason,
    ) {
        self.native_runtime.revoke();
        let GatherSeat::Running { run, .. } = std::mem::take(&mut seat.gather) else {
            unreachable!()
        };
        if let Some(error) = compiled::destroy_run(run, reason) {
            self.pending_logs.push(error);
        }
        seat.page = None;
        seat.terminal = Some(terminal);
    }

    /// Prepare the gather run for one admitted start: resolve the selected
    /// game data, mint a run generation, and either install a `Preparing`
    /// seat, park an `AwaitingAdmission` seat, or refuse the start.
    fn admit_api_gather(&mut self, token: u64, settings: &Arc<SettingsBag>) {
        let selected = self
            .surface_start
            .as_ref()
            .and_then(|identity| identity.game_data.clone());
        let Some(selected) = selected else {
            self.refuse_api_gather(token, "unavailable:selected game data unavailable");
            return;
        };
        let generation = self
            .control_generation
            .max(self.runtime_generation)
            .checked_add(1);
        let Some(generation) = generation else {
            self.refuse_api_gather(token, "unavailable:run generation exhausted");
            return;
        };
        let (retained, banks, run) = self.gather_admission_inputs(generation);
        let seat = self.api.as_mut().expect("admitted seat");
        match compiled::prepare_run(compiled::PendingCompiledStart {
            card: &crate::gatherer::CARD,
            run,
            bag: Arc::clone(settings),
            selected: Arc::clone(&selected),
            banks: Arc::clone(&banks),
            retained: Arc::clone(&retained),
            account: String::new(),
            nav: None,
        }) {
            Ok(job) => {
                self.control_generation = generation;
                seat.page = Some(Arc::new(GatherPage {
                    token,
                    phase: GatherPhase::Preparing,
                    status: None,
                }));
                seat.gather = GatherSeat::Preparing {
                    token,
                    job,
                    user_input: false,
                };
            }
            Err(compiled::PrepareRunError::Full) => {
                self.control_generation = generation;
                seat.page = Some(Arc::new(GatherPage {
                    token,
                    phase: GatherPhase::Preparing,
                    status: None,
                }));
                seat.gather = GatherSeat::AwaitingAdmission {
                    token,
                    run,
                    settings: Arc::clone(settings),
                    selected,
                    banks,
                    retained,
                    user_input: false,
                };
            }
            Err(compiled::PrepareRunError::Other(error)) => {
                seat.terminal = Some(gather_refused(token, refusal(error)));
            }
        }
    }

    /// Refuse one gather start before the family seat is borrowed: record the
    /// refused terminal for `token` carrying `reason`.
    fn refuse_api_gather(&mut self, token: u64, reason: &str) {
        let seat = self.api.as_mut().expect("admitted seat");
        seat.terminal = Some(gather_refused(token, reason));
    }

    /// Gather the admission inputs for one prepared start: the retained-memory
    /// handle, the named-bank facts, and the run key minted for `generation`.
    fn gather_admission_inputs(
        &mut self,
        generation: u64,
    ) -> (
        Arc<Mutex<RetainedMemory>>,
        Arc<api::named_banks::NamedBankFacts>,
        RunKey,
    ) {
        let retained = Arc::clone(
            self.retained
                .get_or_insert_with(|| Arc::new(Mutex::new(RetainedMemory::default()))),
        );
        let banks = Arc::clone(
            &self
                .surface_start
                .as_ref()
                .expect("Load identity")
                .named_banks,
        );
        let run = RunKey {
            slot: self.incarnation,
            run: generation,
            session: self
                .seat
                .as_ref()
                .map_or(self.work_epoch, |seat| seat.run().session),
        };
        (retained, banks, run)
    }
}

/// A refused gather start terminal carrying `reason`.
fn gather_refused(token: u64, reason: impl Into<Arc<str>>) -> GatherEnd {
    GatherEnd::Refused {
        token,
        reason: reason.into(),
    }
}
