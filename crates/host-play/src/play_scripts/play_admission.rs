//! Play-side script admission: the Start entry points, the shared Start
//! handle, the hold token and the off-pump prepared-config transaction.
use std::sync::Arc;

use super::nav_paint::ScriptNavPaint;
use super::prepared_config::PreparedScriptConfig;
use super::slot_lifecycle::retire_script_run_status;
use super::start_handle::{ScriptStartHandle, StartRequest};
use crate::script_runtime::{poll_start, script_slot, script_slot_or_insert};
use crate::Play;

/// One cooperative preparation stage; the bag rides the stage until the
/// stage settles it.
enum PrepareStage {
    Registry(Arc<script::native::SettingsBag>),
    Decode(Arc<script::native::SettingsBag>),
    Configure(Arc<script::native::SettingsBag>),
    Done,
}

/// Bounded state one cooperative Quester/gathering preparation retains across
/// scheduler yields.
struct PrepareRun {
    stage: PrepareStage,
    nav: Option<nav_planner::contract::NavLease>,
    folder_source: Option<script::quester::registry::FolderSource>,
    selected: Arc<api::game_data::SelectedGameData>,
    banks: Arc<api::named_banks::NamedBankFacts>,
    quester: bool,
    cold_gathering: bool,
    id: script::CompiledId,
    revision: u64,
    registry_preparation: Option<script::quester::registry::RegistryPreparation<'static>>,
    registry_quests: Option<Arc<api::quest_facts::QuestCatalog>>,
    prepared_registry: Option<script::quester::registry::PreparedRegistry>,
    registry_actions: u32,
}

impl PrepareRun {
    /// One bounded preparation dispatch: advance the retained stage and
    /// report progress or the finished result.
    fn step(
        &mut self,
        worker: &mut api::selected::FamilyPreparation,
    ) -> script::preparation::CooperativePreparationStep<
        Result<PreparedScriptConfig, script::native::StartError>,
    > {
        match std::mem::replace(&mut self.stage, PrepareStage::Done) {
            PrepareStage::Registry(bag) => self.step_registry(worker, bag),
            PrepareStage::Decode(bag) => self.step_decode(worker, bag),
            PrepareStage::Configure(bag) => self.step_configure(worker, bag),
            PrepareStage::Done => unreachable!("completed preparation is not dispatched"),
        }
    }

    /// Build the Quester registry candidate lazily, then advance it one unit.
    fn step_registry(
        &mut self,
        worker: &mut api::selected::FamilyPreparation,
        bag: Arc<script::native::SettingsBag>,
    ) -> script::preparation::CooperativePreparationStep<
        Result<PreparedScriptConfig, script::native::StartError>,
    > {
        self.registry_actions = self
            .registry_actions
            .checked_add(1)
            .expect("bounded Quester registry action count");
        let result = self.registry_candidate(worker);
        match result {
            Ok(Some(candidate)) => {
                self.registry_preparation = None;
                self.prepared_registry = Some(candidate);
                self.stage = PrepareStage::Configure(bag);
                script::preparation::CooperativePreparationStep::Continue {
                    completed: self.registry_actions,
                    total: Some(self.registry_actions),
                }
            }
            Ok(None) => {
                self.stage = PrepareStage::Registry(bag);
                script::preparation::CooperativePreparationStep::Continue {
                    completed: self.registry_actions,
                    total: None,
                }
            }
            Err(error) => script::preparation::CooperativePreparationStep::Complete {
                output: Err(error),
                completed: self.registry_actions,
                total: Some(self.registry_actions),
            },
        }
    }

    /// The retained registry candidate, built from the Quester folder source
    /// on first use.
    fn registry_candidate(
        &mut self,
        worker: &mut api::selected::FamilyPreparation,
    ) -> Result<Option<script::quester::registry::PreparedRegistry>, script::native::StartError>
    {
        if self.registry_preparation.is_none() {
            let quests = Arc::new(
                api::quest_facts::QuestCatalog::from_identity(self.selected.quest_identity())
                    .map_err(script::native::StartError::Facts)?,
            );
            let source = self
                .folder_source
                .take()
                .expect("Quester folder source captured");
            let preparation = script::quester::registry::RegistryPreparation::from_source(
                source,
                Arc::clone(&self.selected),
                Arc::clone(&quests),
                self.nav.clone(),
            )
            .map_err(|error| {
                script::native::StartError::Unavailable(
                    format!(
                        "{}: {}",
                        error.code,
                        error.detail.as_deref().unwrap_or("Path reload failed")
                    )
                    .into(),
                )
            })?;
            self.registry_preparation = Some(preparation);
            self.registry_quests = Some(quests);
        }
        self.registry_preparation
            .as_mut()
            .expect("registry preparation initialized")
            .step(worker)
            .map_err(|error| {
                script::native::StartError::Unavailable(
                    format!(
                        "{}: {}",
                        error.code,
                        error.detail.as_deref().unwrap_or("Path reload failed")
                    )
                    .into(),
                )
            })
    }

    /// One unit of gathering-family decoding.
    fn step_decode(
        &mut self,
        worker: &mut api::selected::FamilyPreparation,
        bag: Arc<script::native::SettingsBag>,
    ) -> script::preparation::CooperativePreparationStep<
        Result<PreparedScriptConfig, script::native::StartError>,
    > {
        match self.selected.prepare_gathering(worker) {
            Ok(_) => {
                self.stage = PrepareStage::Configure(bag);
                script::preparation::CooperativePreparationStep::Continue {
                    completed: 1,
                    total: Some(2),
                }
            }
            Err(error) => script::preparation::CooperativePreparationStep::Complete {
                output: Err(script::native::StartError::Facts(error)),
                completed: 1,
                total: Some(2),
            },
        }
    }

    /// Seal the prepared config, publishing the Quester registry when one was
    /// prepared.
    fn step_configure(
        &mut self,
        worker: &mut api::selected::FamilyPreparation,
        bag: Arc<script::native::SettingsBag>,
    ) -> script::preparation::CooperativePreparationStep<
        Result<PreparedScriptConfig, script::native::StartError>,
    > {
        let ready = if self.quester {
            Some(script::quester::card::QuesterRegistryReady::new(
                self.prepared_registry
                    .as_ref()
                    .expect("Quester registry prepared")
                    .registry()
                    .clone(),
                self.registry_quests
                    .take()
                    .expect("Quester quest facts prepared"),
            ))
        } else {
            None
        };
        script::preparation::CooperativePreparationStep::Complete {
            output: script::slot::prepare_config(
                worker,
                script::slot::PrepareRequest {
                    id: self.id,
                    revision: self.revision,
                    bag,
                    selected: Arc::clone(&self.selected),
                    banks: Arc::clone(&self.banks),
                    quester: ready,
                },
            )
            .map(|config| PreparedScriptConfig::new(config, self.prepared_registry.take())),
            completed: if self.quester {
                self.registry_actions + 1
            } else if self.cold_gathering {
                2
            } else {
                1
            },
            total: Some(if self.quester {
                self.registry_actions + 1
            } else if self.cold_gathering {
                2
            } else {
                1
            }),
        }
    }
}

impl Play {
    /// Overlay handle for catalog `walk` / `ctx.walk` Traveller (Play's
    /// per-uid NavBot). WalkTo's [`WalkArm`] map is a different latch.
    pub fn script_nav_paint(&self) -> ScriptNavPaint {
        ScriptNavPaint {
            navs: Arc::clone(&self.nav.navs),
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            file: Arc::clone(&self.harness.file_scenario),
        }
    }
    /// Whether `name` is a slot this play controls (spawned or armed), so
    /// script control can never create an entry no thread drives.
    fn slot_active(&self, name: &str) -> bool {
        self.slots.spawned.contains(name) || self.slots.arms.contains_key(name)
    }

    /// A stopped script run's published rows end with it: its paint and its
    /// script-walk destination. Lifecycle commands retire them directly
    /// because a disconnected or idle slot has no observe pass and no nav
    /// step, and a front-end refresh must not need another route step to
    /// learn that the walk ended. Call only after releasing the script-slot
    /// guard: script -> status is the sole permitted nesting order, and this
    /// path does not need to nest them.
    pub(crate) fn retire_script_run_status(&self, name: &str) {
        retire_script_run_status(&self.statuses, name);
    }

    /// Start the same off-pump compiled preparation transaction as live/scenario
    /// handles. Assignment owners commit only after `script_poll_start` is Ready.
    pub fn script_start(
        &self,
        name: &str,
        id: script::CompiledId,
        bag: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), String> {
        self.script_start_typed(name, id, bag)
            .map_err(|error| error.to_string())
    }

    pub fn script_start_typed(
        &self,
        name: &str,
        id: script::CompiledId,
        bag: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), script::StartLoadError> {
        if !self.slot_active(name) {
            return Err(script::StartLoadError::Refused(format!("no slot: {name}")));
        }
        script_slot_or_insert(&self.scripting.scripts, name);
        self.script_start_handle().dispatch_start(
            name,
            || StartRequest::Compiled {
                id,
                bag,
                #[cfg(not(feature = "js"))]
                _lifetime: std::marker::PhantomData,
            },
            || Ok(()),
        )?;
        self.wake(name);
        Ok(())
    }

    /// Hold all new Starts for the lifetime of the returned token. Overlapping
    /// confirmations and accepted native copies share it, so replacing a
    /// prompt cannot bypass a copy whose durable write is still in flight.
    pub fn hold_script_starts(&self, reason: String) -> Arc<String> {
        let mut hold = self
            .scripting
            .script_start_hold
            .lock()
            .expect("script_start_hold mutex poisoned");
        if let Some(token) = hold.upgrade() {
            return token;
        }
        let token = Arc::new(reason);
        *hold = Arc::downgrade(&token);
        token
    }

    /// Current copy/confirmation hold for control-thread witnesses. This is
    /// only an observation; actual Start admission still takes the hold lock.
    pub fn script_start_wait_reason(&self) -> Option<Arc<String>> {
        self.scripting
            .script_start_hold
            .lock()
            .expect("script_start_hold mutex poisoned")
            .upgrade()
    }

    /// A profile preparer has only shared pinned resources, no slot or game
    /// action handle. Frontend persistence follows successful typed preparation.
    /// The accepted job is charged to the one process WorkAdmission worker.
    pub fn script_prepare_config(
        &self,
        id: script::CompiledId,
        revision: u64,
        bag: Arc<script::native::SettingsBag>,
    ) -> Result<
        script::preparation::PreparedTask<Result<PreparedScriptConfig, script::native::StartError>>,
        script::preparation::PreparationError,
    > {
        let selected = self.assets.game_data.clone().ok_or_else(|| {
            script::preparation::PreparationError::Unavailable(
                "selected game data unavailable".into(),
            )
        })?;
        let banks = Arc::clone(&self.assets.named_banks);
        let quester = id == script::quester::card::CARD.id;
        let nav = quester_prep_nav(self, quester);
        let cold_gathering =
            id == script::CompiledId("Gatherer") && selected.try_gathering().is_none();
        let settings_input = script::preparation::PreparationInput::for_settings(revision, &bag)?;
        let folder_source = quester.then(script::quester::registry::source_for_preparation);
        let input = if let Some(source) = folder_source.as_ref() {
            script::preparation::PreparationInput::for_quester_folder(
                revision,
                settings_input,
                source,
            )?
        } else if cold_gathering {
            settings_input.with_gathering_family_decode()
        } else {
            settings_input
        };
        let stage = if quester {
            PrepareStage::Registry(bag)
        } else if cold_gathering {
            PrepareStage::Decode(bag)
        } else {
            PrepareStage::Configure(bag)
        };
        let mut run = PrepareRun {
            stage,
            nav,
            folder_source,
            selected,
            banks,
            quester,
            cold_gathering,
            id,
            revision,
            registry_preparation: None,
            registry_quests: None,
            prepared_registry: None,
            registry_actions: 0,
        };
        script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Profile,
            api::identity::Scope::Process,
            input,
            move |worker| run.step(worker),
        )
    }

    pub fn script_configure_compiled(
        &self,
        name: &str,
        config: Arc<script::native::PreparedConfig>,
        target: api::selected::RunKey,
    ) -> script::CompiledDelivery {
        let Some(slot) = script_slot(&self.scripting.scripts, name) else {
            return script::CompiledDelivery::Stale;
        };
        let Ok(mut slot) = slot.lock() else {
            return script::CompiledDelivery::Stale;
        };
        slot.configure_compiled(config, target)
    }

    #[cfg(feature = "js")]
    /// Start a loaded JS bot on `name`'s slot: the isolate is spawned here,
    /// on Start (never at Load). Same slot gating as
    /// [`Play::script_start`].
    pub fn script_start_load(
        &self,
        name: &str,
        source: String,
        checked: script_js::CheckedLoad,
        settings_bag: Option<serde_json::Map<String, serde_json::Value>>,
        siblings: Vec<(String, String)>,
    ) -> Result<(), String> {
        self.script_start_load_typed(name, source, checked, settings_bag, siblings)
            .map_err(|e| e.to_string())
    }

    #[cfg(feature = "js")]
    /// Initial load result with operational refusals separate from loader errors.
    pub fn script_start_load_typed(
        &self,
        name: &str,
        source: String,
        checked: script_js::CheckedLoad,
        settings_bag: Option<serde_json::Map<String, serde_json::Value>>,
        siblings: Vec<(String, String)>,
    ) -> Result<(), script::StartLoadError> {
        if !self.slot_active(name) {
            return Err(script::StartLoadError::Refused(format!("no slot: {name}")));
        }
        self.script_start_handle().dispatch_start(
            name,
            || StartRequest::Load {
                source,
                checked,
                bag: settings_bag,
                siblings,
                loadouts: None,
            },
            || Ok(()),
        )?;
        self.wake(name);
        Ok(())
    }

    #[cfg(feature = "luau")]
    /// Start a Luau bot on `account`'s slot, spawning the VM only after Start.
    pub fn script_start_luau(
        &self,
        account: &str,
        source: String,
        settings: Option<script::native::SettingsBag>,
    ) -> Result<(), String> {
        self.script_start_luau_typed(account, source, settings)
            .map_err(|error| error.to_string())
    }

    #[cfg(feature = "luau")]
    /// Initial Luau start result with operational refusals separate.
    pub fn script_start_luau_typed(
        &self,
        account: &str,
        source: String,
        settings: Option<script::native::SettingsBag>,
    ) -> Result<(), script::StartLoadError> {
        if !self.slot_active(account) {
            return Err(script::StartLoadError::Refused(format!(
                "no slot: {account}"
            )));
        }
        self.script_start_handle().dispatch_start(
            account,
            || StartRequest::Luau {
                source,
                bag: settings,
            },
            || Ok(()),
        )?;
        self.wake(account);
        Ok(())
    }

    /// Cloneable isolate-start handle for slot-thread live pumps that
    /// cannot hold `&Play`.
    pub fn script_start_handle(&self) -> ScriptStartHandle {
        ScriptStartHandle::from_play(self)
    }

    /// `name`'s latest operator Load Start: Start returns before V8 setup,
    /// so the assignment and the load diagnostic are committed from the
    /// settled outcome, not from Start's `Ok`. The lifecycle observe, the
    /// outcome take and the in-flight check happen under one slot lock, so
    /// the slot thread's own observe can never settle it unseen between
    /// them. A removed slot owes nothing.
    pub fn script_poll_start(&self, name: &str) -> script::StartPoll {
        poll_start(&self.scripting.scripts, name)
    }
}

/// The Quester card's navigation lease for a preparation, read from Play's
/// world only for that card.
fn quester_prep_nav(play: &Play, quester: bool) -> Option<nav_planner::contract::NavLease> {
    if !quester {
        return None;
    }
    let world = play.nav.world.as_ref()?;
    nav_planner::producer::lease(world).ok()
}
