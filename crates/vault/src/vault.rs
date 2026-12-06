//! The joined in-memory vault, its durable store and the profile change
//! batches a profile store commits.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[cfg(any(test, feature = "test-support"))]
use crate::format::VaultError;
use crate::format::{VaultBinding, VaultKey};
use crate::profile::Profile;

/// The joined in-memory profiles of one unlocked vault: each account's
/// credential with its `uid` and settings from the state database. The
/// AES-256 key lives in RAM (zeroized on drop) until the vault is dropped.
/// Durable writes go through the owner's profile store; staging here only
/// changes the in-memory view.
pub struct Vault {
    path: PathBuf,
    key: VaultKey,
    binding: VaultBinding,
    profiles: BTreeMap<String, Profile>,
    /// A test fixture's writer for a joined vault (both stores).
    #[cfg(any(test, feature = "test-support"))]
    fixture_writer: Option<FixtureWriter>,
}

impl Vault {
    /// A joined vault at `path`: its key, its authenticated binding and the
    /// profiles both stores agree on.
    pub fn joined(
        path: PathBuf,
        key: VaultKey,
        binding: VaultBinding,
        profiles: BTreeMap<String, Profile>,
    ) -> Self {
        Self {
            path,
            key,
            binding,
            profiles,
            #[cfg(any(test, feature = "test-support"))]
            fixture_writer: None,
        }
    }

    /// The vault file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The authenticated binding.
    pub fn binding(&self) -> &VaultBinding {
        &self.binding
    }

    /// Looks up a profile by username.
    pub fn get(&self, username: &str) -> Option<&Profile> {
        self.profiles.get(username)
    }

    /// All stored profiles (sorted by username; the map is a `BTreeMap`).
    pub fn profiles(&self) -> impl Iterator<Item = &Profile> {
        self.profiles.values()
    }

    /// A detached durable copy of this vault (same file, key and binding)
    /// for a writer that persists off the caller's thread. Once one exists,
    /// every write must go through it: [`Vault::stage_upsert`] /
    /// [`Vault::stage_remove`] change only this in-memory view.
    pub fn store(&self) -> VaultStore {
        VaultStore {
            path: self.path.clone(),
            key: self.key.clone(),
            binding: self.binding.clone(),
            profiles: self.profiles.clone(),
        }
    }

    /// Replace a profile in memory only; its durable write is the store's.
    pub fn stage_upsert(&mut self, profile: Profile) {
        self.profiles.insert(profile.username.clone(), profile);
    }

    /// Remove a profile in memory only. Returns whether it existed.
    pub fn stage_remove(&mut self, username: &str) -> bool {
        self.profiles.remove(username).is_some()
    }

    /// Put back the durable value of one profile after its write failed.
    pub fn restore(&mut self, username: &str, durable: Option<Profile>) {
        match durable {
            Some(profile) => {
                self.profiles.insert(username.to_string(), profile);
            }
            None => {
                self.profiles.remove(username);
            }
        }
    }
}

/// Fixture edits use the joined vault’s owner to persist changes.
#[cfg(any(test, feature = "test-support"))]
impl Vault {
    /// Give a joined vault the writer its fixture edits go through (the
    /// owner's profile store over both stores).
    pub fn set_fixture_writer(&mut self, writer: FixtureWriter) {
        self.fixture_writer = Some(writer);
    }

    /// Inserts or replaces a profile through the fixture’s joined writer.
    /// On error the vault is unchanged both on disk and in memory.
    pub fn upsert(&mut self, profile: Profile) -> Result<(), VaultError> {
        let change = VaultChange::Upsert(profile);
        self.persist_fixture(std::slice::from_ref(&change))?;
        if let VaultChange::Upsert(profile) = change {
            self.stage_upsert(profile);
        }
        Ok(())
    }

    /// Removes a profile by username and writes it like [`Self::upsert`].
    /// Returns false when no such profile exists.
    pub fn remove(&mut self, username: &str) -> Result<bool, VaultError> {
        if !self.profiles.contains_key(username) {
            return Ok(false);
        }
        self.persist_fixture(&[VaultChange::Remove(username.to_string())])?;
        self.stage_remove(username);
        Ok(true)
    }

    fn persist_fixture(&self, changes: &[VaultChange]) -> Result<(), VaultError> {
        let writer = self.fixture_writer.as_ref().ok_or_else(|| {
            VaultError::Corrupt("a joined vault writes through its profile store".into())
        })?;
        writer(self.store(), changes).map_err(VaultError::Corrupt)
    }
}

/// A test fixture's write of changes to both stores of a joined vault,
/// given the vault's durable copy.
#[cfg(any(test, feature = "test-support"))]
pub type FixtureWriter =
    std::sync::Arc<dyn Fn(VaultStore, &[VaultChange]) -> Result<(), String> + Send + Sync>;

/// One profile change for a profile store commit.
#[expect(
    clippy::large_enum_variant,
    reason = "Upsert is transient and small; boxing it would allocate on every profile save"
)]
#[derive(Debug, Clone, PartialEq)]
pub enum VaultChange {
    Upsert(Profile),
    Remove(String),
}

impl VaultChange {
    pub fn username(&self) -> &str {
        match self {
            Self::Upsert(profile) => &profile.username,
            Self::Remove(username) => username,
        }
    }
}

/// The durable side of a [`Vault`]: the joined profiles last made durable
/// plus the key and binding to write more. Owned by one writer; the key is
/// zeroized on drop.
pub struct VaultStore {
    path: PathBuf,
    key: VaultKey,
    binding: VaultBinding,
    profiles: BTreeMap<String, Profile>,
}

impl VaultStore {
    /// The durable value of one profile.
    pub fn get(&self, username: &str) -> Option<&Profile> {
        self.profiles.get(username)
    }

    /// Every durable profile, keyed by exact username.
    pub fn profiles(&self) -> &BTreeMap<String, Profile> {
        &self.profiles
    }

    /// The vault file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The vault key.
    pub fn key(&self) -> &VaultKey {
        &self.key
    }

    /// The authenticated binding.
    pub fn binding(&self) -> &VaultBinding {
        &self.binding
    }

    /// Record `profiles` as durable after the owner's commit of both stores.
    pub fn adopt(&mut self, profiles: BTreeMap<String, Profile>) {
        self.profiles = profiles;
    }

    /// `changes` applied in order to the durable profiles, in memory only.
    pub fn applied(&self, changes: &[VaultChange]) -> BTreeMap<String, Profile> {
        let mut next = self.profiles.clone();
        for change in changes {
            match change {
                VaultChange::Upsert(profile) => {
                    next.insert(profile.username.clone(), profile.clone());
                }
                VaultChange::Remove(username) => {
                    next.remove(username);
                }
            }
        }
        next
    }
}
