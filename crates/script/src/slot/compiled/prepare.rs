//! Off-pump preparation and destruction of compiled runs.

use super::*;

/// The inputs one compiled card's preparation reads.
pub struct PrepareRequest {
    pub id: crate::CompiledId,
    pub revision: u64,
    pub bag: Arc<SettingsBag>,
    pub selected: Arc<api::game_data::SelectedGameData>,
    pub banks: Arc<api::named_banks::NamedBankFacts>,
    pub quester: Option<crate::quester::card::QuesterRegistryReady>,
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
        quester,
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
    let config = catch_unwind(AssertUnwindSafe(|| {
        run_card_preparation(card, &mut cx, revision, bag, quester)
    }))
    .map_err(|payload| {
        StartError::Unavailable(format!("preparation panic: {}", panic_message(&payload)).into())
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

/// The card's own preparer, or the Quester registry preparer for the Quester
/// card. Another card never receives a Quester registry.
fn run_card_preparation(
    card: &'static crate::native::CompiledCard,
    cx: &mut PrepareContext<'_>,
    revision: u64,
    bag: Arc<SettingsBag>,
    quester: Option<crate::quester::card::QuesterRegistryReady>,
) -> Result<Arc<PreparedConfig>, StartError> {
    if card.id == crate::quester::card::CARD.id {
        let ready = quester.ok_or_else(|| {
            StartError::Unavailable("Quester registry preparation is missing".into())
        })?;
        crate::quester::card::prepare_with_registry(cx, revision, bag, ready)
    } else if quester.is_some() {
        Err(StartError::Unavailable(
            "unexpected Quester registry for another card".into(),
        ))
    } else {
        (card.prepare)(cx, revision, bag)
    }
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

/// The Quester-only state of a registration: the folder source, the registry
/// preparation and its result. Other cards never allocate one.
struct QuesterState {
    bag: Option<Arc<SettingsBag>>,
    banks: Option<Arc<api::named_banks::NamedBankFacts>>,
    source: Option<crate::quester::registry::FolderSource>,
    preparation: Option<Box<crate::quester::registry::RegistryPreparation<'static>>>,
    quests: Option<Arc<api::quest_facts::QuestCatalog>>,
    pending: Option<Box<crate::quester::registry::PreparedRegistry>>,
    nav: Option<nav_planner::contract::NavLease>,
    actions: u32,
}

/// Where a registration is in its off-pump steps. Each variant holds exactly
/// what its step consumes.
enum Stage {
    Quester {
        state: Box<QuesterState>,
        configuring: bool,
    },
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
        quester: Option<Box<QuesterState>>,
    },
    Done,
}

/// One Browse or API registration, advanced by one cooperative step per
/// preparation worker call. `completed` and `total` are the progress the
/// worker reports for the step.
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

    /// The progress the current stage reports before its step runs.
    fn set_stage_progress(&mut self) {
        let regular_total = self.regular_total();
        let cold_gathering = self.cold_gathering;
        let (completed, total) = match &self.stage {
            Stage::Quester {
                state,
                configuring: false,
            } => (state.actions, None),
            Stage::Quester {
                state,
                configuring: true,
            } => (state.actions + 1, Some(state.actions + 2)),
            Stage::Decode { .. } => (0, Some(regular_total)),
            Stage::Configure { .. } => (u32::from(cold_gathering), Some(regular_total)),
            Stage::Construct {
                quester: Some(state),
                ..
            } => (state.actions + 1, Some(state.actions + 2)),
            Stage::Construct { quester: None, .. } => (regular_total - 1, Some(regular_total)),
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
            Stage::Quester {
                state,
                configuring: false,
            } => self.registry_step(worker, state),
            Stage::Quester {
                state,
                configuring: true,
            } => self.configure_quester_step(worker, state),
            Stage::Decode { bag, banks } => self.decode_step(worker, bag, banks),
            Stage::Configure { bag, banks } => self.configure_step(worker, bag, banks),
            Stage::Construct { config, quester } => self.construct_step(config, quester),
            Stage::Done => unreachable!("terminal preparation step is not dispatched"),
        }
    }

    /// One registry-preparation step; the candidate it yields goes to the
    /// configure stage.
    fn registry_step(
        &mut self,
        worker: &mut FamilyPreparation,
        mut state: Box<QuesterState>,
    ) -> Result<Option<CompiledRun>, StartError> {
        state.actions = state
            .actions
            .checked_add(1)
            .expect("bounded Quester registry action count");
        self.completed = state.actions;
        if state.preparation.is_none() {
            let quests = Arc::new(
                api::quest_facts::QuestCatalog::from_identity(self.selected.quest_identity())
                    .map_err(StartError::Facts)?,
            );
            let source = state.source.take().expect("Quester folder source captured");
            let preparation = crate::quester::registry::RegistryPreparation::from_source(
                source,
                Arc::clone(&self.selected),
                Arc::clone(&quests),
                state.nav.take(),
            )
            .map_err(registry_error)?;
            state.preparation = Some(Box::new(preparation));
            state.quests = Some(quests);
        }
        let preparation = state
            .preparation
            .as_mut()
            .expect("registry preparation initialized");
        match preparation.step(worker).map_err(registry_error)? {
            Some(candidate) => {
                state.preparation = None;
                state.pending = Some(Box::new(candidate));
                self.total = Some(state.actions);
                self.stage = Stage::Quester {
                    state,
                    configuring: true,
                };
            }
            None => {
                self.stage = Stage::Quester {
                    state,
                    configuring: false,
                };
            }
        }
        Ok(None)
    }

    fn configure_quester_step(
        &mut self,
        worker: &mut FamilyPreparation,
        mut state: Box<QuesterState>,
    ) -> Result<Option<CompiledRun>, StartError> {
        let ready = crate::quester::card::QuesterRegistryReady::new(
            state
                .pending
                .as_ref()
                .expect("Quester registry prepared")
                .registry()
                .clone(),
            state.quests.take().expect("Quester quest facts prepared"),
        );
        let config = prepare_config(
            worker,
            PrepareRequest {
                id: self.card.id,
                revision: 1,
                bag: state.bag.take().expect("Quester settings retained"),
                selected: Arc::clone(&self.selected),
                banks: state.banks.take().expect("Quester banks retained"),
                quester: Some(ready),
            },
        )?;
        self.completed = state.actions + 1;
        self.stage = Stage::Construct {
            config,
            quester: Some(state),
        };
        Ok(None)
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
                quester: None,
            },
        )?;
        self.completed = self.regular_total() - 1;
        self.stage = Stage::Construct {
            config,
            quester: None,
        };
        Ok(None)
    }

    /// The last step: create the card's script and hand back the finished run.
    fn construct_step(
        &mut self,
        config: Arc<PreparedConfig>,
        mut quester: Option<Box<QuesterState>>,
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
            pending_registry: quester.as_mut().and_then(|state| state.pending.take()),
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

/// Maps a registry preparation failure onto the card start error.
pub(super) fn registry_error(error: crate::quester::compile::CompileError) -> StartError {
    StartError::Unavailable(
        format!(
            "{}: {}",
            error.code,
            error.detail.as_deref().unwrap_or("Path reload failed")
        )
        .into(),
    )
}

/// Maps a cooperative-submission failure onto the caller's refusal.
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

/// The Quester registration's state, or none for every other card.
fn quester_state(
    bag: &Arc<SettingsBag>,
    banks: &Arc<api::named_banks::NamedBankFacts>,
    nav: Option<nav_planner::contract::NavLease>,
) -> Box<QuesterState> {
    Box::new(QuesterState {
        bag: Some(Arc::clone(bag)),
        banks: Some(Arc::clone(banks)),
        source: Some(crate::quester::registry::source_for_preparation()),
        preparation: None,
        quests: None,
        pending: None,
        nav,
        actions: 0,
    })
}

/// The first stage of a registration: the Quester registry, the gathering
/// family decode, or the direct configure step.
fn initial_stage(
    quester: Option<Box<QuesterState>>,
    cold_gathering: bool,
    bag: Arc<SettingsBag>,
    banks: Arc<api::named_banks::NamedBankFacts>,
) -> Stage {
    if let Some(state) = quester {
        Stage::Quester {
            state,
            configuring: false,
        }
    } else if cold_gathering {
        Stage::Decode { bag, banks }
    } else {
        Stage::Configure { bag, banks }
    }
}

/// The off-pump admission input: settings, plus the Quester folder source
/// or the gathering decode when the card needs them.
fn registration_input(
    run: RunKey,
    settings_input: PreparationInput,
    quester: Option<&QuesterState>,
    cold_gathering: bool,
) -> Result<PreparationInput, StartError> {
    if let Some(state) = quester {
        PreparationInput::for_quester_folder(
            run.run,
            settings_input,
            state.source.as_ref().expect("Quester source captured"),
        )
        .map_err(StartError::WorkRefused)
    } else if cold_gathering {
        Ok(settings_input.with_gathering_family_decode())
    } else {
        Ok(settings_input)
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
        nav,
    }: PendingCompiledStart,
) -> Result<Preparation, PrepareRunError> {
    let quester = card.id == crate::quester::card::CARD.id;
    let cold_gathering =
        card.id == crate::CompiledId("Gatherer") && selected.try_gathering().is_none();
    let settings_input =
        PreparationInput::for_settings(run.run, &bag).map_err(StartError::WorkRefused)?;
    // Charge folder retention only for an enabled source. Keep that exact
    // source for the worker; a later settings change fails the publish fence.
    // The Quester-only state lives in its Stage variant. Other cards pay no
    // per-profile registry allocation or pointer in their admission closure.
    let quester_state = quester.then(|| quester_state(&bag, &banks, nav));
    let input = registration_input(
        run,
        settings_input,
        quester_state.as_deref(),
        cold_gathering,
    )?;
    let slot = api::identity::SlotKey::from_incarnation(run.slot)
        .ok_or_else(|| StartError::Unavailable("slot worker is not bound".into()))?;
    let stage = initial_stage(quester_state, cold_gathering, bag, banks);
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

/// Builds the card on the preparation worker for an API seat's native run.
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
        pending_registry: None,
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

/// Off-pump preparation for an API seat's unlisted native card (no Browse
/// registry entry): `build` creates the card from the selected data on the
/// preparation worker and returns its prepared configuration.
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
