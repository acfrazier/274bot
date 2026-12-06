//! The scenario runner, its shared handle, and the staged Start plans.
use std::time::Duration;

use super::profiles::screen_name;
use super::{FleetStart, Runner, RunnerHandle, RunnerState, Scenario, ScenarioFrame, StartPlan};
use serde_json::{Map, Value};

impl<Tick, Companion> ScenarioFrame<Tick, Companion> {
    pub(crate) fn new(
        runner: RunnerHandle,
        tick_with_hold: Tick,
        companion_tick: Companion,
    ) -> Self {
        Self {
            runner,
            tick_with_hold,
            companion_tick,
        }
    }
}

impl<Client, Tick, Companion> crate::frames::LiveClientFrame<Client>
    for ScenarioFrame<Tick, Companion>
where
    Tick: Fn(&mut scenario::ScenarioRunner, &mut Client, bool) + Send + Sync + 'static,
    Companion:
        Fn(&mut scenario::ScenarioRunner, usize, &mut Client) -> bool + Send + Sync + 'static,
{
    fn run(&self, client: &mut Client, name: &str, frame: host_play::SlotFrameInput) {
        self.runner.frame(
            client,
            name,
            frame,
            &self.tick_with_hold,
            &self.companion_tick,
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Runner {
    /// Wrap a scenario runner a test built and drove itself.
    pub(crate) fn from_scenario_runner(runner: scenario::ScenarioRunner) -> Self {
        Self(Box::new(runner))
    }

    /// The wrapped scenario runner, for test fixtures that drive it.
    pub(crate) fn scenario_runner_mut(&mut self) -> &mut scenario::ScenarioRunner {
        &mut self.0
    }
}

impl Runner {
    /// Start a scenario runner over the selected world.
    pub(crate) fn with_world(
        scenario: Scenario,
        world: Option<std::sync::Arc<nav_planner::world::NavWorld>>,
    ) -> Self {
        Self(Box::new(scenario::ScenarioRunner::with_world(
            *scenario.0,
            world,
        )))
    }

    /// Set the runner's live profile names.
    pub(crate) fn set_live_names(&mut self, names: &[String]) {
        self.0.set_live_names(names);
    }

    /// Set the runner's scenario deadline.
    pub(crate) fn set_deadline(&mut self, deadline: Duration) {
        self.0.set_deadline(deadline);
    }

    /// Copy the current live endpoint and Play-derived runner inputs.
    pub(crate) fn configure_for_play<Io>(
        &mut self,
        session: &crate::OperatorSession<Io>,
        host: &str,
        port: u16,
    ) {
        self.0.set_tick_speed_endpoint(host, port);
        if let Some(play) = session.play() {
            self.0.set_map_members(play.map_members());
            self.0.set_obj_names(play.obj_names());
            self.0
                .set_quest_catalog(play.game_data().and_then(|data| data.try_quests()));
        }
    }
}

impl Default for RunnerHandle {
    fn default() -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(
            RunnerState::default(),
        )))
    }
}

/// The loaded-card inputs for [`StartPlan::catalog_card`].
pub struct CreateCardBundle<'a> {
    /// The slot names the Start covers.
    pub names: &'a [String],
    /// The card's source family.
    pub source: crate::scripts::CardSource,
    /// The card's lookup key inside its source.
    pub lookup: &'a str,
    /// The card's settings bag.
    pub bag: Option<Map<String, Value>>,
    /// The companion slot the card injects into, if any.
    pub inject_companion_as: Option<&'a str>,
    /// The loadouts each Start carries.
    pub loadouts: Vec<api::loadout::Loadout>,
}

impl StartPlan {
    #[cfg(feature = "js")]
    /// Build Starts for each member of a scenario-owned fleet.
    pub fn fleet_catalog(
        scripts: &mut crate::Scripts,
        fleet: FleetStart,
        names: &[String],
        loadouts: &[api::loadout::Loadout],
    ) -> Result<Self, String> {
        let (library, settings, inject) = scripts.live_start_parts();
        let fleet = match fleet {
            FleetStart::ClueDuel => scenario::FleetStart::ClueDuel,
            FleetStart::JiveKq => scenario::FleetStart::JiveKq,
        };
        host_play::live_start::fleet_catalog_starts(
            fleet, names, library, settings, inject, loadouts,
        )
        .map(Self)
    }

    #[cfg(feature = "js")]
    /// Build one loaded-JS Start, including an optional scenario companion.
    pub fn catalog_card(
        scripts: &mut crate::Scripts,
        card: CreateCardBundle<'_>,
    ) -> Result<Self, String> {
        let (library, _, _) = scripts.live_start_parts();
        let script_source = card.source.to_script();
        let loaded = library
            .get(script_source, card.lookup)
            .cloned()
            .ok_or_else(|| format!("loaded script {} is unavailable", card.lookup))?;
        let siblings = host_play::live_start::card_siblings(library, &loaded)?;
        let mut starts = vec![host_play::live_start::PendingCatalogStart::load(
            card.names[0].clone(),
            loaded.js.clone(),
            loaded.checked,
            card.bag.clone(),
            siblings.clone(),
            card.loadouts.clone(),
        )];
        if let Some(key) = card.inject_companion_as {
            if card.names.len() > 1 {
                let mut companion_bag = card.bag.unwrap_or_default();
                companion_bag.insert(key.to_string(), Value::String(screen_name(&card.names[0])));
                starts.push(host_play::live_start::PendingCatalogStart::load(
                    card.names[1].clone(),
                    loaded.js,
                    loaded.checked,
                    Some(companion_bag),
                    siblings,
                    card.loadouts,
                ));
            }
        }
        Ok(Self(starts))
    }

    /// Build the compiled-card Start used by a live scenario.
    pub fn compiled(
        slot: impl Into<String>,
        id: crate::scripts::CompiledCardId,
        bag: Map<String, Value>,
    ) -> Self {
        Self(vec![host_play::live_start::PendingCatalogStart::compiled(
            slot.into(),
            id.to_script(),
            bag,
        )])
    }
}

/// The handle's install, stage and lifecycle methods.
impl RunnerHandle {
    /// Install a new scenario runner.
    pub fn install(&self, runner: Runner) {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner = Some(*runner.0);
    }

    /// Install an adapter runner for a front-end integration test.
    #[cfg(feature = "test-support")]
    pub fn install_scenario_runner_for_test(&self, runner: scenario::ScenarioRunner) {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner = Some(runner);
    }

    /// Set a terminal capture label on the installed runner in a test.
    #[cfg(feature = "test-support")]
    pub fn set_terminal_shot_for_test(&self, label: &'static str) {
        if let Some(runner) = self
            .0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_mut()
        {
            runner.set_terminal_shot(label);
        }
    }

    /// Install a native catalog witness for a front-end integration test.
    #[cfg(feature = "test-support")]
    pub fn install_catalog_watch_for_test(
        &self,
        watch: Option<host_play::catalog_core::CoreWatch>,
    ) {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .catalog = watch;
    }

    /// Install a native pair witness for a front-end integration test.
    #[cfg(feature = "test-support")]
    pub fn install_pair_watch_for_test(&self, watch: Option<host_play::paired_core::PairWatch>) {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .pair = watch;
    }

    #[cfg(feature = "js")]
    /// Install an external-loader witness for a front-end integration test.
    #[cfg(feature = "test-support")]
    pub fn install_external_watch_for_test(
        &self,
        watch: Option<host_play::external_loader::ExternalWatch>,
    ) {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .external = watch;
    }

    /// Drain the slots whose live fixture pressed its logout and needs the
    /// host's explicit Login. The front end posts
    /// `SlotArm::arm_explicit_login` for each name (the operator's Login
    /// command); an unlatched slot with auto-login would also reconnect by
    /// itself.
    pub(crate) fn take_relog_logins(&self) -> Vec<String> {
        std::mem::take(
            &mut self
                .0
                .lock()
                .expect("live harness state lock poisoned")
                .login_requests,
        )
    }

    /// Remove the current scenario runner, staged Starts, timing, and watches.
    pub fn clear(&self) {
        let mut state = self.0.lock().expect("live harness state lock poisoned");
        state.runner.take();
        state.pending.clear();
        state
            .started_runs
            .lock()
            .expect("started runs lock poisoned")
            .clear();
        state.login_requests.clear();
        state.start_handle = None;
        state.catalog = None;
        state.pair = None;
        #[cfg(feature = "js")]
        {
            state.external = None;
            state.external_reload_pending = None;
        }
        state.live_timing = None;
        state.core_mode = None;
    }

    /// Replace the pending scenario Starts.
    pub fn stage(&self, plan: StartPlan) {
        let mut state = self.0.lock().expect("live harness state lock poisoned");
        state.pending = plan.0;
        state
            .started_runs
            .lock()
            .expect("started runs lock poisoned")
            .clear();
    }

    /// Copy staged adapter Starts for a front-end integration test.
    #[cfg(feature = "test-support")]
    pub fn pending_starts_for_test(&self) -> Vec<host_play::live_start::PendingCatalogStart> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .pending
            .clone()
    }

    #[cfg(feature = "js")]
    /// Resolve a loaded card and stage its normal or pair-witness Starts.
    pub fn stage_loaded_card(
        &self,
        scripts: &mut crate::Scripts,
        names: &[String],
        choice: &crate::scripts::ScriptChoice,
        bag: Option<Map<String, Value>>,
        inject_companion_as: Option<&str>,
        loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        let (source, lookup) = choice
            .loaded_card()
            .ok_or_else(|| "live start requires a loaded card choice".to_string())?;
        let pair = {
            let state = self.0.lock().expect("live harness state lock poisoned");
            match state.core_mode {
                Some(host_play::live_gate::LiveCore::Pair(case)) => Some((
                    case,
                    state
                        .pair
                        .clone()
                        .ok_or_else(|| "pair core watch handle unavailable".to_string())?,
                )),
                _ => None,
            }
        };
        let plan = if let Some((case, watch)) = pair {
            let (library, _, _) = scripts.live_start_parts();
            let card = library
                .get(source.to_script(), lookup)
                .cloned()
                .ok_or_else(|| format!("loaded script {lookup} is unavailable"))?;
            let siblings = host_play::live_start::card_siblings(library, &card)?;
            StartPlan(host_play::live_start::pair_starts(
                names,
                case,
                host_play::live_start::PairLoad {
                    js: card.js,
                    checked: card.checked,
                },
                &card.settings_schema,
                siblings,
                &watch,
            )?)
        } else {
            StartPlan::catalog_card(
                scripts,
                CreateCardBundle {
                    names,
                    source,
                    lookup,
                    bag,
                    inject_companion_as,
                    loadouts,
                },
            )?
        };
        self.stage(plan);
        // Nightly binds a passing live receipt to the exact staged catalog card.
        // An absent or ambiguous witness never qualifies the card.
        if source != crate::scripts::CardSource::Catalog {
            return Ok(());
        }
        let Some(path) = std::env::var_os("BOT_LIVE_CATALOG_WITNESS") else {
            return Ok(());
        };
        let Some(card) = scripts.card(source, lookup) else {
            return Ok(());
        };
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let witness = serde_json::json!({"name": card.name(), "sha256": card.sha256()});
            let _ = writeln!(file, "{witness}");
        }
        Ok(())
    }

    /// Whether a scenario runner is installed.
    pub fn is_present(&self) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .is_some()
    }

    /// Share the runner handle with a per-frame front-end hook.
    pub fn share(&self) -> Self {
        Self(std::sync::Arc::clone(&self.0))
    }

    /// Borrow the scenario route and aim for one named slot during projection.
    pub fn with_route_for<R>(
        &self,
        name: &str,
        project: impl FnOnce(
            bool,
            Option<&nav_planner::router::Route>,
            Option<api::snapshot::WorldTile>,
        ) -> R,
    ) -> R {
        let state = self.0.lock().expect("live harness state lock poisoned");
        match state.runner.as_ref() {
            Some(runner) if runner.drives(name) => {
                project(true, runner.armed_route(), runner.current_aim())
            }
            _ => project(false, None, None),
        }
    }

    pub(crate) fn install_play(&self, play: &host_play::Play) {
        let mut state = self.0.lock().expect("live harness state lock poisoned");
        state.start_handle = Some(play.script_start_handle());
        state.catalog = Some(play.catalog_core_watch());
        state.pair = Some(play.paired_core_watch());
        // A pass gate that the runner holds reads the slots of the previous
        // play: the next frame installs one for this play.
        if let Some(runner) = state.runner.as_mut() {
            runner.set_pass_gate(None);
        }
    }
}
