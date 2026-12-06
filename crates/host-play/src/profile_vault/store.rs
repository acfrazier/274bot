//! The profile writer: each save is one SQLite transaction plus, for a
//! credential change, a sealed vault replacement.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use vault::{FileDigest, Opened, Profile, VaultChange, VaultStore};

use super::audit;
use super::sidecar::{discard_sidecar, update_path};
use super::state::{account_of, stored};
use crate::local_state::{LocalStateService, ProfileRowChange, ProfileSqlError, WriteImage};

/// The profile writer's durable vault and the matching state service.
pub struct ProfileStore {
    vault: VaultStore,
    service: Arc<LocalStateService>,
    digest: Option<FileDigest>,
    blocked: bool,
}

impl ProfileStore {
    pub fn joined(vault: VaultStore, service: Arc<LocalStateService>) -> Self {
        Self {
            vault,
            service,
            digest: None,
            blocked: false,
        }
    }

    pub fn for_vault(
        vault: VaultStore,
        service: Option<Arc<LocalStateService>>,
    ) -> Result<Self, String> {
        service
            .map(|service| Self::joined(vault, service))
            .ok_or_else(|| "vault writes need the state service".into())
    }

    pub fn get(&self, username: &str) -> Option<&Profile> {
        self.vault.get(username)
    }

    /// Save a batch of profile changes in one SQLite transaction.
    pub fn commit(&mut self, changes: &[VaultChange]) -> Result<(), String> {
        let server = self.vault.binding().server();
        let next = self.vault.applied(changes);
        let mut removes = Vec::new();
        let mut upserts = Vec::new();
        let mut credentials_changed = false;
        let changed_names: BTreeSet<_> = changes.iter().map(VaultChange::username).collect();
        for name in changed_names {
            match (self.vault.get(name), next.get(name)) {
                (None, Some(new)) => {
                    credentials_changed = true;
                    upserts.push(ProfileRowChange::Add(stored(server, new)?));
                }
                (Some(_), None) => {
                    credentials_changed = true;
                    removes.push(ProfileRowChange::Remove(account_of(server, name)?));
                }
                (Some(old), Some(new)) => {
                    if old.uid != new.uid {
                        return Err(format!("Profile {name}: a uid never changes."));
                    }
                    credentials_changed |= old.password != new.password;
                    if old.settings != new.settings {
                        upserts.push(ProfileRowChange::Update(stored(server, new)?));
                    }
                }
                (None, None) => {}
            }
        }
        removes.append(&mut upserts);
        self.persist(next, removes, credentials_changed, "profile-commit")
    }

    /// Rename one profile, preserving its uid, in one SQLite transaction.
    pub fn commit_rename(&mut self, old: &str, profile: &Profile) -> Result<(), String> {
        let Some(previous) = self.vault.get(old) else {
            return Err(format!("No profile named {old}."));
        };
        if old == profile.username
            || previous.uid != profile.uid
            || self.vault.get(&profile.username).is_some()
        {
            return Err("The rename must select a free name and keep the same uid.".into());
        }
        let server = self.vault.binding().server();
        let rows = vec![
            ProfileRowChange::Remove(account_of(server, old)?),
            ProfileRowChange::Add(stored(server, profile)?),
        ];
        let next = self.vault.applied(&[
            VaultChange::Remove(old.into()),
            VaultChange::Upsert(profile.clone()),
        ]);
        self.persist(next, rows, true, "profile-rename")
    }

    fn persist(
        &mut self,
        next: BTreeMap<String, Profile>,
        changes: Vec<ProfileRowChange>,
        credentials_changed: bool,
        action: &str,
    ) -> Result<(), String> {
        if self.blocked {
            return Err("Unlock the vault again before saving profiles.".into());
        }
        if changes.is_empty() && !credentials_changed {
            return Ok(());
        }
        let binding = self.vault.binding();
        let server = binding.server();
        let _guard = self
            .service
            .lock_profile_vault(server)
            .map_err(|e| e.to_string())?;
        let Some(before) = self.ready_digest(server)? else {
            self.blocked = true;
            return Err("Unlock the vault again before saving profiles.".into());
        };
        let replacement = if credentials_changed {
            Some(self.write_replacement(&next, before)?)
        } else {
            None
        };
        let count = changes.len();
        if let Err(error) = self.service.apply_profile_changes(
            server,
            binding.component(),
            changes,
            replacement.as_ref().map(|(_, image)| *image),
        ) {
            return Err(self.fail_rows(&error, replacement.is_some()));
        }
        self.publish(replacement, before)?;
        audit(
            self.vault.binding().server(),
            action,
            format_args!("rows={count}"),
        );
        self.vault.adopt(next);
        Ok(())
    }

    /// Replace the vault file once its rows committed. Without a replacement
    /// the file is unchanged and `before` still names it.
    fn publish(
        &mut self,
        replacement: Option<(Vec<u8>, WriteImage)>,
        before: FileDigest,
    ) -> Result<(), String> {
        let Some((bytes, image)) = replacement else {
            self.digest = Some(before);
            return Ok(());
        };
        if let Err(error) = vault::replace_checked(self.vault.path(), &bytes, &before) {
            self.blocked = true;
            return Err(error.to_string());
        }
        discard_sidecar(&self.service, self.vault.binding().server());
        self.digest = Some(image.after);
        Ok(())
    }

    /// The digest of the vault file the next write replaces, checked against
    /// what this store last saw.
    fn before_digest(&self) -> Result<FileDigest, String> {
        match self.digest {
            Some(digest) => {
                if vault::current_digest(self.vault.path()).map_err(|e| e.to_string())?
                    != Some(digest)
                {
                    return Err("The vault changed. Unlock it again before saving.".into());
                }
                Ok(digest)
            }
            None => {
                let (bytes, digest) =
                    vault::read_file(self.vault.path()).map_err(|e| e.to_string())?;
                let Opened::Sealed {
                    binding: found,
                    credentials,
                } = vault::authenticate_with_key(&bytes, self.vault.key())
                    .map_err(|e| e.to_string())?;
                if &found != self.vault.binding()
                    || credentials != vault::credentials_of(self.vault.profiles())
                {
                    return Err("The vault changed. Unlock it again before saving.".into());
                }
                Ok(digest)
            }
        }
    }

    /// Settle a row write the database did not apply. A refusal drops the
    /// sidecar; anything else blocks saves until unlock.
    fn fail_rows(&mut self, error: &ProfileSqlError, has_sidecar: bool) -> String {
        if matches!(error, ProfileSqlError::Refused(_)) {
            if has_sidecar {
                discard_sidecar(&self.service, self.vault.binding().server());
            }
        } else {
            // Only unlock can resolve an uncertain result or stale snapshot.
            self.blocked = true;
        }
        error.to_string()
    }

    /// The digest the next write replaces, or `None` when the saved binding
    /// row does not match the vault and only unlock can resume saving.
    fn ready_digest(&self, server: &str) -> Result<Option<FileDigest>, String> {
        let before = self.before_digest()?;
        let component = self.vault.binding().component();
        let Some(row) = self
            .service
            .profile_binding(server)
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        let ready = row.component == component
            && row.reset_image.is_none()
            && row.image.is_none_or(|image| image.after == before);
        Ok(ready.then_some(before))
    }

    /// Seal the replacement vault and write it to the private sidecar.
    fn write_replacement(
        &self,
        next: &BTreeMap<String, Profile>,
        before: FileDigest,
    ) -> Result<(Vec<u8>, WriteImage), String> {
        let server = self.vault.binding().server();
        let path = update_path(&self.service, server);
        let bytes = vault::seal(
            self.vault.key(),
            self.vault.binding(),
            &vault::credentials_of(next),
        )
        .map_err(|e| e.to_string())?;
        vault::write_private_file(&path, &bytes).map_err(|e| e.to_string())?;
        vault::sync_directory(&path).map_err(|e| e.to_string())?;
        let image = WriteImage {
            before,
            after: vault::file_digest(&bytes),
        };
        Ok((bytes, image))
    }
}
