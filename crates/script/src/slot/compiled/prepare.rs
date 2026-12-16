//! Off-pump preparation and destruction of compiled runs.

use super::*;

/// The inputs one compiled card's preparation reads.
pub struct PrepareRequest {
    pub id: crate::CompiledId,
    pub revision: u64,
    pub bag: Arc<SettingsBag>,
    pub selected: Arc<api::game_data::SelectedGameData>,
    pub banks: Arc<api::named_banks::NamedBankFacts>,
}

/// Prepare only; callers invoke this on a FamilyPreparation worker and never
/// persist/apply a draft before this returns a validated card-owned payload.
pub fn prepare_config(
    worker: &mut FamilyPreparation,
    request: PrepareRequest,
) -> Result<Arc<PreparedConfig>, StartError> {
    let PrepareRequest {
        id,
        revision,
        bag,
        selected,
        banks,
    } = request;
    let card = crate::compiled_card(id)
        .ok_or_else(|| StartError::Unavailable(format!("not ported: {}", id.0).into()))?;
    let client_revision = selected_revision(&selected)?;
    let mut cx = PrepareContext {
        selected,
        revision: client_revision,
        banks,
        families: worker,
        zones: None,
    };
    let config = catch_unwind(AssertUnwindSafe(|| (card.prepare)(&mut cx, revision, bag)))
        .map_err(|payload| {
            StartError::Unavailable(
                format!("preparation panic: {}", panic_message(&payload)).into(),
            )
        })??;
    if config.card() != card.id
        || config.schema_version() != card.schema_version
        || config.revision() != revision
        || revision == 0
    {
        return Err(StartError::Config(ConfigError::new(
            "",
            "prepared-identity",
            "preparer returned a different card/schema/revision",
        )));
    }
    Ok(config)
}

/// WorkAdmission never waits for a slot-owned lock. In normal slot
/// sequencing, the factory runs between ticks and this lock is free.
pub(super) fn try_retained(
    retained: &Mutex<RetainedMemory>,
) -> Result<std::sync::MutexGuard<'_, RetainedMemory>, StartError> {
    match retained.try_lock() {
        Ok(value) => Ok(value),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => Err(StartError::Unavailable(
            "retained memory is still in use during preparation".into(),
        )),
    }
}

/// Where a registration is in its off-pump steps. Each variant holds exactly
/// what its step consumes.
enum Stage {
    Decode {
        bag: Arc<SettingsBag>,
        banks: Arc<api::named_banks::NamedBankFacts>,
    },
    Configure {
        bag: Arc<SettingsBag>,
        banks: Arc<api::named_banks::NamedBankFacts>,
    },
    Construct {
        config: Arc<PreparedConfig>,
    },
    Done,
}

/// One Browse or API registration, advanced by one cooperative step per
/// preparation worker call.
struct Registration {
    stage: Stage,
    card: &'static crate::native::CompiledCard,
    run: RunKey,
    selected: Arc<api::game_data::SelectedGameData>,
    retained: Arc<Mutex<RetainedMemory>>,
    account: Option<Box<str>>,
    cold_gathering: bool,
    completed: u32,
    total: Option<u32>,
}

impl Registration {
    fn advance(
        &mut self,
        worker: &mut FamilyPreparation,
    ) -> preparation::CooperativePreparationStep<PreparationResult> {
        self.set_stage_progress();
        match self.run_stage(worker) {
            Ok(None) => preparation::CooperativePreparationStep::Continue {
                completed: self.completed,
                total: self.total,
            },
            Ok(Some(run)) => preparation::CooperativePreparationStep::Complete {
                output: PreparationResult(Some(Ok(run))),
                completed: self.total.expect("completed preparation has a known total"),
                total: self.total,
            },
            Err(error) => preparation::CooperativePreparationStep::Complete {
                output: PreparationResult(Some(Err(error))),
                completed: self.completed,
                total: self.total,
            },
        }
    }

    fn regular_total(&self) -> u32 {
        if self.cold_gathering {
            3
        } else {
            2
        }
    }

    fn set_stage_progress(&mut self) {
        let regular_total = self.regular_total();
        let cold_gathering = self.cold_gathering;
        let (completed, total) = match &self.stage {
            Stage::Decode { .. } => (0, Some(regular_total)),
            Stage::Configure { .. } => (u32::from(cold_gathering), Some(regular_total)),
            Stage::Construct { .. } => (regular_total - 1, Some(regular_total)),
            Stage::Done => unreachable!("terminal preparation step is not dispatched"),
        };
        self.completed = completed;
        self.total = total;
    }

    fn run_stage(
        &mut self,
        worker: &mut FamilyPreparation,
    ) -> Result<Option<CompiledRun>, StartError> {
        match std::mem::replace(&mut self.stage, Stage::Done) {
            Stage::Decode { bag, banks } => self.decode_step(worker, bag, banks),
            Stage::Configure { bag, banks } => self.configure_step(worker, bag, banks),
            Stage::Construct { config } => self.construct_step(config),
            Stage::Done => unreachable!("terminal preparation step is not dispatched"),
        }
    }

    fn decode_step(
        &mut self,
        worker: &mut FamilyPreparation,
        bag: Arc<SettingsBag>,
        banks: Arc<api::named_banks::NamedBankFacts>,
    ) -> Result<Option<CompiledRun>, StartError> {
        self.selected
            .prepare_gathering(worker)
            .map_err(StartError::Facts)?;
        self.completed = 1;
        self.stage = Stage::Configure { bag, banks };
        Ok(None)
    }

    fn configure_step(
        &mut self,
        worker: &mut FamilyPreparation,
        bag: Arc<SettingsBag>,
        banks: Arc<api::named_banks::NamedBankFacts>,
    ) -> Result<Option<CompiledRun>, StartError> {
        let config = prepare_config(
            worker,
            PrepareRequest {
                id: self.card.id,
                revision: 1,
                bag,
                selected: Arc::clone(&self.selected),
                banks,
            },
        )?;
        self.completed = self.regular_total() - 1;
        self.stage = Stage::Construct { config };
        Ok(None)
    }

    fn construct_step(
        &mut self,
        config: Arc<PreparedConfig>,
    ) -> Result<Option<CompiledRun>, StartError> {
        let card = self.card;
        let run = self.run;
        let revision = selected_revision(&self.selected)?;
        let mut retained = try_retained(&self.retained)?;
        let script = catch_unwind(AssertUnwindSafe(|| {
            (card.create)(run, Arc::clone(&config), &mut retained)
        }))
        .map_err(|payload| {
            StartError::Unavailable(format!("factory panic: {}", panic_message(&payload)).into())
        })??;
        Ok(Some(CompiledRun {
            script: ScriptOwner(Some(script)),
            config,
            pending: None,
            run,
            selected: Arc::clone(&self.selected),
            revision,
            output: Output {
                account: self.account.take(),
                ..Default::default()
            },
            actions: NativeActions { _private: () },
        }))
    }
}

fn submit_error(error: preparation::PreparationError) -> PrepareRunError {
    match error {
        preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full) => {
            PrepareRunError::Full
        }
        preparation::PreparationError::Refused(refusal) => {
            PrepareRunError::Other(StartError::WorkRefused(refusal))
        }
        other => PrepareRunError::Other(StartError::Unavailable(other.to_string().into())),
    }
}

fn initial_stage(
    cold_gathering: bool,
    bag: Arc<SettingsBag>,
    banks: Arc<api::named_banks::NamedBankFacts>,
) -> Stage {
    if cold_gathering {
        Stage::Decode { bag, banks }
    } else {
        Stage::Configure { bag, banks }
    }
}

/// The single off-pump registration transaction used by Browse and API seats.
pub(in crate::slot) fn prepare_run(
    PendingCompiledStart {
        card,
        run,
        bag,
        selected,
        banks,
        retained,
        account,
    }: PendingCompiledStart,
) -> Result<Preparation, PrepareRunError> {
    let cold_gathering =
        card.id == crate::CompiledId("Gatherer") && selected.try_gathering().is_none();
    let settings_input =
        PreparationInput::for_settings(run.run, &bag).map_err(StartError::WorkRefused)?;
    let input = if cold_gathering {
        settings_input.with_gathering_family_decode()
    } else {
        settings_input
    };
    let slot = api::identity::SlotKey::from_incarnation(run.slot)
        .ok_or_else(|| StartError::Unavailable("slot worker is not bound".into()))?;
    let stage = initial_stage(cold_gathering, bag, banks);
    let mut registration = Registration {
        stage,
        card,
        run,
        selected,
        retained,
        account: Some(account.into_boxed_str()),
        cold_gathering,
        completed: 0,
        total: None,
    };
    let worker = preparation::submit_cooperative(
        PreparationKind::Profile,
        api::identity::Scope::Slot(slot),
        input,
        move |worker| registration.advance(worker),
    )
    .map_err(submit_error)?;
    Ok(Preparation {
        generation: run.run,
        worker,
    })
}

fn build_native_run(
    run: RunKey,
    selected: Arc<api::game_data::SelectedGameData>,
    account: String,
    build: impl FnOnce(
        &Arc<api::game_data::SelectedGameData>,
    ) -> Result<(Box<dyn Script>, Arc<PreparedConfig>), StartError>,
) -> Result<CompiledRun, StartError> {
    let revision = selected_revision(&selected)?;
    let (script, config) =
        catch_unwind(AssertUnwindSafe(|| build(&selected))).map_err(|payload| {
            StartError::Unavailable(
                format!("preparation panic: {}", panic_message(&payload)).into(),
            )
        })??;
    Ok(CompiledRun {
        script: ScriptOwner(Some(script)),
        config,
        pending: None,
        run,
        selected,
        revision,
        output: Output {
            account: Some(account.into_boxed_str()),
            ..Default::default()
        },
        actions: NativeActions { _private: () },
    })
}

/// Off-pump preparation for an API seat's unlisted native card.
pub(in crate::slot) fn prepare_native_run(
    run: RunKey,
    selected: Arc<api::game_data::SelectedGameData>,
    account: String,
    build: impl FnOnce(
            &Arc<api::game_data::SelectedGameData>,
        ) -> Result<(Box<dyn Script>, Arc<PreparedConfig>), StartError>
        + Send
        + 'static,
) -> Result<Preparation, PrepareRunError> {
    let slot = api::identity::SlotKey::from_incarnation(run.slot).ok_or_else(|| {
        PrepareRunError::Other(StartError::Unavailable("slot worker is not bound".into()))
    })?;
    let input = PreparationInput::new(
        run.run,
        account.capacity(),
        2 * 1024 * 1024,
        2 * 1024 * 1024,
    )
    .map_err(|error| PrepareRunError::Other(StartError::WorkRefused(error)))?;
    let worker = preparation::submit(
        PreparationKind::Card,
        api::identity::Scope::Slot(slot),
        input,
        move |_| PreparationResult(Some(build_native_run(run, selected, account, build))),
    )
    .map_err(submit_error)?;
    Ok(Preparation {
        generation: run.run,
        worker,
    })
}

pub(in crate::slot) fn destroy_run(
    mut run: Box<CompiledRun>,
    reason: StopReason,
) -> Option<String> {
    let stopped = run.script.stop_with_output(reason, &mut run.output);
    let dropped = catch_unwind(AssertUnwindSafe(|| drop(run)));
    match stopped {
        Some(error) => Some(error),
        None => dropped
            .err()
            .map(|payload| format!("script drop panic: {}", panic_message(&payload))),
    }
}
