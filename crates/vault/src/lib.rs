//! Encrypted credential vault.
//!
//! A vault file is sealed with AES-256-GCM under a key derived from the
//! passphrase via PBKDF2-HMAC-SHA256. The file stores only the KDF salt,
//! the round count, the nonce and the ciphertext; passphrases and passwords
//! never appear in plaintext. A wrong passphrase fails the unlock without
//! modifying the file.
//!
//! The authenticated header binds credentials to the canonical server profile
//! and configured vault component. Profile UIDs and settings live in SQLite;
//! host-play joins them with the credentials.
//!
//! # Passphrase policy
//!
//! A **new** vault needs a passphrase that is not empty after surrounding
//! whitespace is trimmed ([`check_new_passphrase`]). Passphrase strength is
//! the user's choice. An **existing** vault accepts any passphrase that
//! decrypts the file, so vaults created under an earlier policy keep opening,
//! saving, and retaining their data. The KDF is untouched by an upgrade: the
//! round count stored in the file header is kept on every save, and a header
//! outside `1..=MAX_PBKDF2_ROUNDS` is rejected before any key derivation runs.
//!
//! Secrets are held in [`Secret`] (zeroed on drop) and the derived key and the
//! serialized profiles in `zeroize` buffers, so a copy does not outlive its
//! use in freed memory. That is best effort: see [`Secret`].
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]

mod compiled_settings;
mod format;
mod private_file;
mod profile;
mod secret;
mod storage;
mod vault;

pub use compiled_settings::CompiledSettingsRecord;
pub use format::{
    authenticate, authenticate_with_key, check_new_passphrase, seal, Credential, Opened,
    VaultBinding, VaultError, VaultKey,
};
pub use private_file::{
    check_private_path, create_private_dir, create_private_file, read_private_file,
    read_regular_file, valid_component, write_private_file, write_private_file_checked,
    PrivateKind,
};
pub use profile::{
    assignment_key, credentials_of, CurePoison, Profile, ProfileSettings, RandomEventPolicy,
    RasterMode, ScriptAssignment, SurvivalSettings, RANDOM_EVENT_POLICY_EVENTS,
};
pub use secret::Secret;
#[cfg(any(test, feature = "test-support"))]
pub use storage::test_hooks;
pub use storage::{
    create_new, current_digest, digest_for_reset, file_digest, read_file, remove_checked,
    replace_checked, sync_directory, FileDigest, MAX_VAULT_FILE_BYTES,
};
#[cfg(any(test, feature = "test-support"))]
pub use vault::FixtureWriter;
pub use vault::{Vault, VaultChange, VaultStore};
