//! Live-harness helpers: mainland seeding, proof lines and live status/exit handling.

use super::*;

/// Claim the one mainland seed for a slot's cold login. Reconnects retain
/// scenario-owned position, while an ordinary interactive boot stays opt-in.
fn take_mainland_seed(
    sent: &Mutex<HashSet<String>>,
    name: &str,
    enabled: bool,
    last_login_reconnect: Option<bool>,
) -> bool {
    enabled
        && last_login_reconnect != Some(true)
        && sent
            .lock()
            .expect("mainland seed mutex")
            .insert(name.to_string())
}

pub(super) fn seed_mainland_on_ready<D: api::interact::Driver>(
    driver: &mut D,
    sent: &Mutex<HashSet<String>>,
    name: &str,
    enabled: bool,
    ready: bool,
    last_login_reconnect: Option<bool>,
) -> bool {
    if ready && take_mainland_seed(sent, name, enabled, last_login_reconnect) {
        api::interact::mainland_hop(driver);
        true
    } else {
        false
    }
}

impl TuiSession {
    /// `--live script_*` boot: minted ephemeral vault + spawn + runner. With
    /// `--catalog-core` / `--pair-core` the Play-owned witness is armed
    /// before either slot publishes, exactly like the panel watches.
    pub(super) fn live_prepare_script(
        &mut self,
        scenario: frontend_core::live::Scenario,
    ) -> Result<(), String> {
        self.persist_ui = false;
        let view = scenario.view();
        let name = view.name().to_owned();
        let profile_count = view.profile_count();
        let scenario_deadline = view.deadline();
        let start_script = view.start_script().map(str::to_owned);
        let start_file = view.start_file().map(str::to_owned);
        let fleet_start = view.fleet_start();
        #[cfg(feature = "js")]
        let inject_companion_as = view.inject_companion_as().map(str::to_owned);
        let guardian_fight = view.guardian_fight();
        let settings_inject = scenario.settings_inject();
        #[cfg(feature = "js")]
        let mut settings_inject = settings_inject;
        #[cfg(feature = "js")]
        let fixture_loadouts = scenario.fixture_loadouts();
        #[cfg(not(feature = "js"))]
        if fleet_start.is_some() || start_file.is_some() {
            return Err("live file/fleet starts require JavaScript support".into());
        }
        #[cfg(not(feature = "js"))]
        if let Some(card_name) = start_script.as_deref() {
            if CompiledCardId::lookup(card_name).is_none() {
                return Err(format!(
                    "live script {card_name} requires JavaScript support"
                ));
            }
        }
        #[cfg(feature = "js")]
        let live_core = self.core.resolve_live_core(
            &name,
            profile_count,
            self.live_catalog_core,
            self.live_pair_core,
        )?;
        #[cfg(not(feature = "js"))]
        let live_core = self.core.resolve_live_core(
            &name,
            profile_count,
            self.live_catalog_core,
            self.live_pair_core,
        )?;
        let profiles = frontend_core::live::LiveProfiles::mint(profile_count);
        self.live_duel_arena_teardown =
            cell_duel_teardown_enabled(&name, self.live_pair_core, &live_core);
        self.live_duel_receipt = None;
        let names = profiles.names();
        // The driven slot's bag names its companion, exactly as the panel
        // injects it; the companion's own bag is built by the Start plan.
        // A pair-core run builds both bags itself.
        #[cfg(feature = "js")]
        if live_core != frontend_core::live::LiveCoreMode::Pair {
            if let Some(key) = inject_companion_as.as_deref() {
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
        #[cfg(feature = "js")]
        let fleet_cards = scenario.fleet_cards(names)?;
        let server = self.launcher.launch_vault_server();
        let path = profiles.tui_vault(&self.core, &server, guardian_fight)?;
        self.live_logout = Some(Arc::new(Mutex::new(LiveLogoutControl::default())));
        self.unlock_at(&path, profiles.passphrase())?;
        self.core.configure_live_core(names)?;
        self.live_name = Some(name);
        self.live_stop_wait_started = None;
        let play_config = self.launcher.play_config();
        let budget = frontend_core::live::budget_s_from_env();
        if let Some(budget) = budget {
            self.live_soak_until = Some(Instant::now() + budget);
            self.live_announced_pass = false;
        }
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
        #[cfg(feature = "js")]
        {
            if let Some(fleet) = fleet_start {
                self.fill_rs2b0t_cards_for_live_start()?;
                for card in fleet_cards {
                    self.scripts
                        .transpile_blocking(CardSource::Catalog, card)
                        .map_err(|error| error.to_string())?;
                }
                let plan = frontend_core::live::StartPlan::fleet_catalog(
                    &mut self.scripts,
                    fleet,
                    names,
                    &fixture_loadouts,
                )?;
                self.core.live_runner().stage(plan);
            } else if let Some(file_name) = start_file {
                let identity = self.scripts.load_live_example_identity(&file_name)?;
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
                    inject_companion_as.as_deref(),
                    fixture_loadouts,
                )?;
            } else if let Some(card_name) = start_script {
                if let Some(id) = CompiledCardId::lookup(&card_name) {
                    self.script_sel = Some(ScriptChoice::compiled(id));
                    let bag = self.scripts.compiled_bag(&self.core, &names[0], id)?;
                    self.core
                        .live_runner()
                        .stage(frontend_core::live::StartPlan::compiled(
                            names[0].clone(),
                            id,
                            bag,
                        ));
                } else if let Some((fixture, stem)) =
                    frontend_core::live::live_file_fixture(&card_name)
                {
                    // The checked-in live file fixture (TradeBot): the panel
                    // loads it as a File card; the catalog has no such card,
                    // so the TUI must take the same branch instead of
                    // failing with `no card (Catalog, TradeBot)`.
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
                    self.script_sel = Some(ScriptChoice::loaded(CardSource::File, &stem));
                    let bag = self.pending_settings_bag(CardSource::File, &stem);
                    let selected = self
                        .script_sel
                        .as_ref()
                        .expect("live loaded-card selection is set");
                    self.core.live_runner().stage_loaded_card(
                        &mut self.scripts,
                        names,
                        selected,
                        bag,
                        inject_companion_as.as_deref(),
                        fixture_loadouts,
                    )?;
                } else {
                    self.fill_rs2b0t_cards_for_live_start()?;
                    self.scripts
                        .transpile_blocking(CardSource::Catalog, &card_name)
                        .map_err(|error| error.to_string())?;
                    self.script_sel = Some(ScriptChoice::loaded(CardSource::Catalog, &card_name));
                    let bag = self.pending_settings_bag(CardSource::Catalog, &card_name);
                    let selected = self
                        .script_sel
                        .as_ref()
                        .expect("live loaded-card selection is set");
                    self.core.live_runner().stage_loaded_card(
                        &mut self.scripts,
                        names,
                        selected,
                        bag,
                        inject_companion_as.as_deref(),
                        fixture_loadouts,
                    )?;
                }
            }
        }
        #[cfg(not(feature = "js"))]
        if let Some(card_name) = start_script {
            let id = CompiledCardId::lookup(&card_name)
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
        }
        let live_started = Instant::now();
        self.live_core_deadline =
            self.core
                .live_runner()
                .core_deadline(budget, scenario_deadline, live_started);
        self.core
            .live_runner()
            .configure_pair_setup_timing(live_started, self.live_core_deadline);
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
        let Some(name) = self.live_name.as_deref() else {
            return (None, Vec::new());
        };
        let now = Instant::now();
        let runner = self.core.live_runner();
        let timing = runner.timing_view(now);
        if runner.pair_setup_expired(now) {
            let mut lines = Vec::new();
            if let Some(timing) = timing {
                lines.push(ProofLine::Stderr(live_timing_record(name, timing)));
            }
            lines.push(ProofLine::Stderr(format!(
                "FAIL: live {name} setup: paired fixture did not reach successful relog and scene readiness before its bounded pre-Start deadline"
            )));
            return (Some(1), lines);
        }
        let decision = runner.watch_decision(self.live_core_deadline, now);
        let witnesses = |ok: bool| {
            let mut lines = Vec::new();
            decision.for_each_record(|tag, witness| {
                let line = format!("{tag}: script_{name} {witness}");
                lines.push(if ok {
                    ProofLine::Stdout(line)
                } else {
                    ProofLine::Stderr(line)
                });
            });
            lines
        };
        let fail = |receipt: String, message: &str| {
            let mut lines = witnesses(false);
            if let Some(timing) = timing {
                lines.push(ProofLine::Stderr(live_timing_record(name, timing)));
            }
            lines.push(ProofLine::Stderr(receipt));
            lines.push(ProofLine::Stderr(format!("FAIL: {message}")));
            (Some(1), lines)
        };
        if let Some(message) = self.terminal_startup_failure() {
            return fail(format!("FAIL: live {name} startup: {message}"), &message);
        }
        for gate in [decision.catalog(), decision.pair()] {
            if let Some(message) = gate.failure_message() {
                return fail(format!("FAIL: live {name} {message}"), message);
            }
        }
        let status = runner.status();
        if status == Some(frontend_core::live::RunnerStatus::Passed) {
            let mut grace = self.live_stop_wait_started;
            let hold = decision.pass_hold(
                runner.wait_script_stop(),
                |needle| self.script_self_stop_observed(needle),
                &mut grace,
                now,
            );
            self.live_stop_wait_started = grace;
            match hold.kind() {
                frontend_core::live::PassHoldKind::Core
                | frontend_core::live::PassHoldKind::CleanStop => return (None, Vec::new()),
                frontend_core::live::PassHoldKind::TimedOut => {
                    let message = hold
                        .failure_message()
                        .expect("timed-out clean-stop holds carry their failure reason");
                    return fail(format!("FAIL: live {name} {message}"), message);
                }
                frontend_core::live::PassHoldKind::Release => {}
            }
        }
        let evidence = runner.evidence_json().unwrap_or_default();
        let failure = runner.failure_message();
        let soaking = self.live_soak_until.is_some_and(|t| now < t);
        let was_announced = self.live_announced_pass;
        let (code, proof, announced) = live_proof(
            name,
            status,
            &evidence,
            failure.as_deref(),
            soaking,
            self.live_announced_pass,
        );
        let timing_due = code.is_some() || (announced && !was_announced);
        let mut lines = match code {
            Some(1) => witnesses(false),
            _ if announced && !was_announced => witnesses(true),
            _ => Vec::new(),
        };
        if timing_due {
            if let Some(timing) = timing {
                let receipt = live_timing_record(name, timing);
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
            let terminal = match result {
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
            };
            self.quit(app);
            return terminal;
        }
        if self.live_name.is_some() {
            self.core.live_runner().clear();
        }
        let logout = self.clean_logout_live(app);
        self.quit(app);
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

/// One machine-readable `--live` proof line. PASS stays on stdout for
/// harness scrapers; FAIL stays on stderr and still exits 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProofLine {
    Stdout(String),
    Stderr(String),
}

impl ProofLine {
    pub(super) fn write(&self) {
        match self {
            Self::Stdout(line) => println!("{line}"),
            Self::Stderr(line) => eprintln!("{line}"),
        }
    }
}

fn live_timing_record(name: &str, timing: frontend_core::live::LiveTimingView) -> String {
    let millis = |duration: Duration| duration.as_millis().min(u128::from(u64::MAX)) as u64;
    let receipt = serde_json::json!({
        "setup_elapsed_ms": millis(timing.setup_elapsed()),
        "script_elapsed_ms": timing.script_elapsed().map(millis),
    });
    format!("LIVE_TIMING: script_{name} {receipt}")
}

pub(super) fn write_proof_lines(lines: &[ProofLine]) {
    for line in lines {
        line.write();
    }
}

/// Proof text and exit for one `--live` poll. `announced_pass` is the
/// caller's latch so a `BUDGET_S` soak does not reprint PASS.
fn live_proof(
    name: &str,
    status: Option<frontend_core::live::RunnerStatus>,
    evidence: &str,
    failure: Option<&str>,
    soaking: bool,
    announced_pass: bool,
) -> (Option<i32>, Vec<ProofLine>, bool) {
    match status {
        Some(frontend_core::live::RunnerStatus::Passed) => {
            let mut lines = Vec::new();
            let announced = if announced_pass {
                true
            } else {
                lines.push(ProofLine::Stdout(format!("PASS: live {name} {evidence}")));
                true
            };
            if soaking {
                (None, lines, announced)
            } else {
                (Some(0), lines, announced)
            }
        }
        Some(frontend_core::live::RunnerStatus::Failed) => {
            let message = failure.expect("failed runner exposes its failure reason");
            (
                Some(1),
                vec![
                    ProofLine::Stderr(format!("FAIL: live {name} {evidence}")),
                    ProofLine::Stderr(format!("FAIL: {message}")),
                ],
                announced_pass,
            )
        }
        _ => (None, Vec::new(), announced_pass),
    }
}
