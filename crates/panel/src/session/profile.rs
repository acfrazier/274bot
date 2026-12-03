//! Profile, vault and server-revision methods of the session.

use super::*;

impl Session {
    /// Enable full-core proof only for the dedicated catalog_watch entry.
    pub fn set_catalog_core_enabled(&mut self, enabled: bool) {
        self.catalog_core_enabled = enabled;
    }

    #[cfg(test)]
    pub fn install_catalog_core_watch(&self, watch: Option<host_play::catalog_core::CoreWatch>) {
        *self
            .catalog_core_watch
            .lock()
            .expect("catalog_core_watch lock is never poisoned") = watch.clone();
        self.core
            .live_runner()
            .install_catalog_watch_for_test(watch);
    }

    #[cfg(test)]
    pub fn install_paired_core_watch(&self, watch: Option<host_play::paired_core::PairWatch>) {
        self.core.live_runner().install_pair_watch_for_test(watch);
    }

    /// Apply a session-only memory choice to every slot, including companions.
    pub fn set_memory_override(&mut self, memory_override: Option<bool>) {
        self.memory_override = memory_override;
    }

    /// Enable pair proof only for the dedicated pair_watch entry.
    pub fn set_pair_core_enabled(&mut self, enabled: bool) {
        self.pair_core_enabled = enabled;
    }

    #[cfg(feature = "js")]
    pub fn set_external_core_enabled(&mut self, enabled: bool) {
        self.external_core_enabled = enabled;
    }

    #[cfg(feature = "js")]
    pub fn external_core_enabled(&self) -> bool {
        self.external_core_enabled
    }

    #[cfg(feature = "js")]
    pub fn set_external_ts(&mut self, path: Option<PathBuf>) {
        self.external_ts = path;
    }

    /// Configure the optional prepare / run-prepared fixture path for the next live boot.
    pub fn set_fixture_boot(
        &mut self,
        mode: frontend_core::live::FixtureMode,
        path: Option<PathBuf>,
    ) {
        self.fixture_mode = mode;
        self.fixture_path = path;
    }

    /// Resolve the identity receipt path for `scenario`.
    pub fn fixture_identity_path(&self, scenario: &str) -> PathBuf {
        self.fixture_path
            .clone()
            .unwrap_or_else(|| frontend_core::live::default_fixture_path(scenario))
    }

    #[cfg(all(test, feature = "js"))]
    pub fn external_core_watch(&self) -> Option<host_play::external_loader::ExternalWatch> {
        self.external_core_watch
            .lock()
            .expect("external_core_watch lock is never poisoned")
            .clone()
    }

    #[cfg(all(test, feature = "js"))]
    pub fn pump_external_loader(&mut self) {
        self.core.pump_live_external_loader(
            &mut self.scripts,
            &mut self.script_sel,
            &self.statuses,
            Instant::now(),
        );
    }

    /// Installs production launch inputs; resolution is deferred until unlock or live boot.
    pub fn configure_profile(&mut self, args: ProfileArgs) -> Result<(), ProfileError> {
        self.configure_profile_with_env(
            args,
            ProfileEnv::capture_with_root(self.state_root.clone()),
        )
    }

    /// Install launch inputs with an explicit environment. Tests and embedders
    /// use this path so profile resolution never consults an ambient home.
    pub fn configure_profile_with_env(
        &mut self,
        args: ProfileArgs,
        environment: ProfileEnv,
    ) -> Result<(), ProfileError> {
        self.launcher.configure(args, environment)
    }

    pub(crate) fn profile_generation(&self) -> u64 {
        self.launcher.generation()
    }

    pub(crate) fn profile_preparation(&self) -> Result<ProfilePreparation, ProfileError> {
        self.launcher.preparation(self.ui.server_revision)
    }

    pub(crate) fn finish_profile_preparation(
        &mut self,
        generation: u64,
        result: Result<ProfileTemplate, ProfileError>,
    ) -> PreparationCompletion {
        let (completion, error) = self.launcher.finish_preparation(generation, result);
        match completion {
            PreparationCompletion::Installed => self.on_profile_installed(),
            PreparationCompletion::Failed => self.error = error.map(|error| error.to_string()),
            PreparationCompletion::Stale => {}
        }
        completion
    }

    /// Releases the previous binding's walk-map and Debug state and rebinds nav to the new
    /// profile. Also drops an earlier action's banner message.
    fn on_profile_installed(&mut self) {
        self.release_walk_map();
        crate::picker::bind_profile_nav(self.launcher.bound());
        self.release_debug_catalog();
        self.clear_message();
    }

    /// Drops the banner message as startup moves on or an action succeeds. A standing startup
    /// refusal (preferences, catalogue-reference source or store) stays: it is projected once.
    pub(crate) fn clear_message(&mut self) {
        if self.error.as_deref() != self.core.startup_error() {
            self.error = None;
        }
    }

    pub(crate) fn template_for_validation(&self) -> Result<ProfileTemplate, ProfileError> {
        self.launcher.template_for_validation()
    }

    pub(crate) fn install_validated_template(
        &mut self,
        validated: ValidatedProfile,
    ) -> Result<(), ProfileError> {
        self.launcher.install_validated(validated)
    }

    pub(crate) fn set_profile_preparing(&mut self, preparing: bool) {
        self.launcher.set_preparing(preparing);
    }

    pub(crate) fn profile_preparing(&self) -> bool {
        self.launcher.preparing()
    }

    pub(crate) fn request_unlock(&mut self, pass: Passphrase) {
        self.requested_unlock = Some(pass);
    }

    pub(crate) fn take_requested_unlock(&mut self) -> Option<Passphrase> {
        self.requested_unlock.take()
    }

    /// The bound server profile.
    pub(crate) fn server_profile(&self) -> Option<&BoundProfile> {
        self.launcher.bound()
    }

    /// Resolve and freeze the panel's process profile before vault mutation.
    pub fn bind_profile(&mut self) -> Result<(), ProfileError> {
        self.launcher.bind(self.ui.server_revision)?;
        self.on_profile_installed();
        Ok(())
    }

    /// The server profile a live run's vault is bound to: the configured
    /// profile is bound first, as the unlock that follows binds it.
    pub(super) fn live_vault_server(&mut self) -> Result<String, String> {
        self.ensure_profile_bound()
            .map_err(|error| format!("server profile: {error}"))?;
        Ok(self.launcher.launch_vault_server())
    }

    pub fn ensure_profile_bound(&mut self) -> Result<(), ProfileError> {
        if self.launcher.bound().is_none() && self.launcher.configured() {
            self.bind_profile()?;
        }
        Ok(())
    }

    pub fn require_bot_operation(&self) -> Result<(), ProfileError> {
        self.launcher
            .bound()
            .map_or(Ok(()), BoundProfile::require_bot_operation)
    }

    /// A remembered launch choice: it takes effect once its write is durable, and the revision
    /// control shows it until then.
    pub fn set_server_revision(&mut self, revision: u16) -> Result<(), String> {
        if self.launcher.bound().is_some() {
            return Err("server profile is already bound; restart to change revision".into());
        }
        if !matches!(revision, 274 | 289 | 377) {
            return Err(format!(
                "unsupported revision {revision}; use 274, 289, or 377"
            ));
        }
        self.choose_launch(
            &["server_revision"],
            Some(serde_json::Value::from(revision)),
            LaunchEffect::ServerRevision(revision),
        );
        Ok(())
    }

    pub fn profile_bound(&self) -> bool {
        self.launcher.bound().is_some()
    }

    pub fn server_label(&self) -> String {
        self.launcher.server_label(self.ui.server_revision)
    }

    pub fn app_title(&self) -> String {
        self.effective_revision_label()
            .map_or_else(|_| "bot".into(), |revision| format!("{revision}bot"))
    }

    pub fn effective_revision_label(&self) -> Result<String, ProfileError> {
        self.launcher.revision_label(self.ui.server_revision)
    }

    /// The revision control's value: the pending operator choice, else the effective revision.
    pub fn revision_choice_label(&self) -> Result<String, ProfileError> {
        let shown = self
            .launch_previews
            .server_revision()
            .unwrap_or(self.ui.server_revision);
        self.launcher.revision_label(shown)
    }

    pub(crate) fn profile_class(&self) -> ProfileClass {
        self.launcher.class(self.core.has_play())
    }

    fn vault_path(&self) -> Result<PathBuf, ProfileError> {
        self.launcher
            .vault_path(self.ui.server_revision, default_vault_path())
    }

    pub fn play_options(&self) -> &PlayConfig {
        self.launcher.play_config()
    }

    /// Unlock (or first-run create) the default vault and start the play.
    /// A vault path that cannot be resolved refuses the Create the prompt
    /// then offers (`vault_unlock_prompt` treats it as no vault file).
    pub fn unlock(&mut self, pass: &str) -> bool {
        let path = match self.vault_path() {
            Ok(path) => path,
            Err(error) => {
                self.refuse_command(
                    OperatorCommand::CreateVault,
                    &[],
                    None,
                    &format!("server profile: {error}"),
                );
                return false;
            }
        };
        self.unlock_at(&path, pass)
    }

    /// Unlock (or first-run create) the vault at `path` and start the play.
    /// Only the focused profile is spawned as a slot; other vault rows stay
    /// parked until selected (select keeps a slot once it has run).
    pub fn unlock_at(&mut self, path: &Path, pass: &str) -> bool {
        if self.start_vault(path, pass) {
            self.startup_focus_pending = Some(StartupFocus::Restore);
            true
        } else {
            false
        }
    }

    /// Whether the default vault file exists (locked prompt: Unlock vs Create).
    pub fn default_vault_exists(&self) -> Result<bool, ProfileError> {
        self.vault_path().map(|path| path.is_file())
    }

    /// Deletes `path` while locked; refuses while a vault is open so a running session keeps it.
    pub fn reset_vault_at(&mut self, path: &Path) -> bool {
        if self.core.vault_open() {
            self.refuse_command(
                OperatorCommand::ResetVault,
                &[],
                None,
                "reset vault: unlock / close the session first",
            );
            return false;
        }
        let server = match self.launcher.vault_server(self.ui.server_revision) {
            Ok(server) => server,
            Err(error) => {
                self.refuse_command(
                    OperatorCommand::ResetVault,
                    &[],
                    None,
                    &format!("server profile: {error}"),
                );
                return false;
            }
        };
        self.core.stage_vault_reset(path.to_path_buf(), &server);
        let Some(submitted) = self.submit(OperatorCommand::ResetVault, Targets::Application) else {
            return false;
        };
        match self.core.command_failure(submitted.request()) {
            None => {
                self.clear_message();
                self.vault_reset_open = false;
                self.vault_reset_understood = false;
                true
            }
            Some(error) => {
                self.error = Some(error.to_string());
                false
            }
        }
    }

    pub fn reset_vault(&mut self) -> bool {
        let path = match self.vault_path() {
            Ok(path) => path,
            Err(error) => {
                self.refuse_command(
                    OperatorCommand::ResetVault,
                    &[],
                    None,
                    &format!("server profile: {error}"),
                );
                return false;
            }
        };
        self.reset_vault_at(&path)
    }

    /// Opens the vault and attaches an empty [`Play`]; the caller spawns the slots.
    pub(super) fn start_vault(&mut self, path: &Path, pass: &str) -> bool {
        if let Err(msg) = self
            .ensure_profile_bound()
            .and_then(|()| self.require_bot_operation())
        {
            let command = if path.is_file() {
                OperatorCommand::UnlockVault
            } else {
                OperatorCommand::CreateVault
            };
            self.refuse_command(command, &[], None, &msg.to_string());
            return false;
        }
        match self.start_play(path, pass) {
            Ok(()) => {
                self.clear_message();
                true
            }
            Err((stage, msg)) => {
                let prefix = match stage {
                    UnlockStage::Vault => "vault",
                    UnlockStage::Launch => "profile",
                };
                process_log(Level::Error, &format!("{prefix}: {msg}"));
                self.error = Some(msg);
                false
            }
        }
    }
}
