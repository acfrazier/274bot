//! TUI session construction and the command/submission plumbing.

use super::*;
use frontend_core::command::{MapCommand, VaultCommand};

use frontend_core::load_map_bake_choice;
use frontend_core::scripts::LoadoutForm;

impl TuiSession {
    pub(super) fn with_local_state(
        launcher: frontend_core::launch::ProfileLauncher,
        service: Arc<frontend_core::launch::LocalStateService>,
    ) -> Self {
        #[cfg(test)]
        frontend_core::test_support::IsolatedStores::ensure_thread();
        let mut core = OperatorSession::open();
        core.bind_local_state(Arc::clone(&service));
        Self::with_core(launcher, core, service)
    }

    /// Build the session over an already-opened core and bound service. The
    /// operator preferences become the session's; the app reads its
    /// walk-permission view itself when it binds them. This front end draws
    /// no game image, so the capacity warning says so.
    pub(super) fn with_core(
        mut launcher: frontend_core::launch::ProfileLauncher,
        mut core: OperatorSession<()>,
        service: Arc<frontend_core::launch::LocalStateService>,
    ) -> Self {
        #[cfg(test)]
        let _quester_paths_test_guard = seam::lock_quester_paths_test_state();
        launcher.bind_local_state(service);
        let (scripts, restore_error) = frontend_core::Scripts::open_default(&core);
        if let Some(error) = restore_error {
            core.report_library_error(error);
        }
        let loadouts = LoadoutForm::operator_of(&core);
        let preferences = core
            .preferences()
            .expect("the session's local state was bound just now");
        core.adopt_operator_preferences();
        core.declare_headless_render();
        let background_ack = frontend_core::resources::background_bots_acked(&preferences);
        Self {
            #[cfg(feature = "memory-profile")]
            memory: None,
            core,
            auto_world: None,
            error: None,
            error_expiry: frontend_core::ErrorExpiry::default(),
            names: Vec::new(),
            mainland: false,
            launcher,
            map_desk: MapDesk::new(load_map_bake_choice(&preferences)),
            map_catalogue_named: false,
            map_catalogue_unavailable: false,
            map_catalogue_failed_inputs: None,
            map_catalogue_probe: None,
            last_focused: None,
            focus_scratch: String::new(),
            walk_reset: false,
            #[cfg(feature = "live-harness")]
            live_name: None,
            #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
            file_run: None,
            #[cfg(feature = "live-harness")]
            live_logout: None,
            #[cfg(feature = "live-harness")]
            live_duel_arena_teardown: false,
            #[cfg(feature = "live-harness")]
            live_duel_receipt: None,
            #[cfg(feature = "live-harness")]
            live_catalog_core: false,
            #[cfg(feature = "live-harness")]
            live_pair_core: false,
            #[cfg(feature = "live-harness")]
            live_core_deadline: None,
            #[cfg(feature = "live-harness")]
            live_soak_until: None,
            #[cfg(feature = "live-harness")]
            live_announced_pass: false,
            #[cfg(feature = "live-harness")]
            live_stop_wait_started: None,
            #[cfg(feature = "live-harness")]
            script_sel: None,
            scripts,
            #[cfg(feature = "js")]
            rs2b0t_catalog_open: false,
            #[cfg(feature = "js")]
            rs2b0t_catalog_dir: Self::default_catalog_browse_dir(),
            #[cfg(feature = "js")]
            profile_import: frontend_core::rs2b0t_import::ProfileImport::new(),
            #[cfg(feature = "js")]
            profile_import_preview_pending: false,
            profile_editor: frontend_core::ProfileEditor::new(),
            new_profile_pending: None,
            script_category_order: Vec::new(),
            preferences: preferences.share(),
            loadouts,
            #[cfg(feature = "js")]
            script_load_last_dir: None,
            copied_rows: None,
            copied_view: None,
            copied_meter: None,
            shown_result: None,
            copied_capacity: None,
            persist_ui: true,
            look_writes: Vec::new(),
            shown_order_failure: None,
            shown_wait: None,
            session_file_shown: SessionFileShown::default(),
            startup_profiles: Vec::new(),
            startup_focus: None,
            startup_default_pending: false,
            startup_focus_cancelled: false,
            background_bots_acked: background_ack,
            ack_checked_at: Some(Instant::now()),
            notice_sig: None,
            notice_feedback: None,
            #[cfg(test)]
            _quester_paths_test_guard,
        }
    }

    /// The server profile this session is bound to, once bound.
    pub(super) fn bound(&self) -> Option<&frontend_core::launch::BoundProfile> {
        self.launcher.bound()
    }

    #[cfg(feature = "memory-profile")]
    pub(super) fn profile_class(&self) -> frontend_core::launch::ProfileClass {
        self.bound()
            .map_or(frontend_core::launch::ProfileClass::Remote, |profile| {
                profile.class()
            })
    }

    pub(super) fn app_title(&self) -> String {
        let revision = self.bound().map_or(274, |profile| profile.revision());
        format!("{revision}bot")
    }

    pub(super) fn profile_label(&self) -> String {
        self.bound().map_or_else(
            || "legacy local-274 · revision 274".into(),
            |profile| profile.label(),
        )
    }

    /// Unlock the vault at `path`, or create it when the file is missing
    /// (`CreateVault`), and start the play.
    pub(super) fn unlock_at(&mut self, path: &Path, pass: &str) -> Result<(), String> {
        let (launch, hook) = self.play_launch();
        let command = if path.is_file() {
            self.core
                .stage_vault_unlock(path.to_path_buf(), pass, launch);
            OperatorCommand::Vault(VaultCommand::UnlockVault)
        } else {
            self.core
                .stage_vault_create(path.to_path_buf(), pass, launch);
            OperatorCommand::Vault(VaultCommand::CreateVault)
        };
        let (core, mut surface) = self.core_and_surface();
        surface.frame_hook = Some(hook);
        let submitted = core
            .submit(command, Targets::Application, &mut surface)
            .map_err(|error| error.to_string())?;
        let request = submitted.request();
        let failure = self.core.command_failure(request).map(str::to_owned);
        if let Some(reason) = failure {
            return Err(reason);
        }
        self.play_started();
        Ok(())
    }

    /// What the next `Play` launches from, and the per-frame hook every slot
    /// runs. The boot loads and logs in the focused profile; the rest follow.
    fn play_launch(&mut self) -> (frontend_core::launch::PlayLaunch, Arc<TuiFrameHook>) {
        let hook = Arc::new(TuiFrameHook {
            mainland: self.mainland,
            mainland_sent: Mutex::new(HashSet::new()),
            #[cfg(feature = "live-harness")]
            live_logout: self.live_logout.clone(),
        });
        let mut launch = self.launcher.take_launch();
        if let Some(number) = self.auto_world {
            launch = launch.with_auto_world(number);
        }
        (launch, hook)
    }

    /// Log the started play's debug trace when requested.
    fn play_started(&mut self) {
        if !self.core.has_play() {
            return;
        }
        if std::env::var_os("BOT_DEBUG").is_some() {
            let game_data = self.core.game_data();
            let lobster_heal = game_data
                .as_deref()
                .and_then(|data| data.fixed_food_heal("Lobster"));
            eprintln!(
                "[tui-play] script-start handle profile={:?} game_data={} lobster_fixed_heal={lobster_heal:?}",
                self.profile_label(),
                if game_data.is_some() {
                    "attached"
                } else {
                    "absent"
                }
            );
        }
    }

    /// Issue one operator command through the core's command seam; `Err` is
    /// a refused command or the opened operation's failure.
    pub(super) fn submit(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, String> {
        let submitted = self
            .submit_raw(command, targets)
            .map_err(|error| error.to_string())?;
        match submitted.operation().and_then(|op| self.core.failure(op)) {
            Some(failure) => Err(failure),
            None => Ok(submitted),
        }
    }

    /// [`Self::submit`] without reading the operation's failure.
    pub(super) fn submit_raw(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, SubmitError> {
        let (core, mut surface) = self.core_and_surface();
        core.submit(command, targets, &mut surface)
    }

    /// Split borrow: the core plus the headless surface, whose lifetime
    /// reset flags the picked walk destination when it ended an armed walk.
    pub(super) fn core_and_surface(&mut self) -> (&mut OperatorSession<()>, TuiSurface<'_>) {
        (
            &mut self.core,
            TuiSurface {
                walk_cleared: &mut self.walk_reset,
                map_desk: &mut self.map_desk,
                models: {
                    let models = frontend_core::Models::none().with_scripts(&mut self.scripts);
                    #[cfg(feature = "js")]
                    let models = models.with_import(&mut self.profile_import);
                    models.with_loadouts(&mut self.loadouts)
                },
                frame_hook: None,
            },
        )
    }

    /// [`Self::core_and_surface`] lending the app's models: the fleet marks
    /// and filter, Quester Paths, walk permissions and the settings form.
    /// Handlers that submit rows over them build their surface here.
    pub(super) fn core_and_surface_with<'a>(
        &'a mut self,
        app: &'a mut TuiApp,
    ) -> (&'a mut OperatorSession<()>, TuiSurface<'a>) {
        (
            &mut self.core,
            TuiSurface {
                walk_cleared: &mut self.walk_reset,
                map_desk: &mut self.map_desk,
                models: {
                    let models = frontend_core::Models::none().with_scripts(&mut self.scripts);
                    #[cfg(feature = "js")]
                    let models = models.with_import(&mut self.profile_import);
                    models
                        .with_loadouts(&mut self.loadouts)
                        .with_fleet(&mut app.fleet_model)
                        .with_quester(&mut app.quester_paths_controller)
                        .with_walk_globals(&mut app.walk_permissions)
                        .with_form_save(&mut app.settings_save)
                },
                frame_hook: None,
            },
        )
    }

    /// Submit `command` for `targets` over the app's lent models. `Err` is
    /// a refused command, the owner's refusal or failure text of the first
    /// failed member, or the failure of the operation it opened.
    pub(super) fn submit_with(
        &mut self,
        app: &mut TuiApp,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, String> {
        let (core, mut surface) = self.core_and_surface_with(app);
        let submitted =
            core.submit(command, targets, &mut surface)
                .map_err(|error| match error {
                    frontend_core::SubmitError::NoTarget(OperatorCommand::Map(
                        MapCommand::GroupWalk,
                    )) => "no bots selected".to_string(),
                    error => error.to_string(),
                })?;

        if let Some(reason) = core.command_failure(submitted.request()) {
            return Err(reason.to_string());
        }
        match submitted.operation().and_then(|op| core.failure(op)) {
            Some(failure) => Err(failure),
            None => Ok(submitted),
        }
    }

    /// Submit with app-owned models without collapsing a bulk report into
    /// its first failed member.
    pub(super) fn submit_raw_with(
        &mut self,
        app: &mut TuiApp,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, String> {
        let (core, mut surface) = self.core_and_surface_with(app);
        core.submit(command, targets, &mut surface)
            .map_err(|error| error.to_string())
    }

    /// [`Self::core_and_surface_with`] lending the shared profile editor
    /// instead of the settings popup's form-save model; only New profile
    /// rows submit over it, so it is open exactly while its overlay is.
    pub(super) fn core_and_surface_with_editor<'a>(
        &'a mut self,
        app: &'a mut TuiApp,
    ) -> (&'a mut OperatorSession<()>, TuiSurface<'a>) {
        (
            &mut self.core,
            TuiSurface {
                walk_cleared: &mut self.walk_reset,
                map_desk: &mut self.map_desk,
                models: {
                    let models = frontend_core::Models::none().with_scripts(&mut self.scripts);
                    #[cfg(feature = "js")]
                    let models = models.with_import(&mut self.profile_import);
                    models
                        .with_loadouts(&mut self.loadouts)
                        .with_fleet(&mut app.fleet_model)
                        .with_quester(&mut app.quester_paths_controller)
                        .with_walk_globals(&mut app.walk_permissions)
                        .with_editor(&mut self.profile_editor)
                },
                frame_hook: None,
            },
        )
    }

    /// Submit one New profile row over the editor surface without
    /// collapsing its result: the form's own notice is what the overlay
    /// shows.
    pub(super) fn submit_raw_editor(
        &mut self,
        app: &mut TuiApp,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, String> {
        let (core, mut surface) = self.core_and_surface_with_editor(app);
        core.submit(command, targets, &mut surface)
            .map_err(|error| error.to_string())
    }
}
