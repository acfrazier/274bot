//! Binding checks and the credential-to-row join over one loaded state.

use std::collections::BTreeMap;

use api::local_state::AccountKey;
use vault::{Credential, Profile, VaultError};

use super::{audit, JoinError, JoinPhase, VaultTarget};
use crate::local_state::{LocalStateService, ProfileRowChange, ProfileState, StoredProfile};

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

pub(super) fn read_state(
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

/// The live rows of `state` by exact username.
pub(super) fn rows_by_username(state: &ProfileState) -> BTreeMap<&str, &StoredProfile> {
    state
        .rows
        .iter()
        .map(|row| (row.username.as_str(), row))
        .collect()
}

/// Check the saved rows against the credentials, drop orphan rows, and join.
pub(super) fn join_rows(
    service: &LocalStateService,
    target: &VaultTarget,
    state: ProfileState,
    credentials: BTreeMap<String, Credential>,
) -> Result<BTreeMap<String, Profile>, JoinError> {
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
    Ok(profiles)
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

pub(super) fn account_of(server: &str, username: &str) -> Result<String, String> {
    AccountKey::try_new(server, username)
        .map(|key| key.account().to_owned())
        .map_err(|error| error.to_string())
}

pub(super) fn stored(server: &str, profile: &Profile) -> Result<StoredProfile, String> {
    Ok(StoredProfile {
        account: account_of(server, &profile.username)?,
        username: profile.username.clone(),
        uid: profile.uid,
        settings: profile.settings.clone(),
    })
}
