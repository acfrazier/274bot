//! A session's server-profile binding: the launch inputs, the prepared
//! template and its validation, and the connection settings derived from
//! the bound profile.

use std::sync::Arc;

use host_play::PlayOptions;

use super::errors::{ProfileError, ProfileFault};
use super::play::{PlayConfig, PlayLaunch, ProfileTemplate, ValidatedProfile};
use super::preparation::{PreparationCompletion, PreparationInputs, ProfilePreparation};
use super::profile_args::{ProfileArgs, ProfileEnv};
use super::profile_view::{BoundProfile, ProfileClass};
use super::progress::progress_channel;
use super::vault_passphrase::LEGACY_LOCAL_SERVER;

/// A session's server-profile binding: the launch inputs, the prepared
/// template and its validation, and the connection settings derived from
/// the bound profile.
pub struct ProfileLauncher {
    play: PlayConfig,
    bound: Option<BoundProfile>,
    template: Option<ProfileTemplate>,
    args: Option<ProfileArgs>,
    environment: Option<ProfileEnv>,
    local_state: Option<Arc<host_play::local_state::LocalStateService>>,
    /// Moves on every change of the inputs; an older worker completion is
    /// stale.
    generation: u64,
    preparing: bool,
    validated: Option<ValidatedProfile>,
}

impl ProfileLauncher {
    /// A launcher for the legacy local 274 server (no profile inputs).
    pub fn legacy_local() -> Self {
        Self {
            play: PlayConfig(Box::new(PlayOptions {
                host: "127.0.0.1".into(),
                transport: host_play::Transport::Tcp,
                port: 43594,
                cache_dir: String::new(),
                lowmem: true,
                mainland: false,
            })),
            bound: None,
            template: None,
            args: None,
            environment: None,
            local_state: None,
            generation: 0,
            preparing: false,
            validated: None,
        }
    }

    /// Install production launch inputs. Resolution waits for the first
    /// preparation.
    pub fn configure(
        &mut self,
        args: ProfileArgs,
        environment: ProfileEnv,
    ) -> Result<(), ProfileError> {
        if self.bound.is_some() {
            return Err(ProfileError(ProfileFault::AlreadyBound));
        }
        self.args = Some(args);
        self.environment = Some(environment);
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }
    /// Bind the process's state service before resolving any profile input.
    pub fn bind_local_state(&mut self, service: Arc<host_play::local_state::LocalStateService>) {
        self.local_state = Some(service);
    }

    /// Whether production inputs are configured.
    pub fn configured(&self) -> bool {
        self.args.is_some()
    }

    /// The input generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Invalidate in-flight preparation (the saved revision changed).
    pub fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Capture a preparation of the configured inputs at `saved_revision`.
    pub fn preparation(&self, saved_revision: u16) -> Result<ProfilePreparation, ProfileError> {
        let (args, environment) = self.inputs()?;
        let local_state = self
            .local_state
            .as_ref()
            .cloned()
            .ok_or(ProfileError(ProfileFault::NoLocalState))?;
        let options = args.0.clone();
        let profile_environment = environment.environment.clone();
        let state_root = environment.state_root.clone();
        let (observer, latest) = progress_channel(host_play::progress::ProfileProgress::steps(
            host_play::progress::ProfileProgressStage::SelectingServerProfile,
            0,
            1,
        ));
        Ok(ProfilePreparation {
            generation: self.generation,
            inputs: Arc::new(PreparationInputs {
                options,
                environment: profile_environment,
                state_root,
                local_state,
                saved_revision,
            }),
            observer: Box::new(observer),
            latest,
        })
    }

    /// Land a finished preparation. `Installed` binds the profile and
    /// derives the connection settings from it.
    pub fn finish_preparation(
        &mut self,
        generation: u64,
        result: Result<ProfileTemplate, ProfileError>,
    ) -> (PreparationCompletion, Option<ProfileError>) {
        self.preparing = false;
        if generation != self.generation {
            return (PreparationCompletion::Stale, None);
        }
        match result {
            Ok(template) => {
                self.install(template);
                (PreparationCompletion::Installed, None)
            }
            Err(error) => (PreparationCompletion::Failed, Some(error)),
        }
    }

    /// Bind `template`'s profile directly (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn install_template(&mut self, template: ProfileTemplate) {
        self.install(template);
    }

    fn install(&mut self, template: ProfileTemplate) {
        let profile = Arc::clone(template.0.profile());
        self.play = PlayConfig(Box::new(PlayOptions {
            host: profile.client().game_host().to_string(),
            transport: profile.transport(),
            port: profile.client().game_port(),
            cache_dir: profile.client().cache_dir().display().to_string(),
            lowmem: true,
            mainland: false,
        }));
        self.bound = Some(BoundProfile(profile));
        self.template = Some(template);
    }

    /// Resolve and prepare the profile on this thread at `saved_revision`,
    /// then bind it.
    pub fn bind(&mut self, saved_revision: u16) -> Result<(), ProfileError> {
        self.bind_with(Some(saved_revision))
    }

    /// Bind as [`Self::bind`] does, with no saved revision to fall back on
    /// (the profile's own or default revision applies).
    pub fn bind_with(&mut self, saved_revision: Option<u16>) -> Result<(), ProfileError> {
        if self.bound.is_some() {
            return Err(ProfileError(ProfileFault::AlreadyBound));
        }
        let template = self
            .resolve_selection(saved_revision)?
            .prepare_template()
            .map_err(|error| ProfileError(ProfileFault::Prepare(error)))?;
        self.install(ProfileTemplate(template));
        Ok(())
    }

    /// The prepared template, for final validation.
    pub fn template_for_validation(&self) -> Result<ProfileTemplate, ProfileError> {
        self.template
            .as_ref()
            .map(ProfileTemplate::share)
            .ok_or(ProfileError(ProfileFault::NotPrepared))
    }

    /// Keep a validation of the active template for the next launch.
    pub fn install_validated(&mut self, validated: ValidatedProfile) -> Result<(), ProfileError> {
        let Some(template) = self.template.as_ref() else {
            return Err(ProfileError(ProfileFault::NotPrepared));
        };
        if !validated.is_for(template) {
            return Err(ProfileError(ProfileFault::ValidationMismatch));
        }
        self.validated = Some(validated);
        Ok(())
    }

    pub fn set_preparing(&mut self, preparing: bool) {
        self.preparing = preparing;
    }

    pub fn preparing(&self) -> bool {
        self.preparing
    }

    /// The bound profile.
    pub fn bound(&self) -> Option<&BoundProfile> {
        self.bound.as_ref()
    }

    /// The prepared template.
    pub fn template(&self) -> Option<&ProfileTemplate> {
        self.template.as_ref()
    }

    /// The connection settings play launches with.
    pub fn play_config(&self) -> &PlayConfig {
        &self.play
    }

    /// Point the legacy connection at `host` (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_play_host(&mut self, host: &str) {
        self.play.0.host = host.to_string();
    }

    /// The configured production inputs, or why they are missing.
    fn inputs(&self) -> Result<(&ProfileArgs, &ProfileEnv), ProfileError> {
        let args = self
            .args
            .as_ref()
            .ok_or(ProfileError(ProfileFault::NotConfigured))?;
        let environment = self
            .environment
            .as_ref()
            .ok_or(ProfileError(ProfileFault::NoEnvironment))?;
        Ok((args, environment))
    }

    /// Resolve the configured inputs at `saved_revision` without binding.
    fn resolve(&self, saved_revision: u16) -> Result<host_play::ProfileSelection, ProfileError> {
        self.resolve_selection(Some(saved_revision))
    }

    fn resolve_selection(
        &self,
        saved_revision: Option<u16>,
    ) -> Result<host_play::ProfileSelection, ProfileError> {
        let (options, environment) = self.inputs()?;
        let service = self
            .local_state
            .as_ref()
            .ok_or(ProfileError(ProfileFault::NoLocalState))?;
        let roster = service
            .server_roster()
            .map_err(|error| ProfileError(ProfileFault::Resolve(error.to_string())))?;
        options
            .0
            .resolve_with_roster(
                saved_revision,
                &environment.environment,
                &environment.state_root,
                &roster,
            )
            .map_err(|error| ProfileError(ProfileFault::Resolve(error)))
    }

    /// Resolve the configured profile without binding or preparing its
    /// resources.
    pub fn selection(
        &self,
        saved_revision: Option<u16>,
    ) -> Result<host_play::ProfileSelection, ProfileError> {
        self.resolve_selection(saved_revision)
    }

    /// The server label: the bound profile's, else the configured one at
    /// `saved_revision`, else the legacy local label.
    pub fn server_label(&self, saved_revision: u16) -> String {
        if let Some(profile) = &self.bound {
            return profile.label();
        }
        if self.args.is_none() {
            return "legacy local-274 · revision 274".into();
        }
        self.resolve(saved_revision).map_or_else(
            |error| format!("invalid profile: {error}"),
            |profile| profile.label(),
        )
    }

    /// The effective client revision label.
    pub fn revision_label(&self, saved_revision: u16) -> Result<String, ProfileError> {
        if let Some(profile) = &self.bound {
            return Ok(profile.revision().to_string());
        }
        match self.args.as_ref() {
            Some(_) => self
                .resolve(saved_revision)
                .map(|selection| selection.revision().as_i32().to_string()),
            None => Ok(saved_revision.to_string()),
        }
    }

    /// Local or remote: the bound profile's class, else the legacy play
    /// connection's when `playing`, else remote.
    pub fn class(&self, playing: bool) -> ProfileClass {
        if let Some(profile) = &self.bound {
            profile.class()
        } else if playing {
            ProfileClass::from_host(host_play::profile::profile_class(
                self.play.0.transport,
                [self.play.0.host.as_str()],
            ))
        } else {
            ProfileClass::Remote
        }
    }

    /// The class of the profile the configured inputs resolve to at
    /// `saved_revision` (before it is bound).
    pub fn configured_class(&self, saved_revision: u16) -> Result<ProfileClass, ProfileError> {
        self.resolve(saved_revision)
            .map(|selection| ProfileClass::from_host(selection.profile_class()))
    }

    /// The vault path: the bound profile's, else the configured one at
    /// `saved_revision`, else `legacy`.
    pub fn vault_path(
        &self,
        saved_revision: u16,
        legacy: std::path::PathBuf,
    ) -> Result<std::path::PathBuf, ProfileError> {
        if let Some(profile) = &self.bound {
            return Ok(profile.vault_path().to_path_buf());
        }
        match self.args.as_ref() {
            Some(_) => self
                .resolve(saved_revision)
                .map(|selection| selection.vault_path().to_path_buf()),
            None => Ok(legacy),
        }
    }

    /// The server profile the vault at [`Self::vault_path`] is bound to: the
    /// bound or configured profile's roster name, else the legacy local 274
    /// server.
    pub fn vault_server(&self, saved_revision: u16) -> Result<String, ProfileError> {
        if let Some(profile) = &self.bound {
            return Ok(profile.0.name().to_string());
        }
        match self.args.as_ref() {
            Some(_) => self
                .resolve(saved_revision)
                .map(|selection| selection.name().to_string()),
            None => Ok(LEGACY_LOCAL_SERVER.into()),
        }
    }

    /// The vault path the configured profile will bind with, resolved as
    /// [`Self::bind_with`] resolves it (`saved_revision` as given), without
    /// binding: no engine key is read and no cache is prepared.
    pub fn unbound_vault_path(
        &self,
        saved_revision: Option<u16>,
    ) -> Result<std::path::PathBuf, ProfileError> {
        if let Some(profile) = &self.bound {
            return Ok(profile.vault_path().to_path_buf());
        }
        self.resolve_selection(saved_revision)
            .map(|selection| selection.vault_path().to_path_buf())
    }

    /// The catalogue root: the bound profile's, else the configured one at
    /// `saved_revision`.
    pub fn catalog_root(
        &self,
        saved_revision: u16,
    ) -> Result<Option<std::path::PathBuf>, ProfileError> {
        if let Some(profile) = &self.bound {
            return Ok(profile.catalog_root().map(std::path::Path::to_path_buf));
        }
        self.resolve(saved_revision)
            .map(|selection| selection.catalog_root().map(std::path::Path::to_path_buf))
    }

    /// The launch for the next play session: the validated template when
    /// one is kept (consumed), else the prepared template, else the legacy
    /// connection.
    pub fn take_launch(&mut self) -> PlayLaunch {
        let mainland = self.play.0.mainland;
        match self.validated.take() {
            Some(validated) => PlayLaunch::validated(validated, mainland),
            None => match self.template.as_ref() {
                Some(template) => PlayLaunch::template(template, mainland),
                None => PlayLaunch::direct(&self.play),
            },
        }
    }

    /// The server profile the play from the next [`Self::take_launch`]
    /// binds its vault to (see [`PlayLaunch`]'s vault server), without
    /// taking the launch.
    pub fn launch_vault_server(&self) -> String {
        match (&self.validated, &self.template) {
            (Some(validated), _) => validated.0.template().profile().name().into(),
            (None, Some(template)) => template.0.profile().name().into(),
            (None, None) => LEGACY_LOCAL_SERVER.into(),
        }
    }
}

/// Whether WalkTo teleports are authorized for `class` against `host`
/// before any play session runs.
pub fn debug_teleport_authorized(class: ProfileClass, host: &str) -> bool {
    host_play::walk_map::debug_teleport_authorized(class.to_host(), host)
}
