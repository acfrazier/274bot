//! Live-harness preparation of the session (null raster, stress, script and file runs).

use super::*;

impl Session {
    /// Live `null_raster` setup: temp vault with `test`/`test2`, multibox
    /// wall of both, only-render-selected + focus `test`, renderer on,
    /// then `login_all`. Slot threads keep using real `Focus` → `set_draw`.
    pub fn live_prepare_null_raster(&mut self) -> Result<(), String> {
        self.persist_ui = false;
        self.draw.set_persist(false);
        let profiles = frontend_core::live::LiveProfiles::null_raster();
        let server = self.live_vault_server()?;
        let path = profiles.panel_vault(&self.core, &server, 274_000_001, true)?;
        if !self.unlock_at(&path, profiles.passphrase()) {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "unlock_at failed".into()));
        }
        self.set_multibox(true);
        self.scatter.store(false, Ordering::Relaxed);
        // Live already loaded both names; keep the chooser closed so the rail stays usable.
        self.wall.chooser_open = false;
        self.load("test");
        self.load("test2");
        self.set_render_all(false);
        self.select("test");
        self.set_renderer(true);
        self.login_all();
        Ok(())
    }

    /// Prepare the benchmark run in this session's bound local state, joined
    /// to the live vault server's profile.
    #[cfg(feature = "memory-profile")]
    pub fn prepare_memory_run(
        &mut self,
        config: frontend_core::bench::BenchConfig,
    ) -> Result<frontend_core::bench::BenchRun, String> {
        let server = self.live_vault_server()?;
        frontend_core::bench::BenchRun::prepare_in(&self.core, config, "panel", &server)
            .map_err(|error| error.to_string())
    }

    #[cfg(feature = "memory-profile")]
    pub fn prepare_memory(&mut self, run: &frontend_core::bench::BenchRun) -> Result<(), String> {
        use frontend_core::bench::RenderPolicy;
        self.persist_ui = false;
        self.draw.set_persist(false);
        self.mainland.store(true, Ordering::Relaxed);
        let policy = run.render_policy();
        let stress_wall = matches!(policy, RenderPolicy::Stress50 | RenderPolicy::Stress50Full);
        let scatter_seed = run.workload() == frontend_core::bench::Workload::Idle && stress_wall;
        self.scatter.store(scatter_seed, Ordering::Relaxed);
        if !self.start_vault(run.vault(), run.passphrase()) {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "benchmark vault failed".into()));
        }
        run.bind_seed_nav(&self.core)
            .map_err(|error| error.to_string())?;
        self.set_multibox(true);
        for name in run.names() {
            self.submit_reporting(OperatorCommand::Load, Targets::Profile(name));
        }
        self.sync_wall_focus();
        self.wall.chooser_open = false;
        self.memory_focus(run);
        if stress_wall {
            self.set_live_full_rate(matches!(policy, RenderPolicy::Stress50Full));
            self.sync_sidecar_cadence();
        }
        self.login_all();
        Ok(())
    }

    #[cfg(feature = "memory-profile")]
    pub fn memory_focus(&mut self, run: &frontend_core::bench::BenchRun) {
        let names = run.names();
        let name = &names[run.focus_index()];
        if self
            .focus
            .lock()
            .expect("focus lock is never poisoned")
            .focused
            .as_ref()
            != Some(name)
        {
            self.select(name);
        }
        let mut focus = self.focus.lock().expect("focus lock is never poisoned");
        crate::focus::memory_draw_policy(&mut focus, names, run.render_policy());
    }

    /// Live `stress50` RAM watch: 50 profiles on a MultiBox wall; only the focused pane paints.
    /// Run with `--release`; debug builds spike RAM with 50 heads.
    pub fn live_prepare_stress50(&mut self) -> Result<(), String> {
        warn_stress50_debug();
        self.live_prepare_stress(50, false)
    }

    /// Live `stress50_full`: the `stress50` wall with every member at the full-rate overlay.
    pub fn live_prepare_stress50_full(&mut self) -> Result<(), String> {
        warn_stress50_debug();
        self.live_prepare_stress(50, true)
    }

    /// Headed flat wall of `n` profiles (`s00`…`s{n-1}`). `full_rate`
    /// paints every member at 50 fps; otherwise cap-only RAM watch.
    fn live_prepare_stress(&mut self, n: usize, full_rate: bool) -> Result<(), String> {
        self.persist_ui = false;
        self.draw.set_persist(false);
        let profiles = frontend_core::live::LiveProfiles::stress(n);
        let server = self.live_vault_server()?;
        let path = profiles.panel_vault(&self.core, &server, 274_000_100, true)?;
        // Empty Play first: do not spawn last_focus before s00 focuses.
        if !self.start_vault(&path, profiles.passphrase()) {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "start_vault failed".into()));
        }
        // Only s00 may grow a GPU head in the RAM watch. Rail members stay raster Off: one flipped
        // only-render-selected would attach ~49 RenderWorlds. Full-rate keeps Gpu on every member.
        self.core
            .prepare_live_stress_profiles(profiles.entries(), full_rate);
        // Harness setup: spawns read the durable rows, so raster prefs must be on disk first.
        self.core.flush_writes();
        self.set_multibox(true);
        self.scatter.store(true, Ordering::Relaxed);
        self.wall.chooser_open = false;
        self.set_render_all(full_rate);
        // Load without focusing each member: a focus per load would join `maininit` on the UI
        // thread and the window would never present. s00 is focused last, so it is FIFO head.
        for name in profiles.names() {
            self.submit_reporting(OperatorCommand::Load, Targets::Profile(name));
        }
        self.sync_wall_focus();
        self.wall.chooser_open = false;
        self.select(&profiles.names()[0]);
        // NEVER assign sidecar_50 — it stays the operator knob. The live
        // overlay raises every *drawing* slot, Game included.
        self.set_live_full_rate(full_rate);
        self.sync_sidecar_cadence();
        self.login_all();
        Ok(())
    }

    #[cfg(feature = "js")]
    /// Fills the catalogue before the scenario selects a card; keeps the scan off the UI path.
    fn fill_live_catalog(&mut self) -> Result<(), String> {
        let root = self
            .catalog_root()
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "$RS2B0T catalog root unavailable".to_string())?;
        self.scripts
            .fill_catalog_blocking(&root)
            .map_err(|error| error.to_string())
    }

    fn stage_live_starts(&mut self, plan: frontend_core::live::StartPlan) {
        self.core.live_runner().stage(plan);
    }

    /// Prepare and stage one generic file scenario before Play starts.
    #[cfg(feature = "scenario-luau")]
    pub fn live_prepare_file(
        &mut self,
        options: frontend_core::launch::FileOptions,
    ) -> Result<frontend_core::launch::FileRun, String> {
        self.persist_ui = false;
        self.draw.set_persist(false);
        self.file_owned = true;

        let selection = self
            .launcher
            .selection(None)
            .map_err(|error| error.to_string())?;
        let frontend_core::launch::FileLaunch {
            run,
            accounts: names,
            settings,
            ..
        } = frontend_core::launch::FileLaunch::prepare(options, &selection, true)?;
        let entries = frontend_core::launch::mint_live_entries(&names);
        let profiles = frontend_core::live::LiveProfiles::from_live_entries(entries);
        self.core.stage_file_scenario(run.clone())?;

        let server = self.live_vault_server()?;
        let path = profiles.panel_vault_with_fight(
            &self.core,
            &server,
            274_000_001,
            true,
            settings.guardian_fight,
        )?;
        if !self.unlock_at(&path, profiles.passphrase()) {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "unlock_at failed".into()));
        }

        self.load_live_wall(&names, profiles.names());
        self.set_renderer(settings.renderer);
        self.set_render_all(!settings.only_render_selected);
        self.set_capture(settings.capture);
        self.set_live_full_rate(settings.full_rate);
        let nav = frontend_core::live::ScenarioNav::from(&settings.nav);
        self.nav_overlay = Some(from_scenario(&nav, &self.ui.nav));
        self.sync_sidecar_cadence();
        Ok(run)
    }

    /// Live `script_<name>` setup with a shared frontend-core scenario runner.
    pub fn live_prepare_script(
        &mut self,
        scenario: impl Into<frontend_core::live::Scenario>,
    ) -> Result<(), String> {
        let scenario = scenario.into();
        self.reset_live_prepare_state();
        let mut scenario = self.prepare_fixture_mode(scenario)?;
        let mut inject = scenario.settings_inject();
        if let Some(overrides) = scenario.take_settings_overrides() {
            inject
                .get_or_insert_with(serde_json::Map::new)
                .extend(overrides);
        }
        let view = scenario.view();
        let scenario_name = view.name().to_owned();
        let profile_count = view.profile_count();
        #[cfg(not(feature = "js"))]
        self.refuse_js_start_requests(&view)?;
        let profiles = self.build_live_profiles(&scenario_name, profile_count)?;
        let names = profiles.names();
        #[cfg(feature = "js")]
        self.refuse_external_core_conflict()?;
        self.apply_live_core(
            &scenario_name,
            names,
            &mut inject,
            view.inject_companion_as(),
        )?;
        self.set_script_settings_inject(inject);
        self.unlock_live_vault(&profiles)?;
        self.core.configure_live_core(names)?;
        #[cfg(feature = "js")]
        self.configure_external_loader(names)?;
        self.apply_scenario_view(&view, profile_count, names);
        self.install_and_stage_live_runner(scenario, names)?;
        self.login_all();
        Ok(())
    }

    /// Install the scenario runner and stage its requested script start.
    fn install_and_stage_live_runner(
        &mut self,
        scenario: frontend_core::live::Scenario,
        names: &[String],
    ) -> Result<(), String> {
        let view = scenario.view();
        #[cfg(feature = "js")]
        let fixture_loadouts = scenario.fixture_loadouts();
        #[cfg(feature = "js")]
        let fleet_cards = scenario.fleet_cards(names)?;
        #[cfg(feature = "js")]
        let start_request = self.live_start_request(&view);
        #[cfg(not(feature = "js"))]
        let start_script = view.start_script().map(str::to_owned);
        self.install_live_runner(scenario, names);
        #[cfg(feature = "js")]
        self.stage_live_start(start_request, names, fixture_loadouts, fleet_cards)?;
        #[cfg(not(feature = "js"))]
        self.stage_live_start(start_script.as_deref(), names)?;
        Ok(())
    }

    /// Resolve the live core mode for this boot; a pair core boot injects
    /// the companion's screen name under its key.
    fn apply_live_core(
        &mut self,
        scenario_name: &str,
        names: &[String],
        inject: &mut Option<serde_json::Map<String, serde_json::Value>>,
        companion_key: Option<&str>,
    ) -> Result<(), String> {
        let live_core = self.core.resolve_live_core(
            scenario_name,
            names.len(),
            frontend_core::live::CoreWitnesses {
                catalog_enabled: self.catalog_core_enabled,
                pair_enabled: self.pair_core_enabled,
            },
        )?;
        #[cfg(feature = "js")]
        self.inject_companion_member(inject, live_core, companion_key, names);
        #[cfg(not(feature = "js"))]
        let _ = (live_core, inject, companion_key);
        Ok(())
    }

    /// Point the external loader at the head account when the JS loader is on.
    #[cfg(feature = "js")]
    fn configure_external_loader(&mut self, names: &[String]) -> Result<(), String> {
        if self.external_core_enabled {
            self.core
                .configure_live_external_loader(names[0].clone(), self.external_ts.as_deref())?;
        }
        Ok(())
    }

    /// Own the view's start-request facts so they outlive the scenario.
    #[cfg(feature = "js")]
    fn live_start_request(&self, view: &frontend_core::live::ScenarioView<'_>) -> LiveStartRequest {
        LiveStartRequest {
            fleet_start: view.fleet_start(),
            start_file: view.start_file().map(str::to_owned),
            start_script: view.start_script().map(str::to_owned),
            inject_companion_as: view.inject_companion_as().map(str::to_owned),
        }
    }

    /// A fresh live boot starts from a quiet session: no UI persistence,
    /// no carried runner and no proof watches left over from a prior run.
    fn reset_live_prepare_state(&mut self) {
        self.persist_ui = false;
        self.draw.set_persist(false);
        self.core.live_runner().clear();
        #[cfg(test)]
        {
            self.catalog_core_watch
                .lock()
                .expect("catalog_core_watch lock is never poisoned")
                .take();
            self.paired_core_watch
                .lock()
                .expect("paired_core_watch lock is never poisoned")
                .take();
            #[cfg(feature = "js")]
            self.external_core_watch
                .lock()
                .expect("external_core_watch lock is never poisoned")
                .take();
        }
    }

    /// Refuse the offline-only prepare mode, apply the session fixture mode
    /// and refuse a run-prepared scenario that still carries setup cheats.
    fn prepare_fixture_mode(
        &mut self,
        scenario: frontend_core::live::Scenario,
    ) -> Result<frontend_core::live::Scenario, String> {
        if self.fixture_mode == frontend_core::live::FixtureMode::Prepare {
            return Err(
                "FixtureMode::Prepare is offline-only; use panel --prepare-fixture (no live boot)"
                    .into(),
            );
        }
        let scenario = scenario.fixture_mode(self.fixture_mode)?;
        if self.fixture_mode == frontend_core::live::FixtureMode::RunPrepared
            && scenario.run_prepared_has_setup_cheats()
        {
            return Err(format!(
                "run-prepared scenario {:?} still has setup cheats after rewrite",
                scenario.view().name()
            ));
        }
        Ok(scenario)
    }

    /// Without the JS surface, no scenario may request a JS start kind.
    #[cfg(not(feature = "js"))]
    fn refuse_js_start_requests(
        &self,
        view: &frontend_core::live::ScenarioView<'_>,
    ) -> Result<(), String> {
        if view.fleet_start().is_some()
            || view.start_file().is_some()
            || view
                .start_script()
                .is_some_and(|name| frontend_core::scripts::CompiledCardId::lookup(name).is_none())
        {
            return Err(JS_SURFACE_REFUSAL.into());
        }
        Ok(())
    }

    /// The run-prepared fixture saves: install them into `BOT_PLAYERS_DIR`
    /// when set, else report the saves the engine must already hold.
    fn install_run_prepared_fixture(
        &self,
        scenario_name: &str,
        profile_count: usize,
    ) -> Result<frontend_core::live::LiveProfiles, String> {
        let path = self.fixture_identity_path(scenario_name);
        let identity = frontend_core::live::FixtureIdentity::read_from(&path)?;
        identity.validate_for(scenario_name, profile_count)?;
        if let Ok(players) = std::env::var("BOT_PLAYERS_DIR") {
            let installed = identity.install_into_players_dir(&PathBuf::from(players), true)?;
            for path in &installed {
                println!("[panel] installed fixture save -> {}", path.display());
            }
        } else {
            let save_paths = identity
                .accounts()
                .into_iter()
                .map(|(_, path, _, _)| path)
                .collect::<Vec<_>>();
            println!(
                "[panel] run-prepared: BOT_PLAYERS_DIR unset; ensure engine already has {}",
                save_paths.join(", ")
            );
        }
        Ok(frontend_core::live::LiveProfiles::from_fixture_identity(
            identity,
        ))
    }

    /// The live profiles for this boot: the validated run-prepared fixture,
    /// or freshly minted accounts.
    fn build_live_profiles(
        &mut self,
        scenario_name: &str,
        profile_count: usize,
    ) -> Result<frontend_core::live::LiveProfiles, String> {
        match self.fixture_mode {
            frontend_core::live::FixtureMode::RunPrepared => {
                self.install_run_prepared_fixture(scenario_name, profile_count)
            }
            frontend_core::live::FixtureMode::Default => {
                Ok(frontend_core::live::LiveProfiles::mint(profile_count))
            }
            frontend_core::live::FixtureMode::Prepare => {
                unreachable!("prepare rejected above")
            }
        }
    }

    /// The external loader watch is mutually exclusive with the catalog and
    /// pair core proofs.
    #[cfg(feature = "js")]
    fn refuse_external_core_conflict(&self) -> Result<(), String> {
        if self.external_core_enabled && (self.catalog_core_enabled || self.pair_core_enabled) {
            return Err(
                "external loader watch is mutually exclusive with catalog/pair core".into(),
            );
        }
        Ok(())
    }

    /// A pair core boot injects the companion's screen name under its key.
    #[cfg(feature = "js")]
    fn inject_companion_member(
        &mut self,
        inject: &mut Option<serde_json::Map<String, serde_json::Value>>,
        live_core: frontend_core::live::LiveCoreMode,
        companion_key: Option<&str>,
        names: &[String],
    ) {
        if live_core != frontend_core::live::LiveCoreMode::Pair {
            return;
        }
        let Some(key) = companion_key else {
            return;
        };
        if names.len() > 1 {
            inject.get_or_insert_with(serde_json::Map::new).insert(
                key.to_string(),
                serde_json::Value::String(frontend_core::live::screen_name(&names[1])),
            );
        }
    }

    /// Unlock (or create) the live vault the prepared profiles belong to.
    fn unlock_live_vault(
        &mut self,
        profiles: &frontend_core::live::LiveProfiles,
    ) -> Result<(), String> {
        let server = self.live_vault_server()?;
        let path = profiles.panel_vault(&self.core, &server, 274_000_001, true)?;
        if !self.unlock_at(&path, profiles.passphrase()) {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "unlock_at failed".into()));
        }
        Ok(())
    }

    /// Apply the scenario view: quiet the wall, load every profile, focus
    /// the head and set the renderer flags and nav overlay.
    fn apply_scenario_view(
        &mut self,
        view: &frontend_core::live::ScenarioView<'_>,
        profile_count: usize,
        names: &[String],
    ) {
        self.mainland.store(view.mainland(), Ordering::Relaxed);
        self.scatter.store(false, Ordering::Relaxed);
        if profile_count > 1 {
            self.set_multibox(true);
        }
        self.wall.chooser_open = false;
        for name in names {
            self.load(name);
        }
        self.select(&names[0]);
        self.set_renderer(view.renderer());
        self.set_render_all(!view.only_render_selected());
        self.set_capture(view.capture());
        self.set_live_full_rate(view.full_rate());
        self.nav_overlay = Some(from_scenario(&view.nav(), &self.ui.nav));
        self.sync_sidecar_cadence();
    }

    /// Build the scenario runner for this boot and install it.
    fn install_live_runner(&mut self, scenario: frontend_core::live::Scenario, names: &[String]) {
        let play_config = self.launcher.play_config();
        let budget = frontend_core::live::budget_s_from_env();
        let runner = self.core.live_scenario_runner(
            scenario,
            names,
            play_config.host(),
            play_config.port(),
            budget,
        );
        self.core.live_runner().install(runner);
        self.live_script_stop_wait_started = None;
    }

    #[cfg(feature = "scenario-luau")]
    /// Quiet the wall and load every profile, focusing the head account.
    fn load_live_wall(&mut self, accounts: &[String], load_names: &[String]) {
        self.mainland.store(false, Ordering::Relaxed);
        self.scatter.store(false, Ordering::Relaxed);
        self.set_multibox(accounts.len() > 1);
        self.wall.chooser_open = false;
        for name in load_names {
            self.load(name);
        }
        self.select(&accounts[0]);
    }

    /// Stage the scenario's start request: fleet catalog, loaded file card
    /// or compiled/script card.
    #[cfg(feature = "js")]
    fn stage_live_start(
        &mut self,
        request: LiveStartRequest,
        names: &[String],
        fixture_loadouts: Vec<api::loadout::Loadout>,
        fleet_cards: Vec<&'static str>,
    ) -> Result<(), String> {
        if let Some(fleet) = request.fleet_start {
            self.stage_fleet_start(fleet, names, fixture_loadouts, &fleet_cards)?;
        } else if let Some(file_name) = request.start_file.as_deref() {
            self.stage_file_start(
                file_name,
                names,
                request.inject_companion_as.as_deref(),
                fixture_loadouts,
            )?;
        } else if let Some(card_name) = request.start_script.as_deref() {
            self.stage_card_start(
                card_name,
                names,
                request.inject_companion_as.as_deref(),
                fixture_loadouts,
            )?;
        }
        Ok(())
    }

    /// Without the JS surface, only compiled script cards may be staged.
    #[cfg(not(feature = "js"))]
    fn stage_live_start(
        &mut self,
        start_script: Option<&str>,
        names: &[String],
    ) -> Result<(), String> {
        if let Some(card_name) = start_script {
            let card = frontend_core::scripts::CompiledCardId::lookup(card_name)
                .ok_or_else(|| JS_SURFACE_REFUSAL.to_string())?;
            self.script_sel = Some(ScriptChoice::compiled(card));
            let bag = self.scripts.compiled_bag(&self.core, &names[0], card)?;
            let plan = frontend_core::live::StartPlan::compiled(names[0].clone(), card, bag);
            self.stage_live_starts(plan);
        }
        Ok(())
    }

    /// Prepare every fleet card, then stage the catalog fleet start.
    #[cfg(feature = "js")]
    fn stage_fleet_start(
        &mut self,
        fleet: frontend_core::live::FleetStart,
        names: &[String],
        fixture_loadouts: Vec<api::loadout::Loadout>,
        fleet_cards: &[&'static str],
    ) -> Result<(), String> {
        self.fill_live_catalog()?;
        for card in fleet_cards {
            if !self.scripts.card_is_prepared(CardSource::Catalog, card) {
                self.scripts
                    .transpile_blocking(CardSource::Catalog, card)
                    .map_err(|error| error.to_string())?;
            }
        }
        let plan = frontend_core::live::StartPlan::fleet_catalog(
            &mut self.scripts,
            fleet,
            names,
            &fixture_loadouts,
        )?;
        self.stage_live_starts(plan);
        Ok(())
    }

    /// Load the in-tree example file and stage it as the live card.
    #[cfg(feature = "js")]
    fn stage_file_start(
        &mut self,
        file_name: &str,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        let identity = self.scripts.load_live_example_identity(file_name)?;
        self.script_sel = Some(ScriptChoice::loaded(CardSource::File, &identity));
        let bag = self.pending_card_settings_bag(CardSource::File, &identity);
        let choice = self
            .script_sel
            .as_ref()
            .expect("live loaded-card selection is set");
        let plan = self.core.live_runner().stage_loaded_card(
            &mut self.scripts,
            names,
            choice,
            bag,
            inject_companion_as,
            fixture_loadouts,
        );
        plan?;
        Ok(())
    }

    /// Stage the compiled registry card, else load its file fixture or
    /// transpile the catalog card and stage that.
    #[cfg(feature = "js")]
    fn stage_card_start(
        &mut self,
        card_name: &str,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        if let Some(card) = frontend_core::scripts::CompiledCardId::lookup(card_name) {
            self.script_sel = Some(ScriptChoice::compiled(card));
            let bag = self.scripts.compiled_bag(&self.core, &names[0], card)?;
            let plan = frontend_core::live::StartPlan::compiled(names[0].clone(), card, bag);
            self.stage_live_starts(plan);
            return Ok(());
        }
        if let Some((fixture, stem)) = frontend_core::live::live_file_fixture(card_name) {
            self.stage_fixture_card(
                card_name,
                &stem,
                fixture,
                names,
                inject_companion_as,
                fixture_loadouts,
            )?;
            return Ok(());
        }
        self.stage_catalog_card(card_name, names, inject_companion_as, fixture_loadouts)
    }

    /// Load the card's file fixture and stage it as the live card.
    #[cfg(feature = "js")]
    fn stage_fixture_card(
        &mut self,
        card_name: &str,
        stem: &str,
        fixture: PathBuf,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        self.scripts.stage_load_file(fixture);
        let submitted = self
            .submit_script_command(OperatorCommand::LoadScriptFile, Targets::Application)
            .ok_or_else(|| format!("load {card_name} fixture: command was not submitted"))?;
        if let Some(error) = self.core.command_failure(submitted.request()) {
            return Err(format!("load {card_name} fixture: {error}"));
        }
        if self.scripts.card(CardSource::File, stem).is_none() {
            return Err(format!("file fixture {card_name} missing after load"));
        }
        self.script_sel = Some(ScriptChoice::loaded(CardSource::File, stem));
        let bag = self.pending_card_settings_bag(CardSource::File, stem);
        let choice = self
            .script_sel
            .as_ref()
            .expect("live loaded-card selection is set");
        self.core.live_runner().stage_loaded_card(
            &mut self.scripts,
            names,
            choice,
            bag,
            inject_companion_as,
            fixture_loadouts,
        )?;
        Ok(())
    }

    /// Transpile the catalog card and stage it as the live card.
    #[cfg(feature = "js")]
    fn stage_catalog_card(
        &mut self,
        card_name: &str,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        self.fill_live_catalog()?;
        self.scripts
            .transpile_blocking(CardSource::Catalog, card_name)
            .map_err(|error| format!("transpile {card_name}: {error}"))?;
        if self.scripts.card(CardSource::Catalog, card_name).is_none() {
            return Err(format!(
                "$RS2B0T catalog has no {card_name} card (is $RS2B0T set?)"
            ));
        }
        self.script_sel = Some(ScriptChoice::loaded(CardSource::Catalog, card_name));
        let bag = self.pending_card_settings_bag(CardSource::Catalog, card_name);
        let choice = self
            .script_sel
            .as_ref()
            .expect("live loaded-card selection is set");
        self.core.live_runner().stage_loaded_card(
            &mut self.scripts,
            names,
            choice,
            bag,
            inject_companion_as,
            fixture_loadouts,
        )?;
        Ok(())
    }
}

/// 50-head watches are a release RAM/GPU check; debug builds look frozen and spike RSS.
/// Unit tests calling the shared helper at N=2/3 must not FAIL on it.
fn warn_stress50_debug() {
    if cfg!(debug_assertions) {
        eprintln!(
            "panel-play: stress50 is a release RAM watch — run with cargo run --release -p panel --bin panel-play -- --live stress50"
        );
    }
}

/// The start request a scenario view carries, owned so it outlives the
/// scenario the runner consumes.
#[cfg(feature = "js")]
struct LiveStartRequest {
    fleet_start: Option<frontend_core::live::FleetStart>,
    start_file: Option<String>,
    start_script: Option<String>,
    inject_companion_as: Option<String>,
}
