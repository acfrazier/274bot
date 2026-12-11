//! Session lifecycle: opening, `new`, Play adoption, vault unlock, the front-end
//! seams that replace or close a Play, and the walk/global settings a Play is
//! installed with.

use std::sync::Arc;

use host_play::{InstancePermit, Play};
use vault::Vault;

use super::tutorial;
use super::CapacityKind;
use super::OperatorSession;
use super::{session_books, session_maps};
use crate::capacity::RenderPolicyLabel;

impl<Io> OperatorSession<Io> {
    /// A session that retains the product startup's exclusive root permit.
    pub fn open(permit: crate::launch::InstancePermit) -> Self {
        Self::new(permit.into_host())
    }
    pub fn new(instance: InstancePermit) -> Self {
        crate::log::global();
        let books = session_books();
        let maps = session_maps();
        Self {
            vault: None,
            vault_state: None,
            play: None,
            fleet: books.0,
            selected: None,
            slots: maps.0,
            removals: maps.1,
            deferred: maps.2,
            statuses: maps.14,
            polled: maps.15,
            transitions: maps.16,
            ingame_streams: maps.3,
            script_lines: maps.17,
            operations: books.1,
            writer: None,
            writes: maps.4,
            durable: maps.5,
            #[cfg(any(test, feature = "test-support"))]
            write_gate: Arc::default(),
            latest_write: maps.6,
            profile_edits: maps.7,
            native_edits: maps.9,
            preparations: maps.10,
            deliveries: maps.18,
            write_failures: maps.19,
            saves: books.2,
            script_settings_logs: maps.11,
            settings_writes: maps.20,
            script_assignment_writes: maps.21,
            starts: maps.8,
            settled_starts: maps.22,
            spawn_workers: true,
            #[cfg(any(test, feature = "test-support"))]
            bypass_asset_startup: false,
            views: books.3,
            start_places: maps.12,
            mem_relog: maps.13,
            public_worlds: None,
            op_changes: maps.23,
            op_line: String::new(),
            resources: books.4,
            frames: Arc::new(crate::frames::FrameShared::new()),
            #[cfg(feature = "live-harness")]
            live_runner: crate::live::RunnerHandle::default(),
            #[cfg(feature = "scenario-luau")]
            file_scenario: None,
            pause_script_on_manual_walk_abort: true,
            tutorial: books.5,
            walk_globals: books.6,
            walk_globals_store: None,
            local_state: None,
            preference_reader: None,
            preferences_adopted: false,
            preference_error: None,
            library_error: None,
            startup_error: None,
            shown_startup_error: None,
            initial_preference_failure: None,
            _instance: instance,
            capacity: None,
            capacity_kind: CapacityKind::Clear,
            surface_capacity_render: RenderPolicyLabel::OnlySelected,
            capacity_render: RenderPolicyLabel::OnlySelected,
            viewport_residency: crate::prefs::ViewportResidency::ActiveOnly,
            surface_viewport_residency: None,
            ephemeral_viewport_residency: false,
            capacity_due: None,
            capacity_generation: 0,
            profiles_generation: 0,
            profile_order: books.7,
            created_since_reconcile: maps.24,
            order_saved: false,
            durable_order: books.8,
            durable_order_doc: None,
            settings: books.9,
            core_version: None,
            models_version: None,
            session_log_wanted: None,
            session_sink_reported: false,
            quester_intent: None,
            order_reconciled_at: None,
            order_writes: maps.25,
            commands: books.10,
            focus_hint: None,
        }
    }
    #[cfg(feature = "live-harness")]
    pub fn live_runner(&self) -> &crate::live::RunnerHandle {
        &self.live_runner
    }
    /// Stage a generic file scenario for the next Play created by this
    /// session.
    #[cfg(feature = "scenario-luau")]
    pub fn stage_file_scenario(
        &mut self,
        run: crate::scenario_luau::FileRun,
    ) -> Result<(), String> {
        if self.play.is_some() || self.file_scenario.is_some() {
            return Err("a file scenario can only be staged once before Play starts".into());
        }
        self.file_scenario = Some(run);
        Ok(())
    }
    /// [`Self::start`] for front-end and integration test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn start_for_test(&mut self, vault: Vault, play: Play) {
        self.start(vault, play);
        self.adopt_fixture_state();
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn adopt_fixture_state(&mut self) {
        self.vault_state = self
            .vault
            .as_ref()
            .map(|vault| host_play::profile_vault::fixture_service(vault.path()));
    }
    /// Adopt an unlocked vault and its freshly built [`Play`]. No slot is
    /// spawned here.
    pub(crate) fn start(&mut self, vault: Vault, mut play: Play) {
        for profile in vault.profiles() {
            api::hostlog::register_secret(&profile.password);
        }
        if let Some(service) = self.local_state.as_ref() {
            play.adopt_local_state(Arc::clone(service));
        }
        play.set_pause_script_on_manual_walk_abort(self.pause_script_on_manual_walk_abort);
        play.set_walk_globals(self.walk_globals.to_host());
        if let Some(preferences) = self.walk_globals_store.as_ref() {
            play.set_walk_globals_store(preferences.clone());
        }
        play.set_vault_profile_names(vault.profiles().map(|p| p.username.as_str()));
        play.statuses_into(&mut self.statuses);
        self.public_worlds = play
            .server_profile()
            .and_then(|profile| profile.public_worlds())
            .cloned();
        self.play = Some(play);
        self.tutorial = tutorial::TutorialProbe::default();
        self.vault = Some(vault);
        self.vault_state = self.local_state.clone();
        self.profiles_generation = self.profiles_generation.wrapping_add(1);
        self.writer = None;
        self.reconcile_profile_order();
    }
    /// Start the play session `launch` describes, with `hook` as the front
    /// end's per-frame client work on every slot, and adopt it with `vault`.
    pub(crate) fn start_play(
        &mut self,
        vault: Vault,
        launch: crate::launch::PlayLaunch,
        hook: Arc<dyn crate::frames::FrameHook>,
    ) -> Result<(), String> {
        use crate::launch::LaunchParts;
        let (parts, auto_world, keep_world_state) = launch.into_parts();
        let map_members = parts.map_members();
        self.frames.set_keep_world_state(keep_world_state);
        let ops = crate::frames::ClientOps::new(
            host_play::player_here_tile,
            host_play::Host::publish_frontend_snapshot,
            host_play::step_walk_arm_follow,
            |client| client.gens.player,
        );
        #[cfg(feature = "live-harness")]
        let ops = ops.with_live_frame(crate::live::ScenarioFrame::new(
            self.live_runner.share(),
            scenario::ScenarioRunner::tick_with_hold,
            scenario::ScenarioRunner::companion_tick,
        ));
        let per_frame = crate::frames::slot_frame(Arc::clone(&self.frames), hook, ops);
        let mut play = match parts {
            LaunchParts::Validated(validated, mainland) => {
                host_play::run_prepared_template_and_state(
                    validated,
                    mainland,
                    self.local_state.clone(),
                    Vec::new(),
                    |_| (None, None),
                    per_frame,
                )?
            }
            LaunchParts::Template(template, mainland) => host_play::run_with_template_and_state(
                template,
                mainland,
                self.local_state.clone(),
                Vec::new(),
                |_| (None, None),
                per_frame,
            )?,
            LaunchParts::Direct(options) => {
                host_play::run_with_io(&options, Vec::new(), |_| (None, None), per_frame)
            }
        };
        #[cfg(feature = "scenario-luau")]
        if let Some(run) = self.file_scenario.take() {
            for profile in vault.profiles() {
                play.remember_profile(profile.clone());
            }
            play.attach_file_scenario(run)?;
        }
        if let Some(number) = auto_world {
            play.set_auto_world(number)?;
        }
        self.finish_start(vault, play, map_members);
        Ok(())
    }
    /// Bind the started play's world and nav paint, adopt it with `vault`,
    /// and hand it to the live runner when one is attached.
    fn finish_start(&mut self, vault: Vault, play: Play, map_members: bool) {
        self.frames.bind_world(play.world(), map_members);
        self.frames.bind_script_nav_paint(play.script_nav_paint());
        self.start(vault, play);
        #[cfg(feature = "live-harness")]
        {
            self.live_runner
                .install_play(self.play.as_ref().expect("started play is installed"));
        }
    }
    /// Open (or create) the vault at `path` with `typed`, join it with its saved
    /// rows, then start the play session `launch` describes. Nothing is listed or
    /// launched before the join succeeds.
    pub(crate) fn unlock_vault(
        &mut self,
        path: &std::path::Path,
        typed: &str,
        launch: crate::launch::PlayLaunch,
        hook: Arc<dyn crate::frames::FrameHook>,
        create: bool,
    ) -> Result<(), crate::launch::UnlockError> {
        use crate::launch::{UnlockError, UnlockStage};
        let service = self.local_state.clone().ok_or_else(|| {
            UnlockError::new(
                UnlockStage::Vault,
                "vault: the saved state is not open; the vault stays locked".into(),
            )
        })?;
        let target = host_play::profile_vault::VaultTarget::new(&launch.vault_server(), path)
            .map_err(UnlockError::from_vault)?;
        let vault = crate::launch::open_vault_typed(&service, &target, typed, create)?;
        self.start_play(vault, launch, hook)
            .map_err(|error| UnlockError::new(UnlockStage::Launch, error))
    }
    /// Project the persisted manual-movement pause setting onto the current
    /// Play and retain it for the next Play/session slot.
    pub(crate) fn set_pause_script_on_manual_walk_abort(&mut self, enabled: bool) {
        if self.pause_script_on_manual_walk_abort == enabled {
            return;
        }
        self.pause_script_on_manual_walk_abort = enabled;
        if let Some(play) = self.play.as_ref() {
            play.set_pause_script_on_manual_walk_abort(enabled);
        }
    }
    /// Publish grants before or after Play installation.
    pub(crate) fn set_walk_globals(&mut self, globals: crate::walk_permissions::WalkGlobals) {
        self.walk_globals = globals;
        if let Some(play) = self.play.as_ref() {
            play.set_walk_globals(globals.to_host());
        }
    }
    /// Interactive frontends share the durable preferences even after
    /// Continue anyway: every admission reads the globals from them.
    pub(crate) fn set_walk_globals_store(&mut self, preferences: crate::prefs::UiPreferences) {
        let preferences = preferences.inner().clone();
        if let Some(play) = self.play.as_mut() {
            play.set_walk_globals_store(preferences.clone());
        }
        self.walk_globals_store = Some(preferences);
    }
    /// Drop the play (joins its workers). Final teardown only.
    pub(crate) fn close_play(&mut self) {
        self.deferred.clear();
        self.mem_relog.clear();
        self.public_worlds = None;
        self.play = None;
        self.tutorial = tutorial::TutorialProbe::default();
    }
    /// Offer `numbers` as this server's public worlds (a direct test play
    /// has none).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_public_worlds_for_test(&mut self, numbers: &[u16]) {
        self.public_worlds = Some(Arc::new(host_play::public_worlds::PublicWorlds {
            schema_version: 1,
            worlds: numbers
                .iter()
                .map(|&number| host_play::public_worlds::PublicWorld {
                    number,
                    host: format!("w{number}.test"),
                    port: 443,
                    node_id: i32::from(number) + 9,
                })
                .collect(),
        }));
    }
    /// Whether a play session is running.
    pub fn has_play(&self) -> bool {
        self.play.is_some()
    }
    /// The reasons `name`'s slot refused queued target actions and scene
    /// walks since the last call, oldest first (clears them).
    pub fn take_wire_refusals(&self, name: &str) -> Vec<String> {
        self.play
            .as_ref()
            .map(|play| play.take_wire_refusals(name))
            .unwrap_or_default()
    }

    /// Start pure-Rust neural combat on `account`'s live slot.
    #[cfg(feature = "neural-combat")]
    pub fn start_neural_combat_slot(
        &self,
        account: &str,
        config: host_play::neural_combat::NeuralCombatConfig,
    ) -> Result<(), String> {
        let Some(play) = self.play.as_ref() else {
            return Err("no active Play session".to_owned());
        };
        play.start_neural_combat_slot(account, config)
            .map_err(|err| err.to_string())
    }

    /// Stop `account`'s active pure-Rust neural combat session.
    #[cfg(feature = "neural-combat")]
    pub fn stop_neural_combat_slot(
        &self,
        account: &str,
    ) -> Option<host_play::neural_combat::NeuralCombatStopReason> {
        self.play
            .as_ref()
            .and_then(|play| play.stop_neural_combat_slot(account))
    }

    /// Read `account`'s current neural combat slot status.
    #[cfg(feature = "neural-combat")]
    pub fn neural_combat_slot_status(
        &self,
        account: &str,
    ) -> Option<host_play::neural_combat::NeuralCombatSlotStatus> {
        self.play
            .as_ref()
            .and_then(|play| play.neural_combat_slot_status(account))
    }
}
