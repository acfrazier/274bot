//! Join sealed credentials to profile settings in SQLite.
//!
//! A credential write first syncs its sealed replacement to a private sidecar.
//! One transaction saves the settings and records the replacement digest. Only
//! then is the vault replaced. After a stop, authenticated unlock publishes
//! the sidecar only if the committed digest names it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use api::host_log;
use api::hostlog::{Category, Level};
use api::local_state::AccountKey;
use vault::{
    Credential, FileDigest, Opened, Profile, ProfileSettings, Vault, VaultBinding, VaultChange,
    VaultError, VaultKey, VaultStore,
};

use crate::local_state::{
    LocalStateService, ProfileRowChange, ProfileSqlError, ProfileState, StoredProfile, WriteImage,
};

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

/// The binding refusal for `state` and `target`, if any.
fn binding_refusal(state: &ProfileState, target: &VaultTarget) -> Option<JoinError> {
    if let Some(binding) = &state.binding {
        if binding.component != target.component() {
            return Some(JoinError::refused(
                JoinPhase::Binding,
                crate::local_state::binding_mismatch(
                    target.server(),
                    target.component(),
                    &binding.component,
                ),
            ));
        }
    }
    match &state.component_server {
        Some(owner) if owner != target.server() => Some(JoinError::refused(
            JoinPhase::Binding,
            crate::local_state::component_taken(target.server(), target.component(), owner),
        )),
        _ => None,
    }
}

fn read_state(
    service: &LocalStateService,
    target: &VaultTarget,
) -> Result<ProfileState, JoinError> {
    let state = service
        .profile_state(target.server(), target.component())
        .map_err(|error| JoinError::sql(JoinPhase::Binding, error))?;
    if let Some(refusal) = binding_refusal(&state, target) {
        return Err(refusal);
    }
    Ok(state)
}

fn update_path(service: &LocalStateService, server: &str) -> PathBuf {
    service
        .root()
        .state_dir()
        .join(format!("{server}.vault-next"))
}

fn discard_sidecar(service: &LocalStateService, server: &str) {
    // Once the replacement is durable, a leftover encrypted sidecar is harmless.
    let _ = std::fs::remove_file(update_path(service, server));
}

fn settle_image(
    service: &LocalStateService,
    target: &VaultTarget,
    key: &VaultKey,
    image: WriteImage,
    actual: FileDigest,
) -> Result<Option<Opened>, JoinError> {
    if actual == image.after {
        vault::sync_directory(target.path()).map_err(VaultError::Io)?;
        discard_sidecar(service, target.server());
        return Ok(None);
    }
    if actual != image.before {
        return Err(VaultError::Changed(target.path().to_path_buf()).into());
    }
    let (replacement, digest) = vault::read_file(&update_path(service, target.server()))?;
    if digest != image.after {
        return Err(JoinError::refused(
            JoinPhase::Verify,
            "The saved vault update does not match the database. Restore the paired backup.",
        ));
    }
    let opened = vault::authenticate_with_key(&replacement, key)?;
    let Opened::Sealed { binding, .. } = &opened;
    if binding != target.binding() {
        return Err(JoinError::refused(
            JoinPhase::Binding,
            "The saved vault update has a different binding.",
        ));
    }
    vault::replace_checked(target.path(), &replacement, &actual)?;
    discard_sidecar(service, target.server());
    audit(
        target.server(),
        "vault-update-settled",
        format_args!("resumed=1"),
    );
    Ok(Some(opened))
}

/// Authenticate a sealed vault and join its credentials to the saved profiles.
pub fn unlock(
    service: &LocalStateService,
    target: &VaultTarget,
    passphrase: &str,
) -> Result<Vault, JoinError> {
    let (bytes, digest) = match vault::read_file(target.path()) {
        Ok(image) => image,
        Err(error @ VaultError::NotFound(_)) => {
            let state = read_state(service, target)?;
            if state.binding.is_some_and(|b| b.reset_image.is_some()) {
                let _guard = service
                    .lock_profile_vault(target.server())
                    .map_err(|e| JoinError::sql(JoinPhase::Reset, e))?;
                if vault::current_digest(target.path())?.is_none() {
                    vault::sync_directory(target.path()).map_err(VaultError::Io)?;
                    service
                        .finish_reset(target.server(), target.component())
                        .map_err(|e| JoinError::sql(JoinPhase::Reset, e))?;
                }
            }
            return Err(error.into());
        }
        Err(error) => return Err(error.into()),
    };
    // Refuse a wrong passphrase or older format before opening saved state.
    let (key, opened) = vault::authenticate(&bytes, passphrase)?;
    drop(bytes);
    let Opened::Sealed {
        binding,
        credentials,
    } = opened;
    if &binding != target.binding() {
        return Err(JoinError::refused(
            JoinPhase::Binding,
            format!(
                "The vault at {} was sealed for server {} (vault {:?}), not {} (vault {:?}).",
                target.path().display(),
                binding.server(),
                binding.component(),
                target.server(),
                target.component(),
            ),
        ));
    }
    let _guard = service
        .lock_profile_vault(target.server())
        .map_err(|e| JoinError::sql(JoinPhase::Binding, e))?;
    if vault::current_digest(target.path())? != Some(digest) {
        return Err(VaultError::Changed(target.path().to_path_buf()).into());
    }
    let state = read_state(service, target)?;
    let Some(binding) = &state.binding else {
        return Err(JoinError::refused(JoinPhase::Join, format!(
            "The state database has no saved settings for {}. Restore the paired backup or run 'state vault recover --defaults --profile {}'.",
            target.server(), target.server(),
        )));
    };
    if let Some(reset_image) = binding.reset_image {
        if reset_image != digest {
            return Err(JoinError::refused(
                JoinPhase::Reset,
                "The vault file changed during reset. Confirm reset again.",
            ));
        }
        service
            .cancel_reset(target.server(), target.component())
            .map_err(|e| JoinError::sql(JoinPhase::Reset, e))?;
    }
    let credentials = if let Some(image) = binding.image {
        match settle_image(service, target, &key, image, digest)? {
            Some(Opened::Sealed { credentials, .. }) => credentials,
            None => credentials,
        }
    } else {
        credentials
    };
    if binding.absent_ok {
        vault::sync_directory(target.path()).map_err(VaultError::Io)?;
        service
            .mark_vault_present(target.server(), target.component())
            .map_err(|e| JoinError::sql(JoinPhase::Join, e))?;
    }
    let rows = rows_by_username(&state);
    let missing: Vec<_> = credentials
        .keys()
        .filter(|name| !rows.contains_key(name.as_str()))
        .collect();
    if !missing.is_empty() {
        return Err(JoinError::refused(JoinPhase::Join, format!(
            "{} credential(s) of {} have no saved settings row. Restore the paired backup or run 'state vault recover --defaults --profile {}'.",
            missing.len(), target.server(), target.server(),
        )));
    }
    // A 0.3.0 create or delete could stop with a row but no credential.
    let orphans: Vec<_> = state
        .rows
        .iter()
        .filter(|row| !credentials.contains_key(&row.username))
        .map(|row| ProfileRowChange::Remove(row.account.clone()))
        .collect();
    if !orphans.is_empty() {
        vault::sync_directory(target.path()).map_err(VaultError::Io)?;
        service
            .apply_profile_changes(target.server(), target.component(), orphans, None)
            .map_err(|e| JoinError::sql(JoinPhase::Join, e))?;
    }
    let profiles = join(state, credentials);
    audit(
        target.server(),
        "vault-join",
        format_args!("profiles={}", profiles.len()),
    );
    Ok(Vault::joined(
        target.path().to_path_buf(),
        key,
        target.binding().clone(),
        profiles,
    ))
}

/// Unlock the target, or explicitly create it when its file is absent.
pub fn open_or_create(
    service: &LocalStateService,
    target: &VaultTarget,
    passphrase: &str,
) -> Result<Vault, JoinError> {
    match unlock(service, target, passphrase) {
        Err(JoinError::Vault(VaultError::NotFound(_))) => create(service, target, passphrase),
        other => other,
    }
}

/// Create an empty sealed vault and record its binding.
pub fn create(
    service: &LocalStateService,
    target: &VaultTarget,
    passphrase: &str,
) -> Result<Vault, JoinError> {
    vault::check_new_passphrase(passphrase)?;
    let _guard = service
        .lock_profile_vault(target.server())
        .map_err(|e| JoinError::sql(JoinPhase::Create, e))?;
    if target.path().exists() {
        return Err(VaultError::AlreadyExists(target.path().to_path_buf()).into());
    }
    service
        .bind_created(target.server(), target.component())
        .map_err(|e| JoinError::sql(JoinPhase::Create, e))?;
    let key = VaultKey::create(passphrase)?;
    let blob = vault::seal(&key, target.binding(), &BTreeMap::new())?;
    vault::create_new(target.path(), &blob)?;
    service
        .mark_vault_present(target.server(), target.component())
        .map_err(|e| JoinError::sql(JoinPhase::Create, e))?;
    audit(
        target.server(),
        "vault-create",
        format_args!("credentials=0"),
    );
    Ok(Vault::joined(
        target.path().to_path_buf(),
        key,
        target.binding().clone(),
        BTreeMap::new(),
    ))
}

/// What a confirmed reset did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetOutcome {
    /// The confirmed file was deleted and the rows retired.
    Deleted,
    /// No file was there; the rows were retired.
    AlreadyAbsent,
}

/// Remove the confirmed vault and retire its settings without reusing uids.
pub fn reset(service: &LocalStateService, target: &VaultTarget) -> Result<ResetOutcome, JoinError> {
    let digest = vault::digest_for_reset(target.path())?;
    let _guard = service
        .lock_profile_vault(target.server())
        .map_err(|e| JoinError::sql(JoinPhase::Reset, e))?;
    read_state(service, target)?;
    if let Some(digest) = digest {
        service
            .prepare_reset(target.server(), target.component(), digest)
            .map_err(|e| JoinError::sql(JoinPhase::Reset, e))?;
        vault::remove_checked(target.path(), &digest)?;
    } else {
        vault::sync_directory(target.path()).map_err(VaultError::Io)?;
    }
    service
        .finish_reset(target.server(), target.component())
        .map_err(|e| JoinError::sql(JoinPhase::Reset, e))?;
    discard_sidecar(service, target.server());
    audit(
        target.server(),
        "vault-reset",
        format_args!("deleted={}", digest.is_some()),
    );
    Ok(if digest.is_some() {
        ResetOutcome::Deleted
    } else {
        ResetOutcome::AlreadyAbsent
    })
}

/// The live rows of `state` by exact username.
fn rows_by_username(state: &ProfileState) -> BTreeMap<&str, &StoredProfile> {
    state
        .rows
        .iter()
        .map(|row| (row.username.as_str(), row))
        .collect()
}

fn join(
    state: ProfileState,
    mut credentials: BTreeMap<String, Credential>,
) -> BTreeMap<String, Profile> {
    state
        .rows
        .into_iter()
        .filter_map(|row| {
            let credential = credentials.remove(&row.username)?;
            Some((
                row.username,
                Profile {
                    username: credential.username,
                    password: credential.password,
                    uid: row.uid,
                    settings: row.settings,
                },
            ))
        })
        .collect()
}

fn account_of(server: &str, username: &str) -> Result<String, String> {
    AccountKey::try_new(server, username)
        .map(|key| key.account().to_owned())
        .map_err(|error| error.to_string())
}

fn stored(server: &str, profile: &Profile) -> Result<StoredProfile, String> {
    Ok(StoredProfile {
        account: account_of(server, &profile.username)?,
        username: profile.username.clone(),
        uid: profile.uid,
        settings: profile.settings.clone(),
    })
}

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
        for name in changes
            .iter()
            .map(VaultChange::username)
            .collect::<BTreeSet<_>>()
        {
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
        let before = match self.digest {
            Some(digest) => {
                if vault::current_digest(self.vault.path()).map_err(|e| e.to_string())?
                    != Some(digest)
                {
                    return Err("The vault changed. Unlock it again before saving.".into());
                }
                digest
            }
            None => {
                let (bytes, digest) =
                    vault::read_file(self.vault.path()).map_err(|e| e.to_string())?;
                let Opened::Sealed {
                    binding: found,
                    credentials,
                } = vault::authenticate_with_key(&bytes, self.vault.key())
                    .map_err(|e| e.to_string())?;
                if &found != binding || credentials != vault::credentials_of(self.vault.profiles())
                {
                    return Err("The vault changed. Unlock it again before saving.".into());
                }
                digest
            }
        };
        let ready = self
            .service
            .profile_binding(server)
            .map_err(|error| error.to_string())?
            .is_some_and(|row| {
                row.component == binding.component()
                    && row.reset_image.is_none()
                    && row.image.is_none_or(|image| image.after == before)
            });
        if !ready {
            self.blocked = true;
            return Err("Unlock the vault again before saving profiles.".into());
        }
        let path = update_path(&self.service, server);
        let replacement = if credentials_changed {
            let bytes = vault::seal(self.vault.key(), binding, &vault::credentials_of(&next))
                .map_err(|e| e.to_string())?;
            vault::write_private_file(&path, &bytes).map_err(|e| e.to_string())?;
            vault::sync_directory(&path).map_err(|e| e.to_string())?;
            let image = WriteImage {
                before,
                after: vault::file_digest(&bytes),
            };
            Some((bytes, image))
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
            if matches!(error, ProfileSqlError::Refused(_)) {
                if replacement.is_some() {
                    discard_sidecar(&self.service, server);
                }
            } else {
                // Only unlock can resolve an uncertain result or stale snapshot.
                self.blocked = true;
            }
            return Err(error.to_string());
        }
        if let Some((bytes, image)) = replacement {
            if let Err(error) = vault::replace_checked(self.vault.path(), &bytes, &before) {
                self.blocked = true;
                return Err(error.to_string());
            }
            discard_sidecar(&self.service, server);
            self.digest = Some(image.after);
        } else {
            self.digest = Some(before);
        }
        audit(server, action, format_args!("rows={count}"));
        self.vault.adopt(next);
        Ok(())
    }
}

/// Missing-row recovery (`state vault recover --defaults --profile
/// <server>`): authenticate the configured vault's binding, then create only
/// the rows its credentials lack with product defaults and fresh uids.
/// Refused for a pending write or reset, a legacy vault, or a vault bound
/// elsewhere. `confirm` sees the count and the loss before any write.
pub fn recover_defaults(
    service: &LocalStateService,
    target: &VaultTarget,
    passphrase: &str,
    confirm: &dyn Fn(&str) -> bool,
) -> Result<String, JoinError> {
    let (bytes, digest) = vault::read_file(target.path())?;
    let (_, opened) = vault::authenticate(&bytes, passphrase)?;
    let Opened::Sealed {
        binding,
        credentials,
    } = opened;
    if &binding != target.binding() {
        return Err(JoinError::refused(
            JoinPhase::Binding,
            format!(
                "The vault at {} was sealed for server {}, not {}. Defaults are never applied \
                 to a mismatched vault. Nothing was changed.",
                target.path().display(),
                binding.server(),
                target.server()
            ),
        ));
    }
    let _guard = service
        .lock_profile_vault(target.server())
        .map_err(|e| JoinError::sql(JoinPhase::Prepare, e))?;
    if vault::current_digest(target.path())? != Some(digest) {
        return Err(VaultError::Changed(target.path().to_path_buf()).into());
    }
    let state = read_state(service, target)?;
    if state.binding.as_ref().is_some_and(|row| {
        row.reset_image.is_some() || row.image.is_some_and(|image| image.after != digest)
    }) {
        return Err(JoinError::refused(
            JoinPhase::Prepare,
            "Unlock the vault before recovering profiles.",
        ));
    }
    let rows = rows_by_username(&state);
    let missing: Vec<&str> = credentials
        .keys()
        .map(String::as_str)
        .filter(|name| !rows.contains_key(name))
        .collect();
    if missing.is_empty() {
        return Ok(format!(
            "Every credential of {} has its saved settings row; nothing was changed.",
            target.server()
        ));
    }
    let question = format!(
        "{} credential(s) of {} have no saved settings row. Recovery creates them with product \
         defaults and fresh uids; their original settings and uids are lost. Surviving rows \
         are kept. Type yes to create {} default row(s):",
        missing.len(),
        target.server(),
        missing.len()
    );
    if !confirm(&question) {
        return Ok("Recovery was not confirmed; nothing was changed.".into());
    }
    // Above every uid this server ever stored (the binding's high-water,
    // which a missing or deleted row never lowers) and every surviving row.
    let high = state.binding.as_ref().map_or(0, |binding| binding.uid_high);
    let surviving = state
        .rows
        .iter()
        .map(|row| i64::from(row.uid))
        .max()
        .unwrap_or(0);
    let first = high
        .max(surviving)
        .saturating_add(1)
        .max(i64::from(FIRST_UID));
    let mut next_uid = i32::try_from(first).map_err(|_| {
        JoinError::refused(
            JoinPhase::Prepare,
            "No fresh uid is left for this server. Nothing was changed.",
        )
    })?;
    let mut new_rows = Vec::with_capacity(missing.len());
    for name in &missing {
        let account = account_of(target.server(), name)
            .map_err(|reason| JoinError::refused(JoinPhase::Prepare, reason))?;
        new_rows.push(ProfileRowChange::Add(StoredProfile {
            account,
            username: (*name).to_string(),
            uid: next_uid,
            settings: ProfileSettings::default(),
        }));
        next_uid = next_uid.saturating_add(1);
    }
    let count = new_rows.len();
    service
        .apply_profile_changes(target.server(), target.component(), new_rows, None)
        .map_err(|error| JoinError::sql(JoinPhase::Commit, error))?;
    audit(
        target.server(),
        "profile-recover-defaults",
        format_args!("rows={count} version=1"),
    );
    Ok(format!(
        "Created {count} default settings row(s) for {}. Their original settings and uids \
         were not recoverable.",
        target.server()
    ))
}

/// The first profile uid (the 274M base).
pub const FIRST_UID: i32 = 274_000_001;

/// Sealed vault fixtures backed by their own real state service.
#[cfg(any(test, feature = "test-support"))]
pub fn create_fixture(path: &Path, passphrase: &str) -> Result<Vault, JoinError> {
    create_fixture_in(&fixture_service(path), "fixture", path, passphrase)
}

/// Seed an isolated fixture under the same state root and server as its caller.
#[cfg(any(test, feature = "test-support"))]
pub fn create_fixture_in(
    service: &Arc<LocalStateService>,
    server: &str,
    path: &Path,
    passphrase: &str,
) -> Result<Vault, JoinError> {
    create(service, &VaultTarget::new(server, path)?, passphrase)
        .map(|vault| fixture_writer(Arc::clone(service), vault))
}

/// Reopen a fixture over its real state service.
#[cfg(any(test, feature = "test-support"))]
pub fn unlock_fixture(path: &Path, passphrase: &str) -> Result<Vault, JoinError> {
    let service = fixture_service(path);
    unlock(&service, &VaultTarget::new("fixture", path)?, passphrase)
        .map(|vault| fixture_writer(service, vault))
}

#[cfg(any(test, feature = "test-support"))]
pub fn fixture_service(path: &Path) -> Arc<LocalStateService> {
    let root =
        crate::local_state::StateRoot::new(path.parent().unwrap_or(Path::new(".")).to_path_buf());
    LocalStateService::open_process(root)
}

#[cfg(any(test, feature = "test-support"))]
fn fixture_writer(service: Arc<LocalStateService>, mut vault: Vault) -> Vault {
    vault.set_fixture_writer(Arc::new(move |store, changes| {
        ProfileStore::joined(store, Arc::clone(&service)).commit(changes)
    }));
    vault
}

#[cfg(test)]
#[path = "profile_vault_tests.rs"]
mod tests;
