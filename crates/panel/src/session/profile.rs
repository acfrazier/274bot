//! Profile and server-revision methods of the session.

use super::*;

impl Session {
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

    pub(crate) fn vault_path(&self) -> Result<PathBuf, ProfileError> {
        self.launcher
            .vault_path(self.ui.server_revision, default_vault_path())
    }

    pub fn play_options(&self) -> &PlayConfig {
        self.launcher.play_config()
    }
}
