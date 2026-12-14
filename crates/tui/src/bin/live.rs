//! Live-harness helpers: mainland seeding, live prepare/status/exit handling.

use super::*;

/// The mainland seed state a slot's frame hands to [`seed_mainland_on_ready`].
pub(super) struct MainlandSeed<'a> {
    pub(super) sent: &'a Mutex<HashSet<String>>,
    pub(super) name: &'a str,
    pub(super) enabled: bool,
    pub(super) ready: bool,
    pub(super) last_login_reconnect: Option<bool>,
}

/// Claim the one mainland seed for a slot's cold login. Reconnects retain
/// scenario-owned position, while an ordinary interactive boot stays opt-in.
fn take_mainland_seed(seed: &MainlandSeed<'_>) -> bool {
    seed.enabled
        && seed.last_login_reconnect != Some(true)
        && seed
            .sent
            .lock()
            .expect("mainland seed mutex")
            .insert(seed.name.to_string())
}

pub(super) fn seed_mainland_on_ready<D: api::interact::Driver>(
    driver: &mut D,
    seed: &MainlandSeed<'_>,
) -> bool {
    if seed.ready && take_mainland_seed(seed) {
        api::interact::mainland_hop(driver);
        true
    } else {
        false
    }
}

/// The owned inputs `--live script_*` reads from its scenario view.
struct LiveViewInputs {
    name: String,
    profile_count: usize,
    deadline: Duration,
    start_script: Option<String>,
    start_file: Option<String>,
    fleet_start: Option<frontend_core::live::FleetStart>,
    guardian_fight: &'static [&'static str],
    #[cfg(feature = "js")]
    inject_companion_as: Option<String>,
}

#[cfg(not(feature = "js"))]
fn live_js_start_rejected(inputs: &LiveViewInputs) -> Option<String> {
    if inputs.fleet_start.is_some() || inputs.start_file.is_some() {
        return Some("live file/fleet starts require JavaScript support".into());
    }
    if let Some(card_name) = inputs.start_script.as_deref() {
        if CompiledCardId::lookup(card_name).is_none() {
            return Some(format!(
                "live script {card_name} requires JavaScript support"
            ));
        }
    }
    None
}

fn live_scene_inputs(scenario: &frontend_core::live::Scenario) -> LiveViewInputs {
    let view = scenario.view();
    LiveViewInputs {
        name: view.name().to_owned(),
        profile_count: view.profile_count(),
        deadline: view.deadline(),
        start_script: view.start_script().map(str::to_owned),
        start_file: view.start_file().map(str::to_owned),
        fleet_start: view.fleet_start(),
        guardian_fight: view.guardian_fight(),
        #[cfg(feature = "js")]
        inject_companion_as: view.inject_companion_as().map(str::to_owned),
    }
}

#[cfg(feature = "js")]
fn live_companion_inject(
    settings_inject: &mut Option<serde_json::Map<String, serde_json::Value>>,
    live_core: frontend_core::live::LiveCoreMode,
    inject_companion_as: Option<&str>,
    names: &[String],
) {
    if live_core != frontend_core::live::LiveCoreMode::Pair {
        if let Some(key) = inject_companion_as {
            if names.len() > 1 {
                settings_inject
                    .get_or_insert_with(serde_json::Map::new)
                    .insert(
                        key.to_string(),
                        serde_json::Value::String(frontend_core::live::screen_name(&names[1])),
                    );
            }
        }
    }
}

/// The js scenario start kinds, bundled for the stage dispatch.
#[cfg(feature = "js")]
struct LiveStartDispatch<'a> {
    fleet_start: Option<frontend_core::live::FleetStart>,
    start_file: Option<String>,
    start_script: Option<String>,
    names: &'a [String],
    inject_companion_as: Option<String>,
    fixture_loadouts: Vec<api::loadout::Loadout>,
    fleet_cards: Vec<&'static str>,
}

/// The proof inputs the tail of [`TuiSession::live_status`] builds on.
struct LiveProofTail<'a> {
    name: &'a str,
    decision: &'a frontend_core::live::WatchDecision,
    timing: Option<frontend_core::live::LiveTimingView>,
    status: Option<frontend_core::live::RunnerStatus>,
    evidence: String,
    failure: Option<String>,
    soaking: bool,
}

fn arm_live_soak(session: &mut TuiSession, budget: Option<std::time::Duration>) {
    if let Some(budget) = budget {
        session.live_soak_until = Some(Instant::now() + budget);
        session.live_announced_pass = false;
    }
}

impl TuiSession {
    /// `--live script_*` boot: minted ephemeral vault + spawn + runner. With
    /// `--catalog-core` / `--pair-core` the Play-owned witness is armed
    /// before either slot publishes, exactly like the panel watches.
    pub(super) fn live_prepare_script(
        &mut self,
        mut scenario: frontend_core::live::Scenario,
    ) -> Result<(), String> {
        self.persist_ui = false;
        let inputs = live_scene_inputs(&scenario);
        let mut settings_inject = scenario.settings_inject();
        if let Some(overrides) = scenario.take_settings_overrides() {
            settings_inject
                .get_or_insert_with(serde_json::Map::new)
                .extend(overrides);
        }
        #[cfg(feature = "js")]
        let fixture_loadouts = scenario.fixture_loadouts();
        #[cfg(not(feature = "js"))]
        if let Some(error) = live_js_start_rejected(&inputs) {
            return Err(error);
        }
        let live_core = self.core.resolve_live_core(
            &inputs.name,
            inputs.profile_count,
            frontend_core::live::CoreWitnesses {
                catalog_enabled: self.live_catalog_core,
                pair_enabled: self.live_pair_core,
            },
        )?;
        let profiles = frontend_core::live::LiveProfiles::mint(inputs.profile_count);
        self.live_duel_arena_teardown =
            cell_duel_teardown_enabled(&inputs.name, self.live_pair_core, &live_core);
        self.live_duel_receipt = None;
        let names = profiles.names();
        #[cfg(feature = "js")]
        live_companion_inject(
            &mut settings_inject,
            live_core,
            inputs.inject_companion_as.as_deref(),
            names,
        );
        #[cfg(feature = "js")]
        let fleet_cards = scenario.fleet_cards(names)?;
        self.live_vault_scene(&profiles, inputs.guardian_fight)?;
        self.live_name = Some(inputs.name);
        self.live_stop_wait_started = None;
        let budget = frontend_core::live::budget_s_from_env();
        arm_live_soak(self, budget);
        self.install_live_runner(scenario, names, budget, settings_inject)?;
        #[cfg(feature = "js")]
        self.stage_live_start(LiveStartDispatch {
            fleet_start: inputs.fleet_start,
            start_file: inputs.start_file,
            start_script: inputs.start_script,
            names,
            inject_companion_as: inputs.inject_companion_as,
            fixture_loadouts,
            fleet_cards,
        })?;
        #[cfg(not(feature = "js"))]
        if let Some(card_name) = inputs.start_script {
            self.stage_live_compiled_start(&card_name, names)?;
        }
        self.start_live_clock(budget, inputs.deadline);
        Ok(())
    }

    /// Start the live core deadline and the pair-setup timing. Runs after
    /// the Start is staged so the catalog fill and the transpile do not eat
    /// into the core and pair-setup deadlines.
    fn start_live_clock(&mut self, budget: Option<Duration>, scenario_deadline: Duration) {
        let live_started = Instant::now();
        self.live_core_deadline =
            self.core
                .live_runner()
                .core_deadline(budget, scenario_deadline, live_started);
        self.core
            .live_runner()
            .configure_pair_setup_timing(live_started, self.live_core_deadline);
    }

    /// Mint the ephemeral vault for the scenario's profiles and unlock it.
    fn live_vault_scene(
        &mut self,
        profiles: &frontend_core::live::LiveProfiles,
        guardian_fight: &[&str],
    ) -> Result<(), String> {
        let server = self.launcher.launch_vault_server();
        let path = profiles.tui_vault(&self.core, &server, guardian_fight)?;
        self.live_logout = Some(Arc::new(Mutex::new(LiveLogoutControl::default())));
        self.unlock_at(&path, profiles.passphrase())?;
        self.core.configure_live_core(profiles.names())?;
        Ok(())
    }

    /// Install the scenario runner, seed the inject, and load + log in every
    /// profile before focusing the first.
    fn install_live_runner(
        &mut self,
        scenario: frontend_core::live::Scenario,
        names: &[String],
        budget: Option<Duration>,
        settings_inject: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> Result<(), String> {
        let play_config = self.launcher.play_config();
        let runner = self.core.live_scenario_runner(
            scenario,
            names,
            play_config.host(),
            play_config.port(),
            budget,
        );
        self.core.live_runner().install(runner);
        self.scripts.set_inject(settings_inject);
        self.names = names.to_vec();
        for name in names {
            self.load_and_login(name);
        }
        self.focus(&names[0]);
        Ok(())
    }

    /// Stage the scenario's Start: fleet catalog, loaded file card or the
    /// script card. The driven slot's bag names its companion, exactly as
    /// the panel injects it; the companion's own bag is built by the Start
    /// plan. A pair-core run builds both bags itself.
    #[cfg(feature = "js")]
    fn stage_live_start(&mut self, dispatch: LiveStartDispatch<'_>) -> Result<(), String> {
        if let Some(fleet) = dispatch.fleet_start {
            self.fill_rs2b0t_cards_for_live_start()?;
            for card in dispatch.fleet_cards {
                self.scripts
                    .transpile_blocking(CardSource::Catalog, card)
                    .map_err(|error| error.to_string())?;
            }
            let plan = frontend_core::live::StartPlan::fleet_catalog(
                &mut self.scripts,
                fleet,
                dispatch.names,
                &dispatch.fixture_loadouts,
            )?;
            self.core.live_runner().stage(plan);
            return Ok(());
        }
        if let Some(file_name) = dispatch.start_file {
            return self.stage_live_file_start(
                &file_name,
                dispatch.names,
                dispatch.inject_companion_as.as_deref(),
                dispatch.fixture_loadouts,
            );
        }
        if let Some(card_name) = dispatch.start_script {
            return self.stage_live_script_start(
                &card_name,
                dispatch.names,
                dispatch.inject_companion_as.as_deref(),
                dispatch.fixture_loadouts,
            );
        }
        Ok(())
    }

    #[cfg(feature = "js")]
    fn stage_live_file_start(
        &mut self,
        file_name: &str,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        let identity = self.scripts.load_live_example_identity(file_name)?;
        let choice = self
            .scripts
            .card(CardSource::File, &identity)
            .ok_or_else(|| format!("file example {file_name} missing after identity load"))?
            .choice();
        self.script_sel = Some(choice);
        let bag = self.pending_settings_bag(CardSource::File, &identity);
        let selected = self
            .script_sel
            .as_ref()
            .expect("live loaded-card selection is set");
        self.core.live_runner().stage_loaded_card(
            &mut self.scripts,
            names,
            selected,
            bag,
            inject_companion_as,
            fixture_loadouts,
        )?;
        Ok(())
    }

    /// Stage the script card: a compiled card, the checked-in live file
    /// fixture (TradeBot — the panel loads it as a File card, so the TUI
    /// takes the same branch), or a catalog card transpiled fresh.
    #[cfg(feature = "js")]
    fn stage_live_script_start(
        &mut self,
        card_name: &str,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        if let Some(id) = CompiledCardId::lookup(card_name) {
            self.script_sel = Some(ScriptChoice::compiled(id));
            let bag = self.scripts.compiled_bag(&self.core, &names[0], id)?;
            self.core
                .live_runner()
                .stage(frontend_core::live::StartPlan::compiled(
                    names[0].clone(),
                    id,
                    bag,
                ));
            return Ok(());
        }
        if frontend_core::live::live_file_fixture(card_name).is_some() {
            return self.stage_live_fixture_start(
                card_name,
                names,
                inject_companion_as,
                fixture_loadouts,
            );
        }
        self.stage_live_catalog_start(card_name, names, inject_companion_as, fixture_loadouts)
    }

    #[cfg(feature = "js")]
    fn stage_live_fixture_start(
        &mut self,
        card_name: &str,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        let (fixture, stem) = frontend_core::live::live_file_fixture(card_name)
            .expect("the caller checked for a live file fixture");
        self.scripts.stage_load_file(fixture);
        let submitted = self
            .submit_raw(OperatorCommand::LoadScriptFile, Targets::Application)
            .map_err(|error| format!("load {card_name} fixture: {error}"))?;
        if let Some(error) = self.core.command_failure(submitted.request()) {
            return Err(format!("load {card_name} fixture: {error}"));
        }
        if self.scripts.card(CardSource::File, &stem).is_none() {
            return Err(format!("file fixture {card_name} missing after load"));
        }
        self.stage_loaded_card_for_live(
            CardSource::File,
            &stem,
            names,
            inject_companion_as,
            fixture_loadouts,
        )
    }

    #[cfg(feature = "js")]
    fn stage_live_catalog_start(
        &mut self,
        card_name: &str,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        self.fill_rs2b0t_cards_for_live_start()?;
        self.scripts
            .transpile_blocking(CardSource::Catalog, card_name)
            .map_err(|error| error.to_string())?;
        self.stage_loaded_card_for_live(
            CardSource::Catalog,
            card_name,
            names,
            inject_companion_as,
            fixture_loadouts,
        )
    }

    #[cfg(feature = "js")]
    fn stage_loaded_card_for_live(
        &mut self,
        source: CardSource,
        card: &str,
        names: &[String],
        inject_companion_as: Option<&str>,
        fixture_loadouts: Vec<api::loadout::Loadout>,
    ) -> Result<(), String> {
        self.script_sel = Some(ScriptChoice::loaded(source, card));
        let bag = self.pending_settings_bag(source, card);
        let selected = self
            .script_sel
            .as_ref()
            .expect("live loaded-card selection is set");
        self.core.live_runner().stage_loaded_card(
            &mut self.scripts,
            names,
            selected,
            bag,
            inject_companion_as,
            fixture_loadouts,
        )?;
        Ok(())
    }

    #[cfg(not(feature = "js"))]
    fn stage_live_compiled_start(
        &mut self,
        card_name: &str,
        names: &[String],
    ) -> Result<(), String> {
        let id = CompiledCardId::lookup(card_name)
            .expect("no-JS live script was checked before starting");
        self.script_sel = Some(ScriptChoice::compiled(id));
        let bag = self.scripts.compiled_bag(&self.core, &names[0], id)?;
        self.core
            .live_runner()
            .stage(frontend_core::live::StartPlan::compiled(
                names[0].clone(),
                id,
                bag,
            ));
        Ok(())
    }

    #[cfg(feature = "scenario-luau")]
    pub(super) fn live_prepare_file(
        &mut self,
        options: frontend_core::launch::FileOptions,
    ) -> Result<(), String> {
        self.persist_ui = false;
        self.mainland = false;
        let selection = self
            .launcher
            .selection(None)
            .map_err(|error| error.to_string())?;
        let frontend_core::launch::FileLaunch {
            run,
            accounts: names,
            name,
            settings,
        } = frontend_core::launch::FileLaunch::prepare(options, &selection, false)?;
        let entries = frontend_core::launch::mint_live_entries(&names);
        let profiles = frontend_core::live::LiveProfiles::from_live_entries(entries);
        self.core.stage_file_scenario(run.clone())?;
        self.names = names;
        self.file_run = Some(TuiFileRun {
            name,
            run,
            last_step: None,
        });
        let server = self.launcher.launch_vault_server();
        let vault = profiles.tui_vault(&self.core, &server, settings.guardian_fight)?;
        self.unlock_at(&vault, profiles.passphrase())?;
        for name in profiles.names() {
            self.load_and_login(name);
        }
        if let Some(name) = self.names.first().cloned() {
            self.focus(&name);
        }
        Ok(())
    }

    fn script_self_stop_observed(&self, needle: &str) -> bool {
        self.names
            .first()
            .is_some_and(|name| self.core.live_script_self_stop_observed(name, needle))
    }

    pub(super) fn is_live_mode(&self) -> bool {
        let file = {
            #[cfg(feature = "scenario-luau")]
            {
                self.file_run.is_some()
            }
            #[cfg(not(feature = "scenario-luau"))]
            {
                false
            }
        };
        self.live_name.is_some() || file
    }

    /// The `--live` terminal state: `Some(exit code)` when the runner passed
    /// (0) or failed (1), `None` while it runs. Proof lines are returned, so
    /// a headed loop can hold them until after alternate-screen restore; the
    /// shared live gate decides exactly as the panel watches do.
    pub(super) fn live_status(&mut self) -> (Option<i32>, Vec<ProofLine>) {
        #[cfg(feature = "scenario-luau")]
        if self.file_run.is_some() {
            return self.live_file_status();
        }
        let Some(name) = self.live_name.clone() else {
            return (None, Vec::new());
        };
        let name = name.as_str();
        let now = Instant::now();
        let runner = self.core.live_runner();
        let timing = runner.timing_view(now);
        if runner.pair_setup_expired(now) {
            return live_setup_expired(name, timing);
        }
        let decision = runner.watch_decision(self.live_core_deadline, now);
        let status = runner.status();
        let evidence = runner.evidence_json().unwrap_or_default();
        let failure = runner.failure_message();
        if let Some(result) = self.live_gate_outcome(&decision, timing, now, status) {
            return result;
        }
        let soaking = self.live_soak_until.is_some_and(|t| now < t);
        self.live_proof_tail(LiveProofTail {
            name,
            decision: &decision,
            timing,
            status,
            evidence,
            failure,
            soaking,
        })
    }

    fn live_gate_outcome(
        &mut self,
        decision: &frontend_core::live::WatchDecision,
        timing: Option<frontend_core::live::LiveTimingView>,
        now: Instant,
        status: Option<frontend_core::live::RunnerStatus>,
    ) -> Option<(Option<i32>, Vec<ProofLine>)> {
        let name = self.live_name.as_deref().expect("live name checked");
        if let Some(message) = self.terminal_startup_failure() {
            let receipt = format!("FAIL: live {name} startup: {message}");
            return Some((
                Some(1),
                live_fail_lines(name, timing, decision, receipt, &message),
            ));
        }
        for gate in [decision.catalog(), decision.pair()] {
            if let Some(message) = gate.failure_message() {
                let receipt = format!("FAIL: live {name} {message}");
                return Some((
                    Some(1),
                    live_fail_lines(name, timing, decision, receipt, message),
                ));
            }
        }
        if status != Some(frontend_core::live::RunnerStatus::Passed) {
            return None;
        }
        let mut grace = self.live_stop_wait_started;
        let hold = decision.pass_hold(
            self.core.live_runner().wait_script_stop(),
            |needle| self.script_self_stop_observed(needle),
            &mut grace,
            now,
        );
        self.live_stop_wait_started = grace;
        match hold.kind() {
            frontend_core::live::PassHoldKind::Core
            | frontend_core::live::PassHoldKind::CleanStop => Some((None, Vec::new())),
            frontend_core::live::PassHoldKind::TimedOut => {
                let message = hold
                    .failure_message()
                    .expect("timed-out clean-stop holds carry their failure reason");
                let receipt = format!("FAIL: live {name} {message}");
                Some((
                    Some(1),
                    live_fail_lines(name, timing, decision, receipt, message),
                ))
            }
            frontend_core::live::PassHoldKind::Release => None,
        }
    }

    /// The PASS/FAIL proof and exit for a runner that did not fail at a gate
    /// or hold: witnesses, timing, then the proof lines.
    fn live_proof_tail(&mut self, tail: LiveProofTail<'_>) -> (Option<i32>, Vec<ProofLine>) {
        let was_announced = self.live_announced_pass;
        let (code, proof, announced) = live_proof(LiveProofRequest {
            name: tail.name,
            status: tail.status,
            evidence: &tail.evidence,
            failure: tail.failure.as_deref(),
            soaking: tail.soaking,
            announced_pass: was_announced,
        });
        let announce = announced && !was_announced;
        let timing_due = code.is_some() || announce;
        let mut lines = live_proof_witnesses(code, announce, tail.decision, tail.name);
        if timing_due {
            if let Some(timing) = tail.timing {
                let receipt = live_timing_record(tail.name, timing);
                lines.push(if code == Some(1) {
                    ProofLine::Stderr(receipt)
                } else {
                    ProofLine::Stdout(receipt)
                });
            }
        }
        lines.extend(proof);
        self.live_announced_pass = announced;
        if code == Some(1) && std::env::var_os("BOT_DEBUG").is_some() {
            if let Some(slot) = self.names.first() {
                if let Some(details) = self.core.live_script_lifecycle_debug(slot) {
                    lines.push(ProofLine::Stderr(format!(
                        "[tui-play] script lifecycle slot={slot:?} {details}"
                    )));
                }
            }
        }
        (code, lines)
    }

    #[cfg(feature = "scenario-luau")]
    fn live_file_status(&mut self) -> (Option<i32>, Vec<ProofLine>) {
        let Some(file) = self.file_run.as_mut() else {
            return (None, Vec::new());
        };
        match file.run.status() {
            frontend_core::scenario_luau::RunnerStatus::Seeding
            | frontend_core::scenario_luau::RunnerStatus::Retiring => (None, Vec::new()),
            frontend_core::scenario_luau::RunnerStatus::Running { step, total } => {
                if file.last_step != Some((step, total)) {
                    file.last_step = Some((step, total));
                    (
                        None,
                        vec![ProofLine::Stdout(format!(
                            "file scenario: running step {}/{}",
                            step + 1,
                            total
                        ))],
                    )
                } else {
                    (None, Vec::new())
                }
            }
            frontend_core::scenario_luau::RunnerStatus::Passed => (Some(0), Vec::new()),
            frontend_core::scenario_luau::RunnerStatus::Failed(reason) => (
                Some(1),
                vec![ProofLine::Stderr(format!(
                    "FAIL: file scenario {}: {reason}",
                    file.name
                ))],
            ),
        }
    }

    /// Finish a live run only after each account has cleanly disconnected.
    pub(super) fn finish_live_exit(
        &mut self,
        app: &mut TuiApp,
        result: Result<i32, String>,
    ) -> Result<i32, String> {
        if !self.is_live_mode() {
            return result;
        }
        #[cfg(feature = "scenario-luau")]
        if let Some(file) = &self.file_run {
            let terminal = self.file_run_terminal(file, result);
            self.quit(app);
            return terminal;
        }
        if self.live_name.is_some() {
            self.core.live_runner().clear();
        }
        let logout = self.clean_logout_live(app);
        self.quit(app);
        self.live_exit_result(result, logout)
    }

    #[cfg(feature = "scenario-luau")]
    fn file_run_terminal(
        &self,
        file: &TuiFileRun,
        result: Result<i32, String>,
    ) -> Result<i32, String> {
        match result {
            Ok(0)
                if matches!(
                    file.run.status(),
                    frontend_core::scenario_luau::RunnerStatus::Passed
                ) =>
            {
                if let Some(receipt) = file.run.receipt() {
                    eprintln!("PASS: file scenario receipt={receipt}");
                    Ok(0)
                } else {
                    Err("File scenario passed without a terminal receipt".into())
                }
            }
            Ok(0) => Err("File scenario closed before it passed".into()),
            _ => result,
        }
    }

    fn live_exit_result(
        &mut self,
        result: Result<i32, String>,
        logout: Result<(), String>,
    ) -> Result<i32, String> {
        match (result, logout) {
            (Ok(code), Ok(())) => {
                if let Some(receipt) = self.live_duel_receipt.take() {
                    receipt.emit();
                }
                if code == 0 {
                    if let Some(name) = self.live_name.as_deref() {
                        eprintln!(
                            "PASS: live {name} clean logout accounts={}",
                            self.names.join(", ")
                        );
                    }
                }
                Ok(code)
            }
            (Err(run_error), Ok(())) => Err(run_error),
            (Ok(_), Err(error)) => {
                eprintln!("FAIL: live logout: {error}");
                Ok(1)
            }
            (Err(run_error), Err(logout_error)) => {
                eprintln!("FAIL: live logout: {logout_error}");
                Err(format!("{run_error}; live logout failed: {logout_error}"))
            }
        }
    }
}

fn live_fail_lines(
    name: &str,
    timing: Option<frontend_core::live::LiveTimingView>,
    decision: &frontend_core::live::WatchDecision,
    receipt: String,
    message: &str,
) -> Vec<ProofLine> {
    let mut lines = witness_lines(decision, name, false);
    if let Some(timing) = timing {
        lines.push(ProofLine::Stderr(live_timing_record(name, timing)));
    }
    lines.push(ProofLine::Stderr(receipt));
    lines.push(ProofLine::Stderr(format!("FAIL: {message}")));
    lines
}
