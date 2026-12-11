//! Isolate-start handles: the cloneable `ScriptStartHandle`, the Start
//! request shapes, and the single admission transaction every Start flows
//! through.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::slot_lifecycle::{invalidate_bank_pick, stop_script_slot, StopMiss, StopWorld};
use api::host_log;
use api::hostlog::{Category, Level};

use crate::script_runtime;
use crate::script_runtime::{poll_start, script_slot, NavBot, ScriptWall};

/// Cloneable isolate-start handle for slot-thread live pumps that cannot
/// hold `&Play` (the per-frame hook is built before `Play` is stored).
#[derive(Clone)]
pub struct ScriptStartHandle {
    scripts: ScriptWall,
    teams: Arc<script::team::TeamHub>,
    hold: Arc<Mutex<std::sync::Weak<String>>>,
    navs: Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    statuses: Arc<Mutex<Vec<crate::SlotStatus>>>,
    #[cfg(feature = "neural-combat")]
    neural: Arc<crate::neural_combat::NeuralCombatHub>,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    world: Option<Arc<nav_planner::world::NavWorld>>,
    named_banks: Arc<api::named_banks::NamedBankFacts>,
    #[cfg(feature = "js")]
    wilderness_rules: Arc<dyn script::surface::WildernessLevels>,
    /// The Play's state composition: a Start without caller-owned loadouts
    /// leases the operator's rows from it. `None` for the legacy direct
    /// connection, whose Starts post no operator rows.
    state: Option<Arc<crate::local_state::StateComposition>>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    file_scenario: Arc<std::sync::OnceLock<crate::scenario_luau::FileRun>>,
}

pub(crate) enum StartRequest<'a> {
    #[cfg(feature = "js")]
    Load {
        source: String,
        checked: script_js::CheckedLoad,
        bag: Option<serde_json::Map<String, serde_json::Value>>,
        siblings: Vec<(String, String)>,
        loadouts: Option<&'a [api::loadout::Loadout]>,
    },
    #[cfg(feature = "luau")]
    Luau {
        source: String,
        bag: Option<script::native::SettingsBag>,
    },
    Compiled {
        id: script::CompiledId,
        bag: serde_json::Map<String, serde_json::Value>,
        #[cfg(not(feature = "js"))]
        _lifetime: std::marker::PhantomData<&'a ()>,
    },
    WalkHandover {
        handover: script::native::WalkHandover,
        route_run: api::selected::RunKey,
    },
}

/// The payload of one JS `Load` Start, bundled so the admission helper stays
/// within the argument-count lint budget.
#[cfg(feature = "js")]
struct JsLoadStart<'a> {
    source: String,
    checked: script_js::CheckedLoad,
    bag: Option<serde_json::Map<String, serde_json::Value>>,
    siblings: Vec<(String, String)>,
    loadouts: Option<&'a [api::loadout::Loadout]>,
}

fn wanted_loadout_setting(bag: &serde_json::Map<String, serde_json::Value>) -> Option<&str> {
    bag.get("loadout").map(|value| value.as_str().unwrap_or(""))
}

fn validate_script_loadout_setting(
    rows: &[api::loadout::Loadout],
    bag: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<(), script::loadouts_store::LoadoutResolutionError> {
    let wanted = bag.and_then(wanted_loadout_setting);
    script::loadouts_store::resolve_script_loadout_setting(rows, wanted).map(|_| ())
}

/// The Quester card's navigation lease, read from the handle's world only
/// for that card.
fn quester_nav_lease(
    handle: &ScriptStartHandle,
    id: script::CompiledId,
) -> Option<nav_planner::contract::NavLease> {
    if id != script::quester::card::CARD.id {
        return None;
    }
    let world = handle.world.as_ref()?;
    nav_planner::producer::lease(world).ok()
}

impl ScriptStartHandle {
    /// Build the handle from a `Play`: every shared resource the slot-thread
    /// pumps need, cloned once at construction.
    pub(crate) fn from_play(play: &crate::Play) -> Self {
        Self {
            scripts: Arc::clone(&play.scripting.scripts),
            teams: Arc::clone(&play.scripting.teams),
            hold: Arc::clone(&play.scripting.script_start_hold),
            navs: Arc::clone(&play.nav.navs),
            statuses: Arc::clone(&play.statuses),
            #[cfg(feature = "neural-combat")]
            neural: Arc::clone(&play.scripting.neural_combat),
            game_data: play.assets.game_data.clone(),
            world: play.nav.world.clone(),
            named_banks: Arc::clone(&play.assets.named_banks),
            #[cfg(feature = "js")]
            wilderness_rules: Arc::clone(&play.nav.wilderness_rules),
            state: play.local_state.clone(),
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            file_scenario: Arc::clone(&play.harness.file_scenario),
        }
    }

    /// The existing slot-native input authority, shared with scenario actions.
    pub fn native_input(&self, name: &str) -> Option<Arc<api::native_input::NativeInputAuthority>> {
        let slot = script_slot(&self.scripts, name)?;
        let slot = slot.lock().ok()?;
        Some(slot.native_input())
    }
    pub(crate) fn manual_route_state(
        &self,
        name: &str,
        snapshot: &api::snapshot::GameSnapshot,
        base: &nav_planner::WorldState,
    ) -> Option<(
        api::selected::RunKey,
        Option<Arc<api::prereq_steps::PrereqCatalog>>,
        nav_planner::WorldState,
    )> {
        let slot = script_slot(&self.scripts, name)?;
        let mut slot = slot.lock().ok()?;
        script_runtime::manual_route_state(&mut slot, snapshot, base, self.game_data.as_ref())
    }

    pub(crate) fn record_gate_refusal(
        &self,
        name: &str,
        run: api::selected::RunKey,
        observation: &api::prereq_knowledge::RefusalObservation,
    ) -> bool {
        let Some(slot) = script_slot(&self.scripts, name) else {
            return false;
        };
        slot.lock()
            .ok()
            .is_some_and(|slot| slot.record_gate_refusal(run, observation))
    }

    pub(crate) fn start_manual_walk_to(
        &self,
        name: &str,
        handover: script::native::WalkHandover,
        route_run: api::selected::RunKey,
    ) -> Result<(), String> {
        self.dispatch_start(
            name,
            || StartRequest::WalkHandover {
                handover,
                route_run,
            },
            || Ok(()),
        )
        .map_err(|error| error.to_string())
    }

    #[cfg(feature = "js")]
    /// Start a loaded JS bot on `name`'s slot. Same isolate spawn as
    /// [`Play::script_start_load`], without the control-thread wake
    /// (the slot thread is already pumping). Operator loadouts come from
    /// the process state service; harness scenario Start uses
    /// [`Self::start_load_with_loadouts`] when the scenario owns fixture
    /// loadouts.
    pub fn start_load(
        &self,
        name: &str,
        source: String,
        checked: script_js::CheckedLoad,
        settings_bag: Option<serde_json::Map<String, serde_json::Value>>,
        siblings: Vec<(String, String)>,
    ) -> Result<(), String> {
        self.dispatch_start(
            name,
            || StartRequest::Load {
                source,
                checked,
                bag: settings_bag,
                siblings,
                loadouts: None,
            },
            || Ok(()),
        )
        .map_err(|error| error.to_string())
    }

    #[cfg(feature = "js")]
    /// Harness catalog Start with caller-owned loadouts. It validates the
    /// saved setting against those rows before starting, then posts the bag.
    /// Does not affect [`Play::script_start_load_typed`].
    pub fn start_load_with_loadouts(
        &self,
        name: &str,
        source: String,
        checked: script_js::CheckedLoad,
        settings_bag: Option<serde_json::Map<String, serde_json::Value>>,
        siblings: Vec<(String, String)>,
        loadouts: &[api::loadout::Loadout],
    ) -> Result<(), String> {
        self.dispatch_start(
            name,
            || StartRequest::Load {
                source,
                checked,
                bag: settings_bag,
                siblings,
                loadouts: Some(loadouts),
            },
            || Ok(()),
        )
        .map_err(|error| error.to_string())
    }

    /// Prepare a compiled card off-pump. Ready/failure settles through
    /// `poll_start`; Stop or removal can revoke the captured slot meanwhile.
    pub fn start_compiled(
        &self,
        name: &str,
        id: script::CompiledId,
        bag: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), String> {
        self.dispatch_start(
            name,
            || StartRequest::Compiled {
                id,
                bag,
                #[cfg(not(feature = "js"))]
                _lifetime: std::marker::PhantomData,
            },
            || Ok(()),
        )
        .map_err(|error| error.to_string())
    }

    /// The single admission point for operator, coordinator and scenario Starts.
    /// Keep the hold lock through admission so publishing a confirmation cannot
    /// race a slot-thread Start between its decision and the actual slot call.
    pub(crate) fn dispatch_start<'a>(
        &self,
        name: &str,
        request: impl FnOnce() -> StartRequest<'a>,
        before_start: impl FnOnce() -> Result<(), script::StartLoadError>,
    ) -> Result<(), script::StartLoadError> {
        self.dispatch_start_traced(name, request, before_start)
            .map(|_| ())
    }

    pub(crate) fn dispatch_start_traced<'a>(
        &self,
        name: &str,
        request: impl FnOnce() -> StartRequest<'a>,
        before_start: impl FnOnce() -> Result<(), script::StartLoadError>,
    ) -> Result<script::SlotExecutionRef, script::StartLoadError> {
        use script::StartLoadError::{Refused, Waiting};
        let hold = self
            .hold
            .lock()
            .map_err(|_| Refused("script start hold unavailable".into()))?;
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if self
            .file_scenario
            .get()
            .and_then(|file| file.role(name))
            .is_some()
        {
            return Err(Refused(format!(
                "{name}: file scenario owns its script slot"
            )));
        }
        if let Some(reason) = hold.upgrade() {
            return Err(Waiting(format!("{name}: blocked, {reason}")));
        }
        before_start()?;
        let request = request();
        host_log!(
            Category::ScriptLifecycle,
            Level::Info,
            slot = name,
            "start script"
        );
        let slot = self.slot_for_start_request(name, &request)?;
        let mut slot = slot
            .lock()
            .map_err(|_| Refused(format!("script slot retiring: {name}")))?;
        let result = match request {
            StartRequest::Compiled { id, bag, .. } => {
                self.start_compiled_request(name, &mut slot, id, bag)
            }
            StartRequest::WalkHandover {
                handover,
                route_run,
            } => self.start_walk_handover_request(name, &mut slot, handover, route_run),
            #[cfg(feature = "js")]
            StartRequest::Load {
                source,
                checked,
                bag,
                siblings,
                loadouts,
            } => self.start_js_load_request(
                name,
                &mut slot,
                JsLoadStart {
                    source,
                    checked,
                    bag,
                    siblings,
                    loadouts,
                },
            ),
            #[cfg(feature = "luau")]
            StartRequest::Luau { source, bag } => self.start_luau_request(&mut slot, source, bag),
        };
        match result {
            Ok(()) => {
                invalidate_bank_pick(&self.navs, name);
                slot.surface_execution_observation()
                    .execution
                    .ok_or_else(|| Refused("Start succeeded without an execution identity".into()))
            }
            Err(error) => {
                host_log!(stderr; Category::ScriptLifecycle, Level::Error, slot = name, "start failed: {error}");
                Err(error)
            }
        }
    }

    /// The slot a Start request runs on: Load and Luau inserts, Compiled and
    /// WalkHandover require an existing slot.
    fn slot_for_start_request(
        &self,
        name: &str,
        request: &StartRequest<'_>,
    ) -> Result<script_runtime::ScriptSlot, script::StartLoadError> {
        use script::StartLoadError::Waiting;
        match request {
            #[cfg(feature = "js")]
            StartRequest::Load { .. } => {
                Ok(script_runtime::script_slot_or_insert(&self.scripts, name))
            }
            #[cfg(feature = "luau")]
            StartRequest::Luau { .. } => {
                Ok(script_runtime::script_slot_or_insert(&self.scripts, name))
            }
            StartRequest::Compiled { .. } | StartRequest::WalkHandover { .. } => {
                script_slot(&self.scripts, name).ok_or_else(|| Waiting(format!("no slot: {name}")))
            }
        }
    }

    /// One compiled card Start: validate the loadout setting when the state
    /// composition is absent, then start through the slot with or without
    /// operator loadout readback.
    fn start_compiled_request(
        &self,
        name: &str,
        slot: &mut script::SlotScript,
        id: script::CompiledId,
        bag: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), script::StartLoadError> {
        use script::StartLoadError::Refused;
        if self.state.is_none() {
            validate_script_loadout_setting(&[], Some(&bag))
                .map_err(|error| Refused(error.to_string()))?;
        }
        if script::compiled_card(id).is_none() {
            return Err(Refused(format!("not ported: {}", id.0)));
        }
        let Some(selected) = self.game_data.clone() else {
            return Err(Refused("selected game data unavailable".into()));
        };
        let nav = quester_nav_lease(self, id);
        let bag = Arc::new(bag);
        match &self.state {
            Some(state) => {
                let loadouts = state.start_loadouts(name, None, false).map_err(Refused)?;
                slot.start_compiled_with_loadout_readback(
                    name,
                    script::slot::CompiledStartInputs {
                        id,
                        bag,
                        selected,
                        banks: Arc::clone(&self.named_banks),
                        nav,
                    },
                    loadouts,
                )
            }
            None => {
                slot.start_compiled(name, id, bag, selected, Arc::clone(&self.named_banks), nav)
            }
        }
        .map_err(|error| Refused(error.to_string()))
    }

    /// One manual walk handover Start, preserving the run identity when the
    /// handover is gate-refused or the slot already runs it.
    fn start_walk_handover_request(
        &self,
        name: &str,
        slot: &mut script::SlotScript,
        handover: script::native::WalkHandover,
        route_run: api::selected::RunKey,
    ) -> Result<(), script::StartLoadError> {
        use script::StartLoadError::Refused;
        let preserve_run = matches!(
            &handover.entry,
            script::native::HandoverEntry::GateRefused(_)
        ) || slot.manual_route_run() == Some(route_run);
        let route_run = preserve_run.then_some(route_run);
        let Some(selected) = self.game_data.clone() else {
            return Err(Refused("selected game data unavailable".into()));
        };
        slot.start_manual_walk_handover(
            name,
            handover,
            route_run,
            selected,
            Arc::clone(&self.named_banks),
        )
        .map_err(|error| Refused(error.to_string()))
    }

    /// One loaded JS Start: post operator loadouts when the state composition
    /// exists, build the surface start, and hand it to the slot.
    #[cfg(feature = "js")]
    fn start_js_load_request(
        &self,
        name: &str,
        slot: &mut script::SlotScript,
        start: JsLoadStart<'_>,
    ) -> Result<(), script::StartLoadError> {
        use script::StartLoadError::Refused;
        let JsLoadStart {
            source,
            checked,
            bag,
            siblings,
            loadouts,
        } = start;
        let posted = loadouts.map(|rows| Arc::from(rows.to_vec()));
        let readback = self
            .state
            .as_ref()
            .map(|state| state.start_loadouts(name, posted.clone(), true))
            .transpose()
            .map_err(Refused)?;
        let start = script_runtime::js_surface_start_for_account(
            script_runtime::js_start_card(name, source, checked, siblings),
            name,
            script_runtime::JsSurfaceInputs {
                settings_bag: bag.map(Arc::new),
                game_data: self.game_data.clone(),
                named_banks: Arc::clone(&self.named_banks),
                loadouts: posted.unwrap_or_else(|| Arc::from([])),
                wilderness_rules: Arc::clone(&self.wilderness_rules),
            },
        );
        match readback {
            Some(readback) => slot.start_compat_surface_with_loadout_readback(start, readback),
            None => slot.start_compat_surface_with_settings(start),
        }
    }

    /// One Luau Start: build the surface start and hand it to the slot.
    #[cfg(feature = "luau")]
    fn start_luau_request(
        &self,
        slot: &mut script::SlotScript,
        source: String,
        bag: Option<script::native::SettingsBag>,
    ) -> Result<(), script::StartLoadError> {
        use script::StartLoadError::Refused;
        slot.start_surface_with_settings(script_runtime::luau_surface_start(
            source,
            bag.map(Arc::new),
            self.game_data.clone(),
            Arc::clone(&self.named_banks),
        ))
        .map_err(|error| Refused(error.to_string()))
    }

    /// Install a native card fixture through the same SlotScript lifecycle as
    /// a compiled Start. This seam is test-only: it does not add a registry
    /// card or another production start path.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn start_test_script(
        &self,
        name: &str,
        script: Box<dyn script::native::Script>,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) -> Result<api::selected::RunKey, String> {
        let slot = script_runtime::script_slot_or_insert(&self.scripts, name);
        let mut slot = slot
            .lock()
            .map_err(|_| format!("script slot retiring: {name}"))?;
        slot.start_test_script(script, selected)?;
        slot.native_run()
            .ok_or_else(|| format!("test script did not publish a run: {name}"))
    }

    /// Start a native fixture and bind session-local state before the slot
    /// lock is released, so its first host tick observes the supplied state.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn start_test_script_with_local_state(
        &self,
        name: &str,
        script: Box<dyn script::native::Script>,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
        state: Arc<script::local_state::SlotState>,
    ) -> Result<api::selected::RunKey, String> {
        let slot = script_runtime::script_slot_or_insert(&self.scripts, name);
        let mut slot = slot
            .lock()
            .map_err(|_| format!("script slot retiring: {name}"))?;
        slot.start_test_script(script, selected)?;
        slot.bind_local_state(state);
        slot.native_run()
            .ok_or_else(|| format!("test script did not publish a run: {name}"))
    }

    /// `name`'s latest Start, read atomically (see [`Play::script_poll_start`]).
    pub fn poll_start(&self, name: &str) -> script::StartPoll {
        poll_start(&self.scripts, name)
    }

    /// `name`'s script lifecycle, `Idle` when the slot is missing or retiring.
    pub fn run_state(&self, name: &str) -> script::RunState {
        let Some(slot) = script_slot(&self.scripts, name) else {
            return script::RunState::Idle;
        };
        let Ok(guard) = slot.lock() else {
            return script::RunState::Idle;
        };
        guard.state()
    }

    /// `name`'s script `last_error`; `None` when the slot has none.
    pub fn last_error(&self, name: &str) -> Option<String> {
        let slot = script_slot(&self.scripts, name)?;
        let guard = slot.lock().ok()?;
        guard.last_error().map(str::to_string)
    }

    /// The generation `name`'s latest accepted Start runs under, readable as
    /// soon as Start returns (a compiled run installs it when preparation
    /// settles). `None` without a slot or when a retiring worker poisoned its
    /// lock.
    pub fn started_generation(&self, name: &str) -> Option<u64> {
        let slot = script_slot(&self.scripts, name)?;
        let guard = slot.lock().ok()?;
        Some(guard.control_key().1)
    }

    /// `name`'s failure reason when a run at or after `generation` ended
    /// Failed ([`script::SlotScript::failed_lifecycle_since`]). The receipt is
    /// read in place: only a failure copies its reason.
    pub fn failure_since(&self, name: &str, generation: u64) -> Option<String> {
        let slot = script_slot(&self.scripts, name)?;
        let guard = slot.lock().ok()?;
        guard.failed_lifecycle_since(generation).map(str::to_string)
    }

    /// End `name`'s script-owned neural combat session, if it has one.
    fn stop_script_neural(&self, name: &str) {
        #[cfg(feature = "neural-combat")]
        self.neural.stop_script_slot(name);
        #[cfg(not(feature = "neural-combat"))]
        let _ = name;
    }

    /// Stop from a slot-thread pump, revoking both script and navigation work.
    pub fn stop(&self, name: &str) -> Result<(), String> {
        self.stop_script_neural(name);
        let world = StopWorld {
            scripts: &self.scripts,
            teams: &self.teams,
            navs: &self.navs,
            statuses: &self.statuses,
        };
        stop_script_slot(world, name, |_| true, || self.stop_script_neural(name))
            .map(drop)
            .map_err(|miss| match miss {
                StopMiss::NoSlot => format!("no slot: {name}"),
                StopMiss::Retiring => format!("script slot retiring: {name}"),
            })
    }
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    /// Issue or observe exactly one table-authorized Stop under the slot lock.
    pub fn stop_expected_execution(
        &self,
        name: &str,
        expected: script::SlotExecutionRef,
        authorization: script::StopAuthorization,
    ) -> Result<scenario::evidence::TableSlotObservation, String> {
        let slot = script_slot(&self.scripts, name).ok_or_else(|| format!("no slot: {name}"))?;
        let mut slot = slot
            .lock()
            .map_err(|_| format!("script slot retiring: {name}"))?;
        slot.observe_lifecycle();
        let before = slot.surface_execution_observation();
        let issue_stop = match before.retirement_ticket {
            Some(ticket)
                if ticket.execution == expected && ticket.authorization == authorization =>
            {
                false
            }
            Some(_) => return Err(format!("{name}: a different Stop already owns the slot")),
            None => true,
        };
        if issue_stop {
            slot.stop_expected_execution(&expected, authorization)
                .map_err(|error| format!("{name}: expected Stop refused: {error:?}"))?;
            self.stop_script_neural(name);
            script_runtime::reset_script_nav(&self.navs, name, None);
        }
        let observation = scenario::evidence::TableSlotObservation {
            execution: slot.surface_execution_observation(),
            lifecycle: slot.lifecycle_receipt(),
        };
        drop(slot);
        if issue_stop {
            super::slot_lifecycle::retire_script_run_status(&self.statuses, name);
        }
        Ok(observation)
    }

    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    /// One coherent execution, retirement, and lifecycle observation.
    pub fn table_slot_observation(
        &self,
        name: &str,
    ) -> Option<scenario::evidence::TableSlotObservation> {
        let slot = script_slot(&self.scripts, name)?;
        let mut slot = slot.lock().ok()?;
        slot.observe_lifecycle();
        Some(scenario::evidence::TableSlotObservation {
            execution: slot.surface_execution_observation(),
            lifecycle: slot.lifecycle_receipt(),
        })
    }

    pub fn read_journal(&self, name: &str, target: api::selected::RunKey) -> Result<(), String> {
        let slot = script_slot(&self.scripts, name).ok_or("stale native run")?;
        let mut slot = slot.lock().map_err(|_| "script slot retiring")?;
        slot.read_journal_compiled(target)
            .map_err(|failure| failure.message.to_string())
    }

    /// Fail closed unless the slot is observed Idle with no native run.
    pub fn idle(&self, name: &str) -> bool {
        let Some(slot) = script_slot(&self.scripts, name) else {
            return false;
        };
        let Ok(guard) = slot.lock() else {
            return false;
        };
        guard.state() == script::RunState::Idle && guard.native_run().is_none()
    }

    /// Observe one slot's generation and native run under the same slot lock.
    /// Live pumps use this pair at the actual PLAYER_INFO callback; separate
    /// generation and run reads could straddle a runtime replacement.
    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_native_runtime(
        &self,
        name: &str,
    ) -> Option<(u64, Option<api::selected::RunKey>)> {
        let slot = script_slot(&self.scripts, name)?;
        let slot = slot.lock().ok()?;
        Some((slot.runtime_generation(), slot.native_run()))
    }

    /// Run one observed game tick on `name`'s slot with no client
    /// connection, through the same `SlotScript::on_game_tick` the slot
    /// thread calls. Test-only, beside [`Self::start_test_script`].
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn tick_test_script(&self, name: &str, tick: u64, driver: &mut dyn api::interact::Driver) {
        let Some(slot) = script_slot(&self.scripts, name) else {
            return;
        };
        let Ok(mut slot) = slot.lock() else {
            return;
        };
        slot.on_game_tick(&mut script::ScriptCtx {
            driver,
            tick,
            here: None,
            walk: None,
            walk_with: None,
            inv: None,
            snapshot: None,
            obj_names: None,
            compiled: script::CompiledTick::default(),
        });
    }

    /// `name`'s latest recorded paint frame (the frame its status row
    /// publishes), for the live pump's File-card receipt watches.
    pub fn paint(&self, name: &str) -> Option<Arc<script::paint::ScriptPaint>> {
        script_runtime::script_paint_of(&self.scripts, name)
    }
}
