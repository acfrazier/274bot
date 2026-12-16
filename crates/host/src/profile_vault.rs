//! Join sealed credentials to profile settings in SQLite.
//!
//! A credential write first syncs its sealed replacement to a private sidecar.
//! One transaction saves the settings and records the replacement digest. Only
//! then is the vault replaced. After a stop, authenticated unlock publishes
//! the sidecar only if the committed digest names it.

mod create;
#[cfg(any(test, feature = "test-support"))]
mod fixtures;
mod recover;
mod sidecar;
mod state;
mod store;
mod unlock;

pub use create::{create, reset, ResetOutcome};
#[cfg(any(test, feature = "test-support"))]
pub use fixtures::{create_fixture, create_fixture_in, fixture_service, unlock_fixture};
pub use recover::recover_defaults;
pub use store::ProfileStore;
pub use unlock::{open_or_create, unlock};

use std::path::{Path, PathBuf};

use api::host_log;
use api::hostlog::{Category, Level};
use vault::{VaultBinding, VaultError};

use crate::local_state::ProfileSqlError;

/// The vault one launch opens: its file and the binding it must carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultTarget {
    binding: VaultBinding,
    path: PathBuf,
}

impl VaultTarget {
    /// The vault at `path` for the canonical server profile `server` (the
    /// alias-resolved roster name; compared lowercase). The component is
    /// the file name.
    pub fn new(server: &str, path: &Path) -> Result<Self, VaultError> {
        let component = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(VaultError::InvalidBinding("vault component"))?;
        Ok(Self {
            binding: VaultBinding::new(server, component)?,
            path: path.to_path_buf(),
        })
    }

    /// The bound vault of a resolved server profile.
    pub fn for_profile(profile: &crate::profile::ServerProfile) -> Result<Self, VaultError> {
        Self::new(profile.name(), profile.vault_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn binding(&self) -> &VaultBinding {
        &self.binding
    }

    pub fn server(&self) -> &str {
        self.binding.server()
    }

    pub fn component(&self) -> &str {
        self.binding.component()
    }
}

/// The step of an unlock or vault write that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinPhase {
    /// The server, component or file binding does not match.
    Binding,
    /// Preparing missing-row recovery.
    Prepare,
    /// Writing the profile rows.
    Commit,
    /// Publishing the vault replacement.
    Publish,
    /// Checking the published vault.
    Verify,
    /// Joining the credentials to their rows.
    Join,
    /// A forgotten-passphrase reset.
    Reset,
    /// Creating a new vault.
    Create,
}

impl JoinPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Binding => "binding check",
            Self::Prepare => "recovery preparation",
            Self::Commit => "profile row commit",
            Self::Publish => "vault replacement",
            Self::Verify => "vault verification",
            Self::Join => "credential join",
            Self::Reset => "vault reset",
            Self::Create => "vault create",
        }
    }
}

/// Why an unlock, create or reset did not publish a session.
#[derive(Debug, thiserror::Error)]
pub enum JoinError {
    /// Opening or authenticating the vault file failed.
    #[error(transparent)]
    Vault(#[from] VaultError),
    /// A step refused; `detail` names the remedy. Retry repeats the step.
    #[error("{} failed: {detail}", phase.label())]
    Refused { phase: JoinPhase, detail: String },
}

impl JoinError {
    fn refused(phase: JoinPhase, detail: impl Into<String>) -> Self {
        Self::Refused {
            phase,
            detail: detail.into(),
        }
    }

    fn sql(phase: JoinPhase, error: ProfileSqlError) -> Self {
        Self::refused(phase, error.to_string())
    }

    /// The failed phase, when one is known.
    pub fn phase(&self) -> Option<JoinPhase> {
        match self {
            Self::Refused { phase, .. } => Some(*phase),
            _ => None,
        }
    }
}

fn audit(server: &str, action: &str, detail: std::fmt::Arguments<'_>) {
    host_log!(
        Category::Lifecycle,
        Level::Info,
        "audit domain=profiles server={server} action={action} {detail}"
    );
}

/// The first profile uid (the 274M base).
pub const FIRST_UID: i32 = 274_000_001;
