//! Vault lifecycle: unlock, create, reset, the live-run server binding and
//! the fixture-boot identity path.

use super::*;
use frontend_core::command::VaultCommand;

impl Session {
    /// Configure the optional prepare / run-prepared fixture path for the next live boot.
    #[cfg(feature = "live-harness")]
    pub fn set_fixture_boot(
        &mut self,
        mode: frontend_core::live::FixtureMode,
        path: Option<PathBuf>,
    ) {
        self.fixture_mode = mode;
        self.fixture_path = path;
    }

    /// Resolve the identity receipt path for `scenario`.
    #[cfg(feature = "live-harness")]
    pub fn fixture_identity_path(&self, scenario: &str) -> PathBuf {
        self.fixture_path
            .clone()
            .unwrap_or_else(|| frontend_core::live::default_fixture_path(scenario))
    }

    /// The server profile a live run's vault is bound to: the configured
    /// profile is bound first, as the unlock that follows binds it.
    #[cfg(feature = "live-harness")]
    pub(super) fn live_vault_server(&mut self) -> Result<String, String> {
        self.ensure_profile_bound()
            .map_err(|error| format!("server profile: {error}"))?;
        Ok(self.launcher.launch_vault_server())
    }

    /// Unlock (or first-run create) the default vault and start the play.
    /// A vault path that cannot be resolved refuses the Create the prompt
    /// then offers (`vault_unlock_prompt` treats it as no vault file).
    pub fn unlock(&mut self, pass: &str) -> bool {
        let path = match self.vault_path() {
            Ok(path) => path,
            Err(error) => {
                self.refuse_command(
                    OperatorCommand::Vault(VaultCommand::CreateVault),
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
                OperatorCommand::Vault(VaultCommand::ResetVault),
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
                    OperatorCommand::Vault(VaultCommand::ResetVault),
                    &[],
                    None,
                    &format!("server profile: {error}"),
                );
                return false;
            }
        };
        self.core.stage_vault_reset(path.to_path_buf(), &server);
        let Some(submitted) = self.submit(
            OperatorCommand::Vault(VaultCommand::ResetVault),
            Targets::Application,
        ) else {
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
                    OperatorCommand::Vault(VaultCommand::ResetVault),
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
                OperatorCommand::Vault(VaultCommand::UnlockVault)
            } else {
                OperatorCommand::Vault(VaultCommand::CreateVault)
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
