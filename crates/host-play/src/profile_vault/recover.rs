//! Missing-row recovery: create default rows for credentials that lack one.

use std::collections::BTreeMap;

use vault::{Credential, FileDigest, Opened, ProfileSettings, VaultBinding, VaultError};

use super::state::{account_of, read_state, rows_by_username};
use super::{audit, JoinError, JoinPhase, VaultTarget, FIRST_UID};
use crate::local_state::{LocalStateService, ProfileRowChange, ProfileState, StoredProfile};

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
    check_defaults_binding(target, &binding)?;
    let _guard = service
        .lock_profile_vault(target.server())
        .map_err(|e| JoinError::sql(JoinPhase::Prepare, e))?;
    if vault::current_digest(target.path())? != Some(digest) {
        return Err(VaultError::Changed(target.path().to_path_buf()).into());
    }
    let state = read_state(service, target)?;
    if pending_write(&state, digest) {
        return Err(JoinError::refused(
            JoinPhase::Prepare,
            "Unlock the vault before recovering profiles.",
        ));
    }
    let missing = missing_rows(&state, &credentials);
    if missing.is_empty() {
        return Ok(format!(
            "Every credential of {} has its saved settings row; nothing was changed.",
            target.server()
        ));
    }
    if !confirm(&recovery_question(target, missing.len())) {
        return Ok("Recovery was not confirmed; nothing was changed.".into());
    }
    let count = create_defaults(service, target, &state, &missing)?;
    Ok(format!(
        "Created {count} default settings row(s) for {}. Their original settings and uids \
         were not recoverable.",
        target.server()
    ))
}

fn recovery_question(target: &VaultTarget, missing: usize) -> String {
    format!(
        "{missing} credential(s) of {} have no saved settings row. Recovery creates them with product \
         defaults and fresh uids; their original settings and uids are lost. Surviving rows \
         are kept. Type yes to create {missing} default row(s):",
        target.server(),
    )
}

/// Commit one default row per missing credential and audit the count.
fn create_defaults(
    service: &LocalStateService,
    target: &VaultTarget,
    state: &ProfileState,
    missing: &[&str],
) -> Result<usize, JoinError> {
    let new_rows = default_rows(target, missing, next_fresh_uid(state)?)?;
    let count = new_rows.len();
    service
        .apply_profile_changes(target.server(), target.component(), new_rows, None)
        .map_err(|error| JoinError::sql(JoinPhase::Commit, error))?;
    audit(
        target.server(),
        "profile-recover-defaults",
        format_args!("rows={count} version=1"),
    );
    Ok(count)
}

fn check_defaults_binding(target: &VaultTarget, binding: &VaultBinding) -> Result<(), JoinError> {
    if binding == target.binding() {
        return Ok(());
    }
    Err(JoinError::refused(
        JoinPhase::Binding,
        format!(
            "The vault at {} was sealed for server {}, not {}. Defaults are never applied \
             to a mismatched vault. Nothing was changed.",
            target.path().display(),
            binding.server(),
            target.server()
        ),
    ))
}

/// A pending write or reset must finish through unlock before recovery.
fn pending_write(state: &ProfileState, digest: FileDigest) -> bool {
    let Some(row) = &state.binding else {
        return false;
    };
    row.reset_image.is_some() || row.image.is_some_and(|image| image.after != digest)
}

/// The credential names with no saved row, in credential order.
fn missing_rows<'a>(
    state: &ProfileState,
    credentials: &'a BTreeMap<String, Credential>,
) -> Vec<&'a str> {
    let rows = rows_by_username(state);
    credentials
        .keys()
        .map(String::as_str)
        .filter(|name| !rows.contains_key(name))
        .collect()
}

/// The first uid no row of this server has used or will reuse.
fn next_fresh_uid(state: &ProfileState) -> Result<i32, JoinError> {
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
    i32::try_from(first).map_err(|_| {
        JoinError::refused(
            JoinPhase::Prepare,
            "No fresh uid is left for this server. Nothing was changed.",
        )
    })
}

fn default_rows(
    target: &VaultTarget,
    missing: &[&str],
    mut next_uid: i32,
) -> Result<Vec<ProfileRowChange>, JoinError> {
    let mut new_rows = Vec::with_capacity(missing.len());
    for name in missing {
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
    Ok(new_rows)
}
