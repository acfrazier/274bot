//! Authenticated unlock: check the sealed binding, settle any pending write,
//! and join the credentials to the saved rows.

use std::collections::BTreeMap;

use vault::{Credential, FileDigest, Opened, Vault, VaultBinding, VaultError, VaultKey};

use super::create::create;
use super::sidecar::{discard_sidecar, update_path};
use super::state::{join_rows, read_state};
use super::{audit, JoinError, JoinPhase, VaultTarget};
use crate::local_state::{LocalStateService, ProfileState, WriteImage};

/// Authenticate a sealed vault and join its credentials to the saved profiles.
pub fn unlock(
    service: &LocalStateService,
    target: &VaultTarget,
    passphrase: &str,
) -> Result<Vault, JoinError> {
    let (bytes, digest) = match vault::read_file(target.path()) {
        Ok(image) => image,
        Err(error @ VaultError::NotFound(_)) => {
            finish_missing_reset(service, target)?;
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
    check_sealed_binding(target, &binding)?;
    let _guard = service
        .lock_profile_vault(target.server())
        .map_err(|e| JoinError::sql(JoinPhase::Binding, e))?;
    ensure_unchanged(target, digest)?;
    let state = read_state(service, target)?;
    let credentials = settle_bound(service, target, &key, &state, credentials, digest)?;
    let profiles = join_rows(service, target, state, credentials)?;
    Ok(Vault::joined(
        target.path().to_path_buf(),
        key,
        target.binding().clone(),
        profiles,
    ))
}

/// The file must still be the one authenticated, under the lock.
fn ensure_unchanged(target: &VaultTarget, digest: FileDigest) -> Result<(), JoinError> {
    if vault::current_digest(target.path())? != Some(digest) {
        return Err(VaultError::Changed(target.path().to_path_buf()).into());
    }
    Ok(())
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

/// A reset whose file is already gone finishes its retirement here.
fn finish_missing_reset(
    service: &LocalStateService,
    target: &VaultTarget,
) -> Result<(), JoinError> {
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
    Ok(())
}

fn check_sealed_binding(target: &VaultTarget, binding: &VaultBinding) -> Result<(), JoinError> {
    if binding == target.binding() {
        return Ok(());
    }
    Err(JoinError::refused(
        JoinPhase::Binding,
        format!(
            "The vault at {} was sealed for server {} (vault {:?}), not {} (vault {:?}).",
            target.path().display(),
            binding.server(),
            binding.component(),
            target.server(),
            target.component(),
        ),
    ))
}

/// Apply the saved binding's pending reset, settle, and absent-file state,
/// returning the credentials to join.
fn settle_bound(
    service: &LocalStateService,
    target: &VaultTarget,
    key: &VaultKey,
    state: &ProfileState,
    credentials: BTreeMap<String, Credential>,
    digest: FileDigest,
) -> Result<BTreeMap<String, Credential>, JoinError> {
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
        match settle_image(service, target, key, image, digest)? {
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
    Ok(credentials)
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
