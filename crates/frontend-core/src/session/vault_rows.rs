//! Vault rows of the command seam: `UnlockVault`, `CreateVault`,
//! `ResetVault`. The front end stages the vault file, the typed passphrase
//! and the play launch ([`OperatorSession::stage_vault_unlock`],
//! [`OperatorSession::stage_vault_create`]) or the file to reset
//! ([`OperatorSession::stage_vault_reset`]); the row opens, creates or
//! deletes the vault and starts the play session with the submitting
//! surface's per-frame client work ([`SlotSurface::frame_hook`]).

use crate::command::VaultCommand;
use std::path::PathBuf;
use std::sync::Arc;

use api::identity::RequestId;

use super::commands::{Applied, Submitted};
use crate::command::{FailureKind, OperatorCommand, Rejection};
use crate::launch::{Passphrase, PlayLaunch, UnlockStage};
use crate::surface::SlotSurface;
use crate::OperatorSession;

/// One vault row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VaultRow {
    Unlock,
    Create,
    Reset,
}

impl VaultRow {
    fn command(self) -> OperatorCommand {
        match self {
            Self::Unlock => OperatorCommand::Vault(VaultCommand::UnlockVault),
            Self::Create => OperatorCommand::Vault(VaultCommand::CreateVault),
            Self::Reset => OperatorCommand::Vault(VaultCommand::ResetVault),
        }
    }
}

/// What the next vault row commits.
pub(crate) enum StagedVault {
    /// Open (Unlock) or first-run create (Create) the vault at `path` with
    /// `passphrase`, then start the play `launch` describes with the
    /// surface's [`SlotSurface::frame_hook`] as the per-frame client work.
    Open {
        path: PathBuf,
        passphrase: Passphrase,
        launch: PlayLaunch,
        create: bool,
    },
    /// Delete the locked vault file at `path`, bound to `server`, after the
    /// operator confirmed the server, the file and the loss.
    Reset { path: PathBuf, server: String },
}

impl<Io> OperatorSession<Io> {
    /// Stage the next [`crate::command::VaultCommand::UnlockVault`]: open the existing
    /// vault at `path` with `passphrase` (copied into a zeroed-on-drop
    /// buffer) and start `launch` with the submitting surface's frame hook.
    pub fn stage_vault_unlock(&mut self, path: PathBuf, passphrase: &str, launch: PlayLaunch) {
        self.stage_vault_open(path, passphrase, launch, false);
    }

    /// Stage the next [`crate::command::VaultCommand::CreateVault`]: create the vault at
    /// `path` with `passphrase` and start `launch` with the submitting
    /// surface's frame hook.
    pub fn stage_vault_create(&mut self, path: PathBuf, passphrase: &str, launch: PlayLaunch) {
        self.stage_vault_open(path, passphrase, launch, true);
    }

    fn stage_vault_open(
        &mut self,
        path: PathBuf,
        passphrase: &str,
        launch: PlayLaunch,
        create: bool,
    ) {
        self.commands.stage_vault(StagedVault::Open {
            path,
            passphrase: Passphrase::from(passphrase),
            launch,
            create,
        });
    }

    /// Stage the next [`crate::command::VaultCommand::ResetVault`]: delete the locked
    /// vault file at `path` of server profile `server` (forgotten-passphrase
    /// recovery) and retire its saved profile rows.
    pub fn stage_vault_reset(&mut self, path: PathBuf, server: &str) {
        self.commands.stage_vault(StagedVault::Reset {
            path,
            server: server.to_string(),
        });
    }

    pub(super) fn vault_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: VaultRow,
        request: RequestId,
        admitted: bool,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let command = row.command();
        let staged = self.commands.take_vault();
        let applied = if admitted {
            self.dispatch_vault(row, staged, surface)
        } else {
            Applied::NotAdmitted
        };
        self.settle_app(request, command, applied, submitted);
    }

    fn dispatch_vault<S: SlotSurface<Io = Io>>(
        &mut self,
        row: VaultRow,
        staged: Option<StagedVault>,
        surface: &mut S,
    ) -> Applied {
        match (row, staged) {
            (
                VaultRow::Unlock | VaultRow::Create,
                Some(StagedVault::Open {
                    path,
                    passphrase,
                    launch,
                    create,
                }),
            ) => {
                if create != (row == VaultRow::Create) {
                    return Applied::Rejected(
                        Rejection::NotStaged,
                        Some("vault: the staged request is for the other row".into()),
                    );
                }
                if self.vault.is_some() {
                    return Applied::Rejected(
                        Rejection::NotApplicable,
                        Some("vault: already unlocked".into()),
                    );
                }
                self.open_vault(&path, &passphrase, launch, surface, create)
            }
            (VaultRow::Reset, Some(StagedVault::Reset { path, server })) => {
                if self.vault.is_some() {
                    return Applied::Rejected(
                        Rejection::NotApplicable,
                        Some("reset vault: unlock / close the session first".into()),
                    );
                }
                self.reset_vault_row(&path, &server)
            }
            (VaultRow::Unlock | VaultRow::Create | VaultRow::Reset, _) => Applied::Rejected(
                Rejection::NotStaged,
                Some("vault: nothing staged for this row".into()),
            ),
        }
    }

    /// Unlock or first-run create the staged vault, delivering the play
    /// `launch` describes over the surface's frame hook.
    fn open_vault<S: SlotSurface<Io = Io>>(
        &mut self,
        path: &std::path::Path,
        passphrase: &Passphrase,
        launch: PlayLaunch,
        surface: &mut S,
        create: bool,
    ) -> Applied {
        let hook = surface
            .frame_hook()
            .unwrap_or_else(|| Arc::new(crate::frames::NoClientWork));
        match self.unlock_vault(path, passphrase.as_str(), launch, hook, create) {
            Ok(()) => Applied::Done,
            Err(error) => match error.stage() {
                UnlockStage::Vault => {
                    Applied::Rejected(Rejection::VaultRefused, Some(error.to_string()))
                }
                UnlockStage::Launch => {
                    Applied::Failed(FailureKind::JobFailed, Some(error.to_string()))
                }
            },
        }
    }

    /// Delete the locked vault file at the staged target and rebuild its
    /// saved state over the open state service.
    fn reset_vault_row(&mut self, path: &std::path::Path, server: &str) -> Applied {
        let Some(service) = self.local_state.clone() else {
            return Applied::Failed(
                FailureKind::WriteFailed,
                Some("reset vault: the saved state is not open".into()),
            );
        };
        let target = match host::profile_vault::VaultTarget::new(server, path) {
            Ok(target) => target,
            Err(error) => {
                return Applied::Rejected(
                    Rejection::VaultRefused,
                    Some(format!("reset vault: {error}")),
                )
            }
        };
        match crate::launch::reset_vault(&service, &target) {
            Ok(()) => Applied::Done,
            Err(error) => Applied::Failed(
                FailureKind::WriteFailed,
                Some(format!("reset vault: {error}")),
            ),
        }
    }
}
