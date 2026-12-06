//! The owned scenario adapter: resolution, fixture modes and offline prep.
use std::path::PathBuf;

use serde_json::{Map, Value};

use super::{
    CombatLogout, FixtureIdentity, FixtureMode, FleetStart, Scenario, ScenarioNav, ScenarioView,
};

impl CombatLogout {
    pub fn new(snapshot: &api::snapshot::GameSnapshot, deadline: std::time::Instant) -> Self {
        Self(scenario::teardown::CombatLogout::new(snapshot, deadline))
    }

    pub fn allows_retry(
        &mut self,
        snapshot: &api::snapshot::GameSnapshot,
        now: std::time::Instant,
    ) -> bool {
        self.0.allows_retry(snapshot, now)
    }

    pub fn send_escape<D: api::interact::Driver>(
        &mut self,
        driver: &mut D,
        now: std::time::Instant,
    ) -> Result<bool, String> {
        self.0.send_escape(driver, now)
    }
}

impl Scenario {
    /// Resolve a registered scenario by name.
    pub fn get(name: &str) -> Option<Self> {
        scenario::get(name).map(|scenario| Self(Box::new(scenario)))
    }

    /// Resolve a scenario without converting unknown-name errors to absence.
    pub fn try_get(name: &str) -> Result<Option<Self>, String> {
        let resolved = scenario::try_get(name)?;
        Ok(resolved.map(|scenario| Self(Box::new(scenario))))
    }

    /// Whether `name` identifies a registered scenario.
    pub fn is_registered(name: &str) -> bool {
        scenario::is_registered(name)
    }
    /// Whether `name` resolves to a Rust table scenario.
    pub fn is_table_registered(name: &str) -> bool {
        scenario::is_table_registered(name)
    }

    #[cfg(feature = "js")]
    /// Create the external-loader prerequisite scenario.
    pub fn external_loader_fixture() -> Self {
        use api::interact::cheat;
        use host_play::external_loader::{BONES_COUNT, LIVE_SCENARIO, PREP_DEADLINE, PREREQ_SHOT};
        use scenario::{
            Proof, Scenario as AdapterScenario, ScenarioSettings, Seed, Step, StepKind, Wait,
        };

        Self(Box::new(AdapterScenario {
            name: LIVE_SCENARIO,
            seed: Seed {
                profiles: vec![("test", "test")],
                mainland: true,
            },
            steps: vec![
                Step {
                    name: "prepare twenty-five carried bones",
                    kind: StepKind::Perform {
                        send: Box::new(|client, _| {
                            cheat(client, scenario::tutorial::TUTORIAL_SETVAR);
                            cheat(client, scenario::tutorial::TUTORIAL_GETVAR);
                            cheat(client, "give bones 25");
                            true
                        }),
                    },
                    wait: Wait {
                        arm: Proof::Chat {
                            needle: scenario::tutorial::TUTORIAL_CHAT_NEEDLE,
                        },
                        budget_ticks: 200,
                    },
                },
                Step {
                    name: "relog so the inv tab binds",
                    kind: StepKind::Relog,
                    wait: Wait {
                        arm: Proof::SideTabAvailable { index: 3 },
                        budget_ticks: 600,
                    },
                },
                Step {
                    name: "reseed tutorial after relog and verify fresh value",
                    kind: StepKind::Repeat {
                        send: Box::new(|client, _| {
                            cheat(client, scenario::tutorial::TUTORIAL_SETVAR);
                            cheat(client, scenario::tutorial::TUTORIAL_GETVAR);
                            true
                        }),
                    },
                    wait: Wait {
                        arm: Proof::FreshTutorial,
                        budget_ticks: 200,
                    },
                },
            ],
            proof: Proof::Item {
                name: "Bones",
                count: BONES_COUNT,
            },
            companions: vec![],
            settings: ScenarioSettings {
                full_rate: true,
                require_mainland_base: true,
                deadline: PREP_DEADLINE,
                start_script: None,
                terminal_shot: Some(PREREQ_SHOT),
                // External-loader cells run at the engine's default tick and
                // request no world-wide `::speed` change.
                nav: scenario::ScenarioNav::default(),
                ..Default::default()
            },
        }))
    }

    /// Read the scalar scenario data needed by a front end.
    pub fn view(&self) -> ScenarioView<'_> {
        let scenario = &self.0;
        let settings = &scenario.settings;
        ScenarioView {
            name: scenario.name,
            profile_count: scenario.seed.profiles.len(),
            seed_profiles: &scenario.seed.profiles,
            mainland: scenario.seed.mainland,
            renderer: settings.renderer,
            only_render_selected: settings.only_render_selected,
            capture: settings.capture,
            full_rate: settings.full_rate,
            deadline: settings.deadline,
            terminal_shot: settings.terminal_shot,
            start_script: settings.start_script,
            start_file: settings.start_file,
            fleet_start: settings.fleet_start.map(|fleet| match fleet {
                scenario::FleetStart::ClueDuel => FleetStart::ClueDuel,
                scenario::FleetStart::JiveKq => FleetStart::JiveKq,
            }),
            wait_script_stop: settings.wait_script_stop,
            inject_companion_as: settings.inject_companion_as,
            companion_count: scenario.companions.len(),
            has_start_script_step: scenario
                .steps
                .iter()
                .any(|step| matches!(step.kind, scenario::StepKind::StartScript)),
            guardian_fight: settings.guardian_fight,
            nav: ScenarioNav::from(&settings.nav),
        }
    }

    /// Copy fixture loadouts into API-owned values.
    pub fn fixture_loadouts(&self) -> Vec<api::loadout::Loadout> {
        self.0
            .settings
            .fixture_loadouts
            .unwrap_or(&[])
            .iter()
            .map(fixture_row_loadout)
            .collect()
    }

    /// Build the scenario's final injected settings bag.
    pub fn settings_inject(&self) -> Option<Map<String, Value>> {
        scenario::settings_inject_map(self.0.settings.script_settings_inject)
    }

    /// Take dynamic scenario overrides so they can be merged once at Start.
    pub fn take_settings_overrides(&mut self) -> Option<Map<String, Value>> {
        self.0.settings.script_settings_overrides.take()
    }

    /// Scenario-owned card names required before a fleet Start.
    pub fn fleet_cards(&self, names: &[String]) -> Result<Vec<&'static str>, String> {
        let Some(fleet) = self.0.settings.fleet_start else {
            return Ok(Vec::new());
        };
        let Some(members) = fleet.members(names) else {
            return Ok(Vec::new());
        };
        Ok(members.into_iter().map(|member| member.card).collect())
    }

    /// Copy the scenario's loadout and settings for fixture code.
    pub fn fixture_mode(self, mode: FixtureMode) -> Result<Self, String> {
        let adapter_mode = match mode {
            FixtureMode::Default => scenario::FixtureMode::Default,
            FixtureMode::Prepare => scenario::FixtureMode::Prepare,
            FixtureMode::RunPrepared => scenario::FixtureMode::RunPrepared,
        };
        scenario::apply_fixture_mode(*self.0, adapter_mode).map(|scenario| Self(Box::new(scenario)))
    }

    /// Whether the prepared scenario still contains setup cheats.
    pub fn run_prepared_has_setup_cheats(&self) -> bool {
        scenario::run_prepared_has_setup_cheats(&self.0)
    }

    /// Return the registered fixture preset, if one exists for this scenario.
    pub fn fixture_preset(&self) -> Result<&'static str, String> {
        scenario::fixture_preset_for(self.0.name)
    }

    /// Resolve the default identity receipt path.
    pub fn default_fixture_path(&self) -> PathBuf {
        scenario::default_fixture_path(self.0.name)
    }

    /// Resolve the default server save directory.
    pub fn default_fixture_sav_dir(&self) -> PathBuf {
        scenario::default_fixture_sav_dir(self.0.name)
    }

    /// Prepare a server-native fixture and return its durable identity.
    pub fn prepare_offline_fixture(
        &self,
        server_root: PathBuf,
        identity_path: PathBuf,
        sav_dir: PathBuf,
        usernames: Vec<String>,
        passwords: Vec<String>,
        vault_passphrase: String,
    ) -> Result<FixtureIdentity, String> {
        let fixture_preset = self.fixture_preset()?;
        let identity = scenario::prepare_offline_fixture(scenario::OfflinePrepareOpts {
            scenario: self.0.name.to_string(),
            fixture_preset: fixture_preset.to_string(),
            profile: "main".into(),
            server_root,
            identity_path,
            sav_dir,
            usernames,
            passwords,
            vault_passphrase,
            overwrite: true,
        })?;
        Ok(FixtureIdentity(Box::new(identity)))
    }
}

/// One fixture loadout row as an API-owned value.
fn fixture_row_loadout(row: &scenario::FixtureLoadout) -> api::loadout::Loadout {
    row.carry.iter().fold(
        api::loadout::Loadout::new(row.name),
        |loadout, &(item, quantity)| loadout.with_carry(item, quantity),
    )
}

#[cfg(feature = "test-support")]
impl From<scenario::Scenario> for Scenario {
    fn from(scenario: scenario::Scenario) -> Self {
        Self(Box::new(scenario))
    }
}

/// Resolve the default durable fixture identity path for a scenario name.
pub fn default_fixture_path(name: &str) -> PathBuf {
    scenario::default_fixture_path(name)
}

impl FixtureIdentity {
    /// Read an identity receipt from disk.
    pub fn read_from(path: &std::path::Path) -> Result<Self, String> {
        scenario::FixtureIdentity::read_from(path).map(|identity| Self(Box::new(identity)))
    }

    /// Validate that this receipt belongs to the requested run.
    pub fn validate_for(&self, name: &str, profile_count: usize) -> Result<(), String> {
        self.0.validate_for(name, profile_count)
    }

    /// Install its saves into the selected engine players directory.
    pub fn install_into_players_dir(
        &self,
        path: &std::path::Path,
        overwrite: bool,
    ) -> Result<Vec<PathBuf>, String> {
        self.0.install_into_players_dir(path, overwrite)
    }

    pub fn scenario_name(&self) -> &str {
        &self.0.scenario
    }

    pub fn accounts(&self) -> Vec<(String, String, String, u64)> {
        self.0
            .accounts
            .iter()
            .map(|account| {
                (
                    account.username.clone(),
                    account.sav_path.clone(),
                    account.sav_sha256.clone(),
                    account.sav_bytes,
                )
            })
            .collect()
    }
}
