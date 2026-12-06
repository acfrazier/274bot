//! The vault passphrase: the typed buffer, the unlock stages and errors,
//! and the prompts the front ends read it with.

/// A vault passphrase as typed: the buffer is zeroed on drop and by
/// [`Passphrase::clear`].
#[derive(Default)]
pub struct Passphrase(vault::Secret);

impl Passphrase {
    /// An empty passphrase with room for `capacity` bytes, so typing into it
    /// does not reallocate (leaving an unzeroed copy behind).
    pub fn with_capacity(capacity: usize) -> Self {
        Self(vault::Secret::with_capacity(capacity))
    }

    /// The passphrase text.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Zero and empty the buffer.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn from_secret(secret: vault::Secret) -> Self {
        Self(secret)
    }
}

impl From<&str> for Passphrase {
    fn from(value: &str) -> Self {
        Self(vault::Secret::from(value))
    }
}

impl std::fmt::Debug for Passphrase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Passphrase(..)")
    }
}

impl std::ops::Deref for Passphrase {
    type Target = String;

    fn deref(&self) -> &String {
        &self.0
    }
}

impl std::ops::DerefMut for Passphrase {
    fn deref_mut(&mut self) -> &mut String {
        &mut self.0
    }
}

/// Which step of an unlock failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlockStage {
    /// Opening (or first-run creating) the vault.
    Vault,
    /// Starting the play session.
    Launch,
}

/// Why an unlock failed. Owned diagnostics stay behind this seam.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct UnlockError(UnlockErrorKind);

#[derive(Debug, thiserror::Error)]
enum UnlockErrorKind {
    /// The vault could not be opened or created.
    #[error("{source}")]
    Vault {
        #[source]
        source: vault::VaultError,
    },
    /// The two stores did not join.
    #[error("vault: {source}")]
    Join {
        #[source]
        source: host_play::profile_vault::JoinError,
    },
    /// Another step of the unlock operation failed.
    #[error("{message}")]
    Operation { stage: UnlockStage, message: String },
}

impl UnlockError {
    pub(crate) fn new(stage: UnlockStage, message: String) -> Self {
        Self(UnlockErrorKind::Operation { stage, message })
    }

    pub(crate) fn from_vault(source: vault::VaultError) -> Self {
        Self(UnlockErrorKind::Vault { source })
    }

    pub(crate) fn from_join(source: host_play::profile_vault::JoinError) -> Self {
        match source {
            host_play::profile_vault::JoinError::Vault(source) => Self::from_vault(source),
            source => Self(UnlockErrorKind::Join { source }),
        }
    }

    /// The step that failed.
    pub fn stage(&self) -> UnlockStage {
        match &self.0 {
            UnlockErrorKind::Vault { .. } | UnlockErrorKind::Join { .. } => UnlockStage::Vault,
            UnlockErrorKind::Operation { stage, .. } => *stage,
        }
    }
}

/// Authenticate a sealed vault or create a new one, then join its saved settings.
pub(crate) fn open_vault_typed(
    service: &host_play::local_state::LocalStateService,
    target: &host_play::profile_vault::VaultTarget,
    typed: &str,
    create: bool,
) -> Result<vault::Vault, UnlockError> {
    use host_play::profile_vault::{self, JoinError};
    if create {
        return profile_vault::create(service, target, typed).map_err(UnlockError::from_join);
    }
    match profile_vault::unlock(service, target, typed) {
        Err(JoinError::Vault(vault::VaultError::WrongPassphrase)) if typed.trim() != typed => {
            profile_vault::unlock(service, target, typed.trim())
        }
        other => other,
    }
    .map_err(UnlockError::from_join)
}

/// Forgotten-passphrase reset of the vault `target` after the operator
/// confirmed it: the file is deleted and its rows retired; the binding stays.
pub(crate) fn reset_vault(
    service: &host_play::local_state::LocalStateService,
    target: &host_play::profile_vault::VaultTarget,
) -> Result<(), host_play::profile_vault::JoinError> {
    host_play::profile_vault::reset(service, target).map(|_| ())
}

/// The canonical server profile a launch binds its vault to: the resolved
/// roster name, or the legacy local 274 server for a direct connection.
pub(crate) const LEGACY_LOCAL_SERVER: &str = "local-274";

/// Whether `arg` is a removed passphrase flag.
pub fn is_removed_passphrase_flag(arg: &str) -> bool {
    host_play::passphrase::is_removed_flag(arg)
}

/// The error a removed passphrase flag reports for `program`.
pub fn removed_passphrase_flag_error(program: &str) -> String {
    host_play::passphrase::removed_flag_error(program)
}

/// Why reading the vault passphrase failed: it could not be asked for or
/// read (no terminal, closed or unreadable input, a refused new
/// passphrase). The sentence is the one `host-play` reports.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PassphraseError(String);

/// The vault passphrase's source: a terminal prompt, or stdin, and whether the
/// vault already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassphraseMode {
    pub from_stdin: bool,
    pub vault_exists: bool,
}

/// Read the vault passphrase for `program`: prompted on a terminal, else read
/// from stdin when `from_stdin`. `vault_exists` chooses the unlock or the
/// create prompt.
pub fn obtain_passphrase(
    program: &str,
    mode: PassphraseMode,
) -> Result<Passphrase, PassphraseError> {
    let PassphraseMode {
        from_stdin,
        vault_exists,
    } = mode;
    host_play::passphrase::obtain(
        program,
        from_stdin,
        host_play::passphrase::Purpose::for_vault(vault_exists),
    )
    .map(Passphrase::from_secret)
    .map_err(PassphraseError)
}

/// Warn once on stderr when the legacy passphrase environment variable is
/// set (it is ignored).
pub fn warn_legacy_passphrase_env(program: &str) {
    host_play::passphrase::warn_legacy_env(program);
}
