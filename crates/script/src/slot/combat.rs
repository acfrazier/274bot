//! The API-owned combat seat: one `api.combat.fight` session per slot.
//!
//! Lifecycle mirrors the gather seat (preparing off-pump, running, one
//! retained terminal per token). Whenever the seat drops a card — settled,
//! stopped, reset or torn down — it first hands the card's remaining
//! accepted Combat raises to the host's off-click pump, before any revoke,
//! as operator Stop does for a compiled card.
//!
//! Pause, reconnect and manual movement cancel an admitted session at any
//! lifecycle point: a preparing session records the cause and settles
//! `interrupted` on its next eligible tick without installing its card; an
//! installed card cancels its fight, begun or not, and settles after its
//! scoped prayer clear.
use super::*;
use crate::api_combat::InterruptCause;
use crate::combat::CombatTables;
use crate::native::{PreparedConfig, Script};

/// A lifecycle event that cancels an admitted session.
#[derive(Clone, Copy)]
pub(super) enum Cancel {
    Pause,
    Reconnect,
}

impl Cancel {
    fn cause(self) -> InterruptCause {
        match self {
            Self::Pause => InterruptCause::Pause,
            Self::Reconnect => InterruptCause::Reconnect,
        }
    }
}

#[derive(Default)]
pub(super) enum CombatSeat {
    #[default]
    Idle,
    AwaitingAdmission {
        token: u64,
        run: RunKey,
        selected: Arc<api::game_data::SelectedGameData>,
        request: Arc<CombatSessionRequest>,
        cell: SettleCell,
        cancelled: Option<InterruptCause>,
        #[cfg(feature = "neural-combat")]
        neural_declined: bool,
    },
    Preparing {
        token: u64,
        job: Preparation,
        cell: SettleCell,
        /// The first cancellation seen before install.
        cancelled: Option<InterruptCause>,
        #[cfg(feature = "neural-combat")]
        request: Arc<CombatSessionRequest>,
        #[cfg(feature = "neural-combat")]
        neural_declined: bool,
    },
    Running {
        token: u64,
        run: Box<CompiledRun>,
        cell: SettleCell,
    },
    /// A host-owned neural combat session (`api.combat.neural`). The host
    /// starts and steps it; this seat holds the request open and records the
    /// host's report. It owns the foreground like a fight.
    #[cfg(feature = "neural-combat")]
    Neural {
        token: u64,
        /// The request, until the host takes it to start the session.
        pending: Option<Box<crate::neural_combat::NeuralCombatConfig>>,
    },
    /// A native `api.combat.fight` session delegated to the host's `NeuralCombatHub`
    /// under `CombatEngineMode::NeuralPolicy`.
    #[cfg(feature = "neural-combat")]
    NativeNeural {
        token: u64,
        target_npc_id: Option<i32>,
    },
}

impl CombatSeat {
    pub(super) fn token(&self) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::AwaitingAdmission { token, .. }
            | Self::Preparing { token, .. }
            | Self::Running { token, .. } => Some(*token),
            #[cfg(feature = "neural-combat")]
            Self::Neural { token, .. } | Self::NativeNeural { token, .. } => Some(*token),
        }
    }
}

fn running_page(token: u64, status: Option<Arc<ScriptStatus>>) -> Arc<CombatPage> {
    Arc::new(CombatPage {
        token,
        phase: GatherPhase::Running,
        status,
    })
}

fn preparing_page(token: u64) -> Arc<CombatPage> {
    Arc::new(CombatPage {
        token,
        phase: GatherPhase::Preparing,
        status: None,
    })
}

fn terminal(token: u64, settle: Settle) -> CombatEnd {
    match settle {
        Settle::Fought(report) => CombatEnd::Fought { token, report },
        Settle::Interrupted(cause) => CombatEnd::Interrupted { token, cause },
        Settle::Refused(reason) => CombatEnd::Refused { token, reason },
        Settle::Failed(reason) => CombatEnd::Failed { token, reason },
    }
}

fn prepare_combat(
    run: RunKey,
    selected: Arc<api::game_data::SelectedGameData>,
    request: Arc<CombatSessionRequest>,
    cell: &SettleCell,
) -> Result<Preparation, compiled::PrepareRunError> {
    let card_cell = Arc::clone(cell);
    compiled::prepare_native_run(run, selected, String::new(), move |data| {
        build_combat_card(data, &request, card_cell)
    })
}

/// One session's card, built from the selected revision's combat tables.
fn build_combat_card(
    data: &Arc<api::game_data::SelectedGameData>,
    request: &CombatSessionRequest,
    card_cell: SettleCell,
) -> Result<(Box<dyn Script>, Arc<PreparedConfig>), StartError> {
    let tables = CombatTables::shared_or_build(Arc::clone(data))
        .map_err(|_| StartError::Unavailable("combat tables unavailable".into()))?;
    let native = request.resolve(&tables).map_err(StartError::Config)?;
    let config = PreparedConfig::new(
        crate::combat_session::CARD_ID,
        1,
        1,
        Arc::new(SettingsBag::new()),
        (),
    );
    let card: Box<dyn Script> =
        Box::new(CombatSessionCard::new(Arc::new(native), tables, card_cell));
    Ok((card, config))
}

/// Admit a session that waits for a preparation slot: it prepares now, or
/// settles its cancellation or refusal. `false` ends the tick, because the
/// session settled or is still waiting.
fn admit_awaiting_combat(seat: &mut ApiSeat) -> bool {
    let CombatSeat::AwaitingAdmission {
        token,
        run,
        selected,
        request,
        cell,
        cancelled,
        #[cfg(feature = "neural-combat")]
        neural_declined,
    } = &seat.combat
    else {
        return true;
    };
    if let Some(cause) = *cancelled {
        let token = *token;
        seat.combat = CombatSeat::Idle;
        seat.combat_page = None;
        seat.combat_terminal = Some(CombatEnd::Interrupted { token, cause });
        return false;
    }
    match prepare_combat(*run, Arc::clone(selected), Arc::clone(request), cell) {
        Ok(job) => {
            seat.combat = CombatSeat::Preparing {
                token: *token,
                job,
                cell: Arc::clone(cell),
                cancelled: None,
                #[cfg(feature = "neural-combat")]
                request: Arc::clone(request),
                #[cfg(feature = "neural-combat")]
                neural_declined: *neural_declined,
            };
            true
        }
        Err(compiled::PrepareRunError::Full) => false,
        Err(compiled::PrepareRunError::Other(error)) => {
            let token = *token;
            seat.combat = CombatSeat::Idle;
            seat.combat_page = None;
            seat.combat_terminal = Some(CombatEnd::Refused {
                token,
                reason: refusal(error).into(),
            });
            false
        }
    }
}

/// The terminal that a finished combat frame settles with, or `None` while the
/// session continues.
fn combat_flow_end(
    token: u64,
    result: Result<ScriptFlow, ScriptFailure>,
    cell: &SettleCell,
) -> Option<CombatEnd> {
    Some(match result {
        Ok(ScriptFlow::Continue) => return None,
        Ok(ScriptFlow::Complete) => {
            let settle = cell
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            settle.map_or_else(
                || CombatEnd::Failed {
                    token,
                    reason: "no settlement".into(),
                },
                |settle| terminal(token, settle),
            )
        }
        Ok(ScriptFlow::Blocked(failure)) => CombatEnd::Failed {
            token,
            reason: failure.code,
        },
        Err(failure) => CombatEnd::Failed {
            token,
            reason: failure.message,
        },
    })
}

impl SlotScript {
    pub(in crate::slot) fn start_api_combat(
        &mut self,
        token: u64,
        request: &Arc<CombatSessionRequest>,
    ) {
        if !self.surface_active() {
            return;
        }
        let identity = self.combat_run_identity();
        let seat = self.api.get_or_insert_with(|| Box::new(ApiSeat::default()));
        seat.reap();
        if seat.combat.token() == Some(token)
            || seat
                .combat_terminal
                .as_ref()
                .is_some_and(|terminal| terminal.token() == token)
        {
            return;
        }
        let refuse = |seat: &mut ApiSeat, reason: &str| {
            seat.combat_terminal = Some(CombatEnd::Refused {
                token,
                reason: reason.into(),
            });
        };
        if seat.busy() || seat.retiring.len() + seat.progress_retiring.len() >= 4 {
            refuse(seat, "busy");
            return;
        }
        let (run, generation, selected) = match identity {
            Ok(identity) => identity,
            Err(reason) => {
                refuse(seat, reason);
                return;
            }
        };
        let cell = SettleCell::default();
        let prepared = prepare_combat(run, Arc::clone(&selected), Arc::clone(request), &cell);
        match prepared {
            Ok(job) => {
                self.control_generation = generation;
                seat.combat_page = Some(preparing_page(token));
                seat.combat = CombatSeat::Preparing {
                    token,
                    job,
                    cell,
                    cancelled: None,
                    #[cfg(feature = "neural-combat")]
                    request: Arc::clone(request),
                    #[cfg(feature = "neural-combat")]
                    neural_declined: false,
                };
            }
            Err(compiled::PrepareRunError::Full) => {
                self.control_generation = generation;
                seat.combat_page = Some(preparing_page(token));
                seat.combat = CombatSeat::AwaitingAdmission {
                    token,
                    run,
                    selected,
                    request: Arc::clone(request),
                    cell,
                    cancelled: None,
                    #[cfg(feature = "neural-combat")]
                    neural_declined: false,
                };
            }
            Err(compiled::PrepareRunError::Other(error)) => refuse(seat, &refusal(error)),
        }
    }

    /// The selected facts, run generation and run key that a new combat session
    /// runs under.
    fn combat_run_identity(
        &self,
    ) -> Result<(RunKey, u64, Arc<api::game_data::SelectedGameData>), &'static str> {
        let selected = self
            .surface_start
            .as_ref()
            .and_then(|identity| identity.game_data.clone())
            .ok_or("unavailable:selected game data unavailable")?;
        let generation = self
            .control_generation
            .max(self.runtime_generation)
            .checked_add(1)
            .ok_or("unavailable:run generation exhausted")?;
        let run = RunKey {
            slot: self.incarnation,
            run: generation,
            session: self
                .seat
                .as_ref()
                .map_or(self.work_epoch, |seat| seat.run().session),
        };
        Ok((run, generation, selected))
    }

    /// Hand a dropped card's owed raises to the host, then destroy it.
    fn retire_combat_run(&mut self, run: Box<CompiledRun>, reason: StopReason) {
        match catch_unwind(AssertUnwindSafe(|| run.script.prayer_cleanup())) {
            Ok(owned) => self.stop_prayer_cleanup.merge(owned),
            Err(payload) => self.pending_logs.push(format!(
                "combat prayer cleanup snapshot panic: {}",
                panic_message(&payload)
            )),
        }
        self.native_runtime.revoke();
        if let Some(error) = compiled::destroy_run(run, reason) {
            self.pending_logs.push(error);
        }
    }

    pub(super) fn stop_api_combat(&mut self, token: u64) {
        let Some(seat) = self.api.as_mut() else {
            return;
        };
        if seat.combat.token() != Some(token) {
            return;
        }
        let state = std::mem::take(&mut seat.combat);
        seat.combat_page = None;
        seat.combat_terminal = Some(CombatEnd::Stopped { token });
        match state {
            CombatSeat::AwaitingAdmission { .. } => {}
            CombatSeat::Preparing { job, .. } => seat.retiring.push(job),
            CombatSeat::Running { run, .. } => self.retire_combat_run(run, StopReason::Operator),
            #[cfg(feature = "neural-combat")]
            CombatSeat::Neural { .. } | CombatSeat::NativeNeural { .. } => {}
            CombatSeat::Idle => unreachable!(),
        }
    }

    pub(super) fn tick_api_combat(&mut self, seat: &mut ApiSeat, ctx: &mut ScriptCtx<'_>) {
        if !admit_awaiting_combat(seat) {
            return;
        }
        if let CombatSeat::Preparing {
            cancelled: Some(cause),
            ..
        } = &seat.combat
        {
            let cause = *cause;
            let CombatSeat::Preparing { token, job, .. } = std::mem::take(&mut seat.combat) else {
                unreachable!()
            };
            seat.retiring.push(job);
            seat.combat_page = None;
            seat.combat_terminal = Some(CombatEnd::Interrupted { token, cause });
            return;
        }
        if matches!(&seat.combat, CombatSeat::Preparing { job, .. } if job.is_finished()) {
            self.install_finished_combat(seat);
            return;
        }
        self.tick_running_combat(seat, ctx);
    }

    /// Install a finished preparation as the running card, or settle its refusal.
    fn install_finished_combat(&mut self, seat: &mut ApiSeat) {
        let CombatSeat::Preparing {
            token, job, cell, ..
        } = std::mem::take(&mut seat.combat)
        else {
            unreachable!()
        };
        match job.join() {
            Ok(mut run) => {
                run.rekey_session(self.api_session_epoch());
                seat.combat_page = Some(running_page(token, None));
                seat.combat = CombatSeat::Running {
                    token,
                    run: Box::new(run),
                    cell,
                };
            }
            Err(error) => {
                seat.combat_page = None;
                seat.combat_terminal = Some(CombatEnd::Refused {
                    token,
                    reason: refusal(error).into(),
                });
            }
        }
    }

    /// Run one frame of the installed card, and settle its terminal when that
    /// frame ends the session.
    fn tick_running_combat(&mut self, seat: &mut ApiSeat, ctx: &mut ScriptCtx<'_>) {
        let CombatSeat::Running { token, run, cell } = &mut seat.combat else {
            return;
        };
        let token = *token;
        ctx.compiled.interacts = None;
        let result = {
            let mut retained = self
                .retained
                .get_or_insert_with(|| Arc::new(Mutex::new(RetainedMemory::default())))
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (result, interacts) = run.tick(
                ctx,
                &mut retained,
                &mut self.native_runtime,
                None,
                self.local_state.as_deref(),
                crate::slot::compiled::SeatTickPorts {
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
        let changed = match seat
            .combat_page
            .as_ref()
            .and_then(|page| page.status.as_ref())
        {
            Some(status) => run
                .output
                .status
                .as_ref()
                .is_none_or(|next| !Arc::ptr_eq(status, next)),
            None => run.output.status.is_some(),
        };
        if changed {
            seat.combat_page = Some(running_page(token, run.output.status.clone()));
        }
        let Some(end) = combat_flow_end(token, result, cell) else {
            return;
        };
        let CombatSeat::Running { run, .. } = std::mem::take(&mut seat.combat) else {
            unreachable!()
        };
        seat.combat_page = None;
        seat.combat_terminal = Some(end);
        self.retire_combat_run(run, StopReason::Completed);
    }

    pub(super) fn interrupt_api_combat(&mut self, event: Interrupt) {
        if event == Interrupt::Pause {
            self.cancel_api_combat(Cancel::Pause);
        }
    }

    /// Cancel the admitted session wherever it is in its lifecycle.
    pub(super) fn cancel_api_combat(&mut self, cancel: Cancel) {
        let Some(seat) = self.api.as_mut() else {
            return;
        };
        let (token, run) = match &mut seat.combat {
            CombatSeat::Idle => return,
            CombatSeat::AwaitingAdmission { cancelled, .. }
            | CombatSeat::Preparing { cancelled, .. } => {
                cancelled.get_or_insert(cancel.cause());
                return;
            }
            CombatSeat::Running { token, run, .. } => (*token, run),
            #[cfg(feature = "neural-combat")]
            CombatSeat::Neural { token, .. } | CombatSeat::NativeNeural { token, .. } => {
                let token = *token;
                seat.combat = CombatSeat::Idle;
                seat.combat_page = None;
                seat.combat_terminal = Some(CombatEnd::Interrupted {
                    token,
                    cause: cancel.cause(),
                });
                self.settle_api_seat_terminals();
                return;
            }
        };
        let signal = || match cancel {
            Cancel::Pause => run.script.interrupt(Interrupt::Pause),
            Cancel::Reconnect => run.script.interrupt(Interrupt::SessionEnded),
        };
        if let Err(payload) = catch_unwind(AssertUnwindSafe(signal)) {
            let CombatSeat::Running { run, .. } = std::mem::take(&mut seat.combat) else {
                unreachable!()
            };
            seat.combat_page = None;
            seat.combat_terminal = Some(CombatEnd::Failed {
                token,
                reason: panic_message(&payload).into(),
            });
            self.retire_combat_run(run, StopReason::Error);
        }
    }

    /// A reconnect keeps the session but cancels its fight: the card settles
    /// `interrupted` / `reconnect` in the new session after its scoped
    /// clear. A reset ends it with no terminal.
    pub(super) fn combat_session_boundary(&mut self, reconnect: bool) {
        let Some(seat) = self.api.as_mut() else {
            return;
        };
        if reconnect {
            if let CombatSeat::Running { run, .. } = &mut seat.combat {
                run.rekey_session(self.work_epoch);
            }
            self.cancel_api_combat(Cancel::Reconnect);
            return;
        }
        seat.combat_page = None;
        seat.combat_terminal = None;
        match std::mem::take(&mut seat.combat) {
            CombatSeat::AwaitingAdmission { .. } => {}
            CombatSeat::Preparing { job, .. } => seat.retiring.push(job),
            CombatSeat::Running { run, .. } => self.retire_combat_run(run, StopReason::Replaced),
            #[cfg(feature = "neural-combat")]
            CombatSeat::Neural { .. } | CombatSeat::NativeNeural { .. } => {}
            CombatSeat::Idle => {}
        }
    }

    pub(super) fn teardown_api_combat(&mut self, seat: &mut ApiSeat, reason: StopReason) {
        if let CombatSeat::Running { run, .. } = std::mem::take(&mut seat.combat) {
            self.retire_combat_run(run, reason);
        }
    }
}

#[cfg(feature = "neural-combat")]
#[path = "combat_neural.rs"]
mod neural;
