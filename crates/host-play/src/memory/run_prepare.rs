use super::*;
use std::path::Path;

/// The prepare-time choices read from the environment, validated once.
struct PrepareChoices {
    render_policy: RenderPolicy,
    raster_plan: Option<Vec<vault::RasterMode>>,
    single_renderer: bool,
    sustain: bool,
    requested_scenario: String,
    luau_arm: Option<LuauGathererArm>,
    q4_frame_arm: Option<Q4FrameArm>,
    q4_frame_cell: Option<Q4FrameCell>,
}

impl PrepareChoices {
    fn read(config: &Config, frontend: &'static str) -> Result<Self, String> {
        // Fail closed on panel-only / conflicting flags before minting vaults.
        let render_policy = parse_render_policy(frontend)?;
        let raster_plan = match std::env::var("BOT_MEMORY_RASTER_PLAN") {
            Ok(value) => Some(parse_raster_plan(&value, config.n)?),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err("BOT_MEMORY_RASTER_PLAN must be valid UTF-8".into());
            }
        };
        let single_renderer = std::env::var("BOT_MEMORY_SINGLE_RENDERER").as_deref() == Ok("1");
        let sustain = std::env::var("BOT_MEMORY_SUSTAIN").as_deref() == Ok("1");
        let requested_scenario =
            std::env::var("BOT_MEMORY_SCENARIO").unwrap_or_else(|_| "thiever".to_string());
        let luau_arm = LuauGathererArm::parse(&requested_scenario);
        let requested_scenario = match luau_arm {
            Some(arm) => {
                arm.check(config.workload, config.n)?;
                LuauGathererArm::BASE_SCENARIO.to_string()
            }
            None => requested_scenario,
        };
        let q4_frame_arm = Q4FrameArm::from_env(&requested_scenario, config.workload)?;
        let q4_frame_cell = if let Some(arm) = q4_frame_arm {
            Some(Q4FrameCell::from_env(arm)?)
        } else if std::env::var_os("BOT_MEMORY_Q4_CELL").is_some() {
            return Err("BOT_MEMORY_Q4_CELL requires accountleveler_listener_probe".into());
        } else {
            None
        };
        if sustain
            && (!matches!(config.workload, Workload::Active | Workload::Lifecycle)
                || requested_scenario != "thiever")
        {
            return Err("BOT_MEMORY_SUSTAIN=1 requires the active thiever scenario".into());
        }
        if requested_scenario == "gatherer"
            && config.workload == Workload::Lifecycle
            && config.n != crate::memory_diagnostics::GATHERER_RESTART_MEASURED_N
        {
            return Err(format!(
                "restart_bound_unmeasured:n={}:measured_n={}",
                config.n,
                crate::memory_diagnostics::GATHERER_RESTART_MEASURED_N
            ));
        }
        Ok(Self {
            render_policy,
            raster_plan,
            single_renderer,
            sustain,
            requested_scenario,
            luau_arm,
            q4_frame_arm,
            q4_frame_cell,
        })
    }
}

/// The sample, qualification and optional diagnostic output files.
struct SampleOutputs {
    path: PathBuf,
    output: BufWriter<std::fs::File>,
    qualification_output: std::fs::File,
    diagnostic_output: Option<std::fs::File>,
}

impl SampleOutputs {
    fn open(dir: &Path, diagnostics: bool) -> Result<Self, String> {
        let output_path = std::env::var_os("BOT_MEMORY_OUTPUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join("samples.jsonl"));
        let output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output_path)
            .map_err(|e| format!("{}: {e}", output_path.display()))?;
        // JSON's Display writes individual tokens. Coalesce those writes,
        // especially when the samples file lives on a VM's shared volume.
        let output = BufWriter::new(output);
        let qualification_output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output_path.with_extension("qualification.jsonl"))
            .map_err(|e| e.to_string())?;
        let diagnostic_output = if diagnostics {
            Some(
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(output_path.with_extension("diagnostics.jsonl"))
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        Ok(Self {
            path: output_path,
            output,
            qualification_output,
            diagnostic_output,
        })
    }
}

impl Run {
    /// Mint ephemeral accounts, a throwaway vault and an optional benchmark
    /// card, then install seed runners via [`SeedNav::LoadDefault`]. Prefer
    /// [`prepare_with_seed_nav`] from panel/TUI so seeds share `Play::world`.
    /// Idle modes need no card; active catalog cards require RS2B0T.
    pub fn prepare(config: Config, frontend: &'static str) -> Result<Self, String> {
        Self::prepare_with_seed_nav(config, frontend, SeedNav::LoadDefault)
    }

    /// Like [`prepare`], but seed runners take navigation from `seed_nav`
    /// instead of always decoding a second pack copy.
    pub fn prepare_with_seed_nav(
        config: Config,
        frontend: &'static str,
        seed_nav: SeedNav,
    ) -> Result<Self, String> {
        let run = Self::prepare_unseeded(config, frontend)?;
        run.bind_seed_nav(seed_nav)?;
        Ok(run)
    }

    /// Vault, names, card and sample outputs, with **no** seed runners yet:
    /// frontends start `Play`, then [`bind_seed_nav`] before spawning slots.
    pub fn prepare_unseeded(config: Config, frontend: &'static str) -> Result<Self, String> {
        Self::prepare_unseeded_inner(config, frontend, None)
    }

    /// Prepare against the frontend's process-local state root and resolved
    /// server binding, so the opened benchmark vault joins these profile rows.
    pub fn prepare_unseeded_with_state(
        config: Config,
        frontend: &'static str,
        local_state: Arc<crate::local_state::LocalStateService>,
        server: &str,
    ) -> Result<Self, String> {
        Self::prepare_unseeded_inner(config, frontend, Some((local_state, server.to_string())))
    }

    fn prepare_unseeded_inner(
        config: Config,
        frontend: &'static str,
        state: Option<(Arc<crate::local_state::LocalStateService>, String)>,
    ) -> Result<Self, String> {
        // A frontend `main` marks the epoch first; this only guarantees the
        // epoch predates this run's own timer for any other caller.
        mark_process_start();
        clear_frame_delivery();
        let choices = PrepareChoices::read(&config, frontend)?;
        client::profiling::enable();
        let names = crate::mint_live_names(config.n);
        let diagnostics = start_diagnostics(&names);
        let pass = crate::live_vault_passphrase();
        let dir = benchmark_dir(&names)?;
        let path = dir.join("vault");
        let mut profile_store = open_profile_store(&dir, &path, state, &pass)?;
        profile_store.commit(&mint_profile_changes(&names, &choices))?;
        // Seeds install after Play exists (or via prepare's LoadDefault path).
        *SEEDS.lock().expect("SEEDS mutex poisoned") = Some(HashMap::new());

        let scenario_name = run_scenario_name(&config, &choices);
        let card = benchmark_card(&config, &choices, scenario_name.as_deref(), &dir)?;
        let outputs = SampleOutputs::open(&dir, diagnostics)?;
        announce_run(frontend, &config, &outputs.path);
        let ready_latch = crate::memory_slots::ReadyLatch::new(&names);
        let gameplay_phases =
            install_gameplay_phases(&config, &names, scenario_name.as_deref(), choices.sustain);
        if choices.q4_frame_arm.is_some() {
            configure_frame_delivery(&names);
        }
        Ok(Self {
            config,
            names,
            vault: path,
            pass,
            frontend,
            started: Instant::now(),
            all_ready_since: None,
            all_ingame: None,
            qualification_complete: None,
            observing: None,
            last_sample: None,
            lifecycle_cycle: 0,
            stopped: false,
            teardown: None,
            card,
            scenario_name,
            luau_arm: choices.luau_arm,
            q4_frame_arm: choices.q4_frame_arm,
            q4_frame_cell: choices.q4_frame_cell,
            q4_bank_rows: None,
            q4_pause_started_at: None,
            q4_pause_request_at: None,
            q4_pause_resume_requested_at: None,
            q4_pause_counts: None,
            q4_resume_counts: None,
            q4_stop_counts: None,
            q4_stop_requested_at: None,
            q4_lifecycle_events: Vec::with_capacity(2),
            output: outputs.output,
            diagnostics,
            diagnostic_output: outputs.diagnostic_output,
            qualification_output: outputs.qualification_output,
            single_renderer: choices.single_renderer,
            render_policy: choices.render_policy,
            raster_plan: choices.raster_plan,
            ready_latch,
            game_data: None,
            #[cfg(feature = "memory-profile")]
            work_eat_threshold_capture: None,
            gameplay_phases,
        })
    }

    /// Install the selected scenario's seed runners for non-idle workloads.
    /// [`SeedNav::FromPlay`] clones the Play-owned Arc (or keeps `None` when the
    /// pack failed); unseeded idle leaves the map empty. Call before spawning
    /// slots so `client_frame` sees them.
    pub fn bind_seed_nav(&self, seed_nav: SeedNav) -> Result<(), String> {
        if self.config.workload == Workload::Idle {
            *SEEDS.lock().expect("SEEDS mutex poisoned") = Some(HashMap::new());
            return Ok(());
        }
        let source = seed_source(seed_nav);
        let mut seeds = HashMap::new();
        let duel_gate = (self.scenario_name.as_deref() == Some("duel_arena"))
            .then(|| DuelPairGate::new(self.config.n));
        self.configure_gatherer_seed_fleet(source.world.clone());
        for (slot, name) in self.names.iter().enumerate() {
            let seed = self.slot_seed(slot, name, &source, duel_gate.as_ref())?;
            seeds.insert(name.clone(), Arc::new(Mutex::new(seed)));
        }
        *SEEDS.lock().expect("SEEDS mutex poisoned") = Some(seeds);
        Ok(())
    }

    /// One seed runner for a slot: its qualified scenario, navigation and duel slot.
    fn slot_seed(
        &self,
        slot: usize,
        name: &str,
        source: &SeedSource,
        duel_gate: Option<&Arc<DuelPairGate>>,
    ) -> Result<Seed, String> {
        let scenario = self.slot_scenario(slot, duel_gate)?;
        let mut seed = seed_runner(scenario, name, source.world.clone(), source.map_members);
        seed.duel = duel_gate.map(|gate| DuelSlot {
            gate: Arc::clone(gate),
            slot,
        });
        if let Some(names) = &source.obj_names {
            seed.runner.set_obj_names(Arc::clone(names));
        }
        Ok(seed)
    }

    /// Reset the gatherer diagnostics, and arm them when this is a gatherer fleet.
    fn configure_gatherer_seed_fleet(&self, seed_world: Option<Arc<nav_planner::world::NavWorld>>) {
        let gatherer_fleet = self.config.n > 1 && self.scenario_name.as_deref() == Some("gatherer");
        crate::memory_diagnostics::clear_gatherer_fleet();
        if gatherer_fleet {
            crate::memory_diagnostics::configure_gatherer_fleet(
                &self.names,
                GATHERER_FLEET_BUDGET_TICKS,
                12,
                seed_world,
            );
        }
    }

    /// The qualified scenario one seed slot runs.
    fn slot_scenario(
        &self,
        slot: usize,
        duel_gate: Option<&Arc<DuelPairGate>>,
    ) -> Result<scenario::Scenario, String> {
        let mut scenario = if self.q4_frame_arm.is_some() {
            q4_accountleveler_probe_scenario()
        } else if self.config.workload == Workload::SeededIdle {
            seeded_idle_scenario()
        } else if self.scenario_name.as_deref() == Some("thiever")
            && std::env::var("BOT_MEMORY_SUSTAIN").as_deref() == Ok("1")
        {
            scenario::thiever_sustained_scenario()
        } else {
            let scenario_name = self
                .scenario_name
                .as_deref()
                .ok_or("active benchmark is missing its scenario")?;
            scenario::get(scenario_name)
                .ok_or_else(|| format!("missing benchmark scenario {scenario_name}"))?
        };
        widen_fleet_post_start_waits(&mut scenario, self.config.n);
        qualify_contentious_moss_fleet(&mut scenario, self.config.n)?;
        qualify_gatherer_fleet(&mut scenario, self.config.n)?;
        qualify_duel_arena_fleet(&mut scenario, self.config.n, slot, duel_gate)?;
        scenario.settings.terminal_shot = None;
        Ok(scenario)
    }
}

/// Open the profile vault under `path` and join it to the process state.
fn open_profile_store(
    dir: &Path,
    path: &Path,
    state: Option<(Arc<crate::local_state::LocalStateService>, String)>,
    pass: &str,
) -> Result<crate::profile_vault::ProfileStore, String> {
    let (local_state, server) = state.unwrap_or_else(|| {
        (
            crate::local_state::LocalStateService::open_process(
                crate::local_state::StateRoot::new(dir.join("state")),
            ),
            "memory-profile".to_string(),
        )
    });
    let target =
        crate::profile_vault::VaultTarget::new(&server, path).map_err(|error| error.to_string())?;
    let vault = crate::profile_vault::create(&local_state, &target, pass)
        .map_err(|error| error.to_string())?;
    Ok(crate::profile_vault::ProfileStore::joined(
        vault.store(),
        local_state,
    ))
}

/// One upserted profile per slot, with the render and raster settings the
/// chosen policy and plan require.
fn mint_profile_changes(names: &[String], choices: &PrepareChoices) -> Vec<vault::VaultChange> {
    use vault::{Profile, ProfileSettings, VaultChange};

    let mut changes = Vec::with_capacity(names.len());
    for (i, name) in names.iter().enumerate() {
        let mut settings = ProfileSettings {
            auto_login: true,
            ..ProfileSettings::default()
        };
        match choices.render_policy {
            RenderPolicy::Stress50 => {
                settings.lowmem = true;
                settings.raster = if i == 0 {
                    vault::RasterMode::Gpu
                } else {
                    vault::RasterMode::Off
                };
            }
            RenderPolicy::Stress50Full => {
                settings.lowmem = true;
                settings.raster = vault::RasterMode::Gpu;
            }
            _ => {}
        }
        if let Some(plan) = &choices.raster_plan {
            settings.raster = plan[i];
        }
        changes.push(VaultChange::Upsert(Profile {
            username: name.clone(),
            password: name.clone().into(),
            uid: 274_900_000 + i as i32,
            settings,
        }));
    }
    changes
}

/// The benchmark card for the run's scenario, if it has one.
fn benchmark_card(
    config: &Config,
    choices: &PrepareChoices,
    scenario_name: Option<&str>,
    dir: &Path,
) -> Result<Option<ScriptCard>, String> {
    let Some(scenario_name) = scenario_name else {
        return Ok(None);
    };
    if scenario_name == "accountleveler_listener_probe" {
        return Ok(Some(q4_accountleveler_probe_card(
            choices
                .q4_frame_arm
                .ok_or("accountleveler_listener_probe requires a Q4 listener arm")?,
            choices
                .q4_frame_cell
                .ok_or("accountleveler_listener_probe requires a Q4 cell")?,
        )?));
    }
    let benchmark = scenario::get(scenario_name)
        .ok_or_else(|| format!("unknown BOT_MEMORY_SCENARIO {scenario_name}"))?;
    let card_name = benchmark
        .settings
        .start_script
        .ok_or_else(|| format!("BOT_MEMORY_SCENARIO {scenario_name} has no catalog script"))?;
    let inject = scenario::settings_inject_map(benchmark.settings.script_settings_inject);
    if scenario_name == "gatherer" && config.n > 1 {
        return Ok(Some(ScriptCard {
            catalog: None,
            bag: Arc::new(script::settings_store::merge_bag(
                (script::gatherer::CARD.schema)(),
                &serde_json::Map::new(),
                inject.as_ref(),
            )),
            loadouts: Arc::from(Vec::<api::loadout::Loadout>::new()),
        }));
    }
    catalog_card(dir, card_name, inject, &benchmark.settings)
}

/// The catalog card for a benchmark, loaded through RS2B0T.
fn catalog_card(
    dir: &Path,
    card_name: &str,
    inject: Option<serde_json::Map<String, serde_json::Value>>,
    settings: &scenario::ScenarioSettings,
) -> Result<Option<ScriptCard>, String> {
    let root = script::rs2b0t_env().ok_or("RS2B0T is required for the active memory benchmark")?;
    let local_state = crate::local_state::LocalStateService::open_process(
        crate::local_state::StateRoot::new(dir.join("state")),
    );
    let mut library = script_js::JsLibrary::with_cache(
        local_state.catalogue_references(),
        dir.join("script-cache"),
    );
    library.register_rs2b0t(&root)?;
    library.ensure_js(script::ScriptSource::Catalog, card_name)?;
    let card = library
        .get(script::ScriptSource::Catalog, card_name)
        .cloned()
        .ok_or_else(|| format!("missing catalog card {card_name}"))?;
    let bag = script::settings_store::merge_bag(
        &card.settings_schema,
        &serde_json::Map::new(),
        inject.as_ref(),
    );
    let siblings = script_js::resolve_sibling_modules(
        &card.path,
        &card.origin,
        library.cache(),
        script_js::CacheMeta {
            kind: card.kind,
            source: card.source,
            shape: None,
        },
    )?;
    Ok(Some(ScriptCard {
        catalog: Some(crate::script_runtime::js_start_card(
            card.name.clone(),
            card.js,
            card.checked,
            siblings,
        )),
        bag: Arc::new(bag),
        loadouts: scenario_loadouts(settings),
    }))
}

/// The navigation a seed runner reads: the world, item names, and whether
/// map members are included.
struct SeedSource {
    world: Option<Arc<nav_planner::world::NavWorld>>,
    obj_names: Option<Arc<api::obj_names::ObjNames>>,
    map_members: bool,
}

fn seed_source(seed_nav: SeedNav) -> SeedSource {
    match seed_nav {
        SeedNav::LoadDefault => SeedSource {
            world: nav_planner::world::NavWorld::load_pack(&scenario::default_pack_path())
                .ok()
                .map(Arc::new),
            obj_names: None,
            map_members: false,
        },
        SeedNav::FromPlay {
            world,
            obj_names,
            map_members,
        } => SeedSource {
            world,
            obj_names,
            map_members,
        },
    }
}

/// Whether `BOT_MEMORY_DIAGNOSTICS=1` asks for the diagnostic sidecar; when it
/// does, the gatherer diagnostics are enabled for these slots.
fn start_diagnostics(names: &[String]) -> bool {
    let diagnostics = std::env::var("BOT_MEMORY_DIAGNOSTICS").as_deref() == Ok("1");
    if diagnostics {
        crate::memory_diagnostics::enable(names);
    }
    diagnostics
}

/// The per-run directory holding the vault, state, cache and sample files.
fn benchmark_dir(names: &[String]) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("274bot-memory-{}", names[0]));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// The scenario a run measures, or `None` for the seeded and unseeded idle workloads.
fn run_scenario_name(config: &Config, choices: &PrepareChoices) -> Option<String> {
    if matches!(config.workload, Workload::Idle | Workload::SeededIdle) {
        None
    } else {
        Some(choices.requested_scenario.clone())
    }
}

/// Build the gameplay phase clock for this run and publish it for the frontends.
fn install_gameplay_phases(
    config: &Config,
    names: &[String],
    scenario_name: Option<&str>,
    sustain: bool,
) -> Arc<Mutex<GameplayPhases>> {
    let phase_rule = PhaseRule::select(config.workload, scenario_name, sustain);
    let gameplay_phases = Arc::new(Mutex::new(GameplayPhases {
        rule: phase_rule,
        food_item_id: phase_food_item_id(phase_rule, scenario_name),
        slots: names
            .iter()
            .map(|name| (name.clone(), PhaseObservation::default()))
            .collect(),
    }));
    *GAMEPLAY_PHASES
        .lock()
        .expect("GAMEPLAY_PHASES mutex poisoned") = Some(Arc::clone(&gameplay_phases));
    gameplay_phases
}

/// Name the run on stderr: frontend, slot count, workload and sample file.
fn announce_run(frontend: &str, config: &Config, output_path: &Path) {
    eprintln!(
        "memory benchmark {frontend}: {} slots {}; {}",
        config.n,
        config.workload.as_str(),
        output_path.display()
    );
}
