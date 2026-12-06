//! Creating an empty sealed vault and retiring a forgotten one.

use std::collections::BTreeMap;

use vault::{Vault, VaultError, VaultKey};

use super::sidecar::discard_sidecar;
use super::state::read_state;
use super::{audit, JoinError, JoinPhase, VaultTarget};
use crate::local_state::LocalStateService;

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
    write_empty_file(service, target, &key)?;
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

fn write_empty_file(
    service: &LocalStateService,
    target: &VaultTarget,
    key: &VaultKey,
) -> Result<(), JoinError> {
    let blob = vault::seal(key, target.binding(), &BTreeMap::new())?;
    vault::create_new(target.path(), &blob)?;
    service
        .mark_vault_present(target.server(), target.component())
        .map_err(|e| JoinError::sql(JoinPhase::Create, e))?;
    Ok(())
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
