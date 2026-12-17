//! Play start and startup focus handling.

use super::*;
use frontend_core::command::VaultCommand;

impl Session {
    /// Build the hook with the panel's per-session state and launch template.
    fn panel_frame_hook(&self) -> Arc<dyn frontend_core::frames::FrameHook> {
        Arc::new(PanelFrameHook {
            focus: Arc::clone(&self.focus),
            mainland: Arc::clone(&self.mainland),
            mainland_sent: Arc::clone(&self.mainland_sent),
            scatter: Arc::clone(&self.scatter),
            audio: Arc::clone(&self.audio),
            nav_publish: Arc::clone(&self.nav_publish),
            nav_paint_cache: Mutex::new(crate::nav_paint_cache::Cache::default()),
            audio_fail: Mutex::new(None),
            #[cfg(feature = "live-harness")]
            live_runner: self.core.live_runner().share(),
            scatter_template: self.launcher.template().map(ProfileTemplate::share),
            #[cfg(feature = "scenario-luau")]
            slot_frames: Arc::clone(&self.slot_frames),
            #[cfg(feature = "scenario-luau")]
            script_paint: Mutex::new(crate::nav_paint_cache::ScriptPaintCredits::default()),
        })
    }

    /// Empty `Play`, then spawn only the first focused profile; parked names start from [`select`].
    /// The vault opens through `UnlockVault`, or `CreateVault` when no vault file exists yet.
    pub(super) fn start_play(
        &mut self,
        path: &Path,
        pass: &str,
    ) -> Result<(), (UnlockStage, String)> {
        self.fetch_sound_font_then_preload();
        let hook = self.panel_frame_hook();
        let launch = self.launcher.take_launch().keeping_world_state();
        let row = if path.is_file() {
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
            .submit(row, Targets::Application, &mut surface)
            .map_err(|error| (UnlockStage::Vault, error.to_string()))?;
        if let Some(failed) = self.vault_row_failure(submitted.request()) {
            return Err(failed);
        }
        crate::picker::set_pack(self.core.nav_world());
        self.statuses.refresh(&self.core);
        Ok(())
    }

    /// The vault row's terminal failure, if its report says one member failed.
    fn vault_row_failure(
        &self,
        request: api::identity::RequestId,
    ) -> Option<(UnlockStage, String)> {
        self.core
            .commands()
            .report(request)
            .and_then(|report| report.members().first())
            .and_then(|member| match member.terminal() {
                Some(api::identity::Settlement::Failed(failure)) => Some((
                    match failure {
                        frontend_core::command::CommandFailure::Failed(_) => UnlockStage::Launch,
                        _ => UnlockStage::Vault,
                    },
                    member
                        .detail()
                        .unwrap_or("vault: unlock failed")
                        .to_string(),
                )),
                _ => None,
            })
    }

    /// A durable profile save can select immediately once shared startup is ready.
    pub(super) fn focus_when_ready(&mut self, focus: StartupFocus) {
        if self.preferences_ready && self.core.prepare_startup() {
            self.apply_startup_focus(focus);
        } else {
            self.startup_focus_pending = Some(focus);
        }
    }

    pub(super) fn apply_startup_focus(&mut self, focus: StartupFocus) {
        match focus {
            StartupFocus::Restore => self.focus_first_profile(),
            StartupFocus::SavedProfile(name) => self.select(&name),
        }
    }

    /// Restore the saved focus when it still exists, or use the first profile.
    /// MultiBox restores it onto the rail through the usual chooser path.
    fn focus_first_profile(&mut self) {
        let names = self.profile_names();
        if let Some(name) = frontend_core::pick_focus(&names, self.ui.last_focus.as_deref()) {
            self.pick_profile(&name);
        }
    }
}

impl Session {
    /// Start the background SoundFont fetch-and-preload from the bound
    /// profile's web origin. Without a resolvable profile (the legacy local
    /// engine) only the preload of an already cached font runs.
    fn fetch_sound_font_then_preload(&mut self) {
        if self
            .soundfont_fetch
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished)
        {
            if let Some(done) = self.soundfont_fetch.take() {
                let _ = done.join();
            }
        }
        let origin = self
            .launcher
            .selection(Some(self.ui.server_revision))
            .ok()
            .map(|selection| soundfont::Origin {
                transport: selection.transport(),
                host: selection.asset_host().to_string(),
                port: selection.asset_port(),
            });
        let cache_dir = self.launcher.play_config().cache_dir();
        match soundfont::preload_or_fetch_sound_font_async(cache_dir, origin) {
            Ok(handle) => self.soundfont_fetch = Some(handle),
            Err(_) => client_adapter::sound::midi::preload_sound_font_async(cache_dir),
        }
    }
}
