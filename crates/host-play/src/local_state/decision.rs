use std::sync::Arc;

use api::identity::{DurableTimestamp, Settlement};
use api::local_state::{
    BankHint, CommitAction, DomainEdit, ErrorCode, FailureReason, LeaseSnapshot, LoadoutEdit,
    LocalStateDomain, PreferencesEdit, StoreVersion, ValidationReason, WriteSettlement,
};

use super::adoption::Staged;
use super::bank;
use super::files::{self, ContentDigest, RenameRefusal, Rewrite, StoreKey};
use super::frontend::PreferencePatch;
use super::loadouts;
use super::store::{Cached, Queued, WriteIntent};

/// Decide `queued` against a worker-owned copy of the latest file state;
/// preference work runs after the service lock is released.
pub(crate) struct CachedDecision {
    pub(super) version: StoreVersion,
    pub(super) snapshot: Option<LeaseSnapshot>,
    pub(super) preferences: Option<files::PreferenceProjection>,
    pub(super) digest: Option<ContentDigest>,
    pub(super) durable: bool,
    pub(super) written_len: usize,
    pub(super) rewrite: Rewrite,
}

impl CachedDecision {
    pub(super) fn from_cached(cached: &Cached, domain: LocalStateDomain) -> Self {
        let needs_snapshot = domain == LocalStateDomain::LoadoutsReferences
            || (domain == LocalStateDomain::Preferences && cached.preferences.is_none());
        Self {
            version: cached.version,
            snapshot: needs_snapshot.then(|| cached.snapshot.clone()),
            preferences: cached.preferences.clone(),
            digest: cached.digest,
            durable: cached.durable,
            written_len: cached.written_len,
            rewrite: cached.rewrite,
        }
    }
}

pub(super) fn decide(
    key: &StoreKey,
    cached: &CachedDecision,
    external: u64,
    queued: &Queued,
) -> Result<Staged, WriteSettlement> {
    let domain = key.domain();
    if matches!(&queued.intent, WriteIntent::Port(_)) && external != queued.external {
        // Port edits are versioned against the observed file; preference
        // patches are member intents and rebase on the worker's latest read.
        return Err(Settlement::Failed(ErrorCode::Conflict {
            expected: queued.intent.expected().unwrap_or(queued.accepted_at),
            found: cached.version,
        }));
    }
    if let WriteIntent::Port(edit) = &queued.intent {
        if !edit.applies_to(cached.version) {
            return Err(Settlement::Failed(ErrorCode::Conflict {
                expected: edit
                    .expected()
                    .expect("a blind write applies to any version"),
                found: cached.version,
            }));
        }
    }
    if domain == LocalStateDomain::ScriptRuntimeSettings
        && matches!(&cached.rewrite, Rewrite::Refused { .. })
    {
        return Err(Settlement::Failed(ErrorCode::Failed {
            domain,
            reason: FailureReason::Schema,
        }));
    }
    let (bytes, fingerprint, snapshot, at, action, preferences) = match &queued.intent {
        WriteIntent::Port(DomainEdit::Bank(hint)) => stage_bank(hint)?,
        WriteIntent::Port(DomainEdit::Loadout(edit)) => {
            stage_loadout(edit, cached, queued, domain)?
        }
        WriteIntent::Port(DomainEdit::Preferences(edit)) => {
            stage_preferences_edit(edit, cached, domain)?
        }
        WriteIntent::Preference { patch, .. } => stage_preference_patch(patch, cached, domain)?,
        WriteIntent::Port(DomainEdit::ScriptRuntimeSettings(_) | DomainEdit::Knowledge(_)) => {
            unreachable!("this domain does not use the file writer")
        }
    };
    let (written_len, digest) = fingerprint.unwrap_or_else(|| (bytes.len(), files::digest(&bytes)));
    let unchanged = cached.durable && cached.digest == Some(digest);
    Ok(Staged {
        bytes,
        written_len,
        digest,
        snapshot,
        at,
        action,
        preferences,
        previous: cached.version,
        version: cached.version,
        unchanged,
    })
}

type StagedParts = (
    Vec<u8>,
    Option<(usize, ContentDigest)>,
    LeaseSnapshot,
    DurableTimestamp,
    CommitAction,
    Option<files::PreferenceProjection>,
);

fn stage_bank(hint: &BankHint) -> Result<StagedParts, WriteSettlement> {
    let bytes = bank::stored_bytes(hint.rows(), hint.observed_at().unix_seconds());
    let snapshot = LeaseSnapshot::bank_hints(hint.rows().to_vec())
        .expect("an admitted hint already met the row rules");
    Ok((
        bytes,
        None,
        snapshot,
        hint.observed_at(),
        CommitAction::BankHintWrite,
        None,
    ))
}

fn stage_loadout(
    edit: &LoadoutEdit,
    cached: &CachedDecision,
    queued: &Queued,
    domain: LocalStateDomain,
) -> Result<StagedParts, WriteSettlement> {
    let rows = cached
        .snapshot
        .as_ref()
        .and_then(LeaseSnapshot::as_loadouts)
        .unwrap_or(&[]);
    loadouts::check_edit_size(edit, rows, queued.growth.row_bytes).map_err(Settlement::Failed)?;
    let next = files::apply_loadout_edit(rows, edit).map_err(|refusal| {
        Settlement::Failed(match refusal {
            RenameRefusal::MissingSource => ErrorCode::Conflict {
                expected: edit.expected().unwrap_or(cached.version),
                found: cached.version,
            },
            RenameRefusal::NameTaken => ErrorCode::Validation {
                domain,
                reason: ValidationReason::DuplicateId,
            },
        })
    })?;
    let (written_len, digest) =
        files::loadouts_fingerprint(&next).map_err(|_| schema_failure(domain))?;
    if next.len() > files::MAX_LOADOUT_ROWS && next.len() > rows.len() {
        return Err(Settlement::Failed(ErrorCode::Validation {
            domain,
            reason: ValidationReason::TooManyRows,
        }));
    }
    if written_len as u64 > files::MAX_LOADOUTS_BYTES && written_len > cached.written_len {
        return Err(Settlement::Failed(ErrorCode::Validation {
            domain,
            reason: ValidationReason::TooLong,
        }));
    }
    Ok((
        Vec::new(),
        Some((written_len, digest)),
        LeaseSnapshot::loadouts(next),
        DurableTimestamp::now(),
        CommitAction::LoadoutWrite,
        None,
    ))
}

fn stage_preferences_edit(
    edit: &PreferencesEdit,
    cached: &CachedDecision,
    domain: LocalStateDomain,
) -> Result<StagedParts, WriteSettlement> {
    let before = current_preference_document(cached).ok_or_else(|| schema_failure(domain))?;
    let mut document = before.as_ref().clone();
    if files::apply_preferences_edit(&mut document, edit.changes()).is_none() {
        return Err(Settlement::Failed(ErrorCode::Validation {
            domain,
            reason: ValidationReason::Schema,
        }));
    }
    let (bytes, snapshot, projection) = stage_preference_document(document, cached, domain)?;
    Ok((
        bytes,
        None,
        snapshot,
        DurableTimestamp::now(),
        CommitAction::PreferencesWrite,
        Some(projection),
    ))
}

fn stage_preference_patch(
    patch: &PreferencePatch,
    cached: &CachedDecision,
    domain: LocalStateDomain,
) -> Result<StagedParts, WriteSettlement> {
    let before = current_preference_document(cached).ok_or_else(|| schema_failure(domain))?;
    let mut document = before.as_ref().clone();
    if apply_preference_patch(&mut document, patch).is_err() {
        return Err(Settlement::Failed(ErrorCode::Validation {
            domain,
            reason: ValidationReason::Schema,
        }));
    }
    let (bytes, snapshot, projection) = stage_preference_document(document, cached, domain)?;
    Ok((
        bytes,
        None,
        snapshot,
        DurableTimestamp::now(),
        CommitAction::PreferencesWrite,
        Some(projection),
    ))
}

fn current_preference_document(
    cached: &CachedDecision,
) -> Option<Arc<serde_json::Map<String, serde_json::Value>>> {
    cached
        .preferences
        .as_ref()
        .map(|projection| Arc::clone(&projection.document))
        .or_else(|| {
            files::preference_document(
                cached
                    .snapshot
                    .as_ref()
                    .and_then(LeaseSnapshot::as_preferences)
                    .unwrap_or(&[]),
            )
            .map(Arc::new)
        })
}

fn stage_preference_document(
    document: serde_json::Map<String, serde_json::Value>,
    cached: &CachedDecision,
    domain: LocalStateDomain,
) -> Result<(Vec<u8>, LeaseSnapshot, files::PreferenceProjection), WriteSettlement> {
    let projection = files::project_preferences(document);
    let (rows, unrepresentable) = files::preference_rows(&projection.document);
    if unrepresentable > 0 {
        return Err(Settlement::Failed(ErrorCode::Validation {
            domain,
            reason: ValidationReason::TooLong,
        }));
    }
    let bytes =
        files::preferences_bytes(&projection.document).map_err(|_| schema_failure(domain))?;
    if bytes.len() as u64 > files::MAX_PREFERENCES_BYTES && bytes.len() > cached.written_len {
        return Err(Settlement::Failed(ErrorCode::Validation {
            domain,
            reason: ValidationReason::TooLong,
        }));
    }
    Ok((bytes, LeaseSnapshot::preferences(rows), projection))
}

fn apply_preference_patch(
    document: &mut serde_json::Map<String, serde_json::Value>,
    patch: &PreferencePatch,
) -> Result<(), ()> {
    for member in &patch.members {
        let Some((leaf, parents)) = member.path.split_last() else {
            return Err(());
        };
        let Some(object) = preference_parent_mut(document, parents, member.value.is_some()) else {
            continue;
        };
        match &member.value {
            Some(value) => {
                object.insert(leaf.clone(), value.clone());
            }
            None => {
                object.remove(leaf);
            }
        }
    }
    Ok(())
}

fn preference_parent_mut<'a>(
    mut object: &'a mut serde_json::Map<String, serde_json::Value>,
    parents: &[String],
    create: bool,
) -> Option<&'a mut serde_json::Map<String, serde_json::Value>> {
    use serde_json::Value;

    for segment in parents {
        if create && !object.contains_key(segment) {
            object.insert(segment.clone(), Value::Object(serde_json::Map::new()));
        }
        let value = object.get_mut(segment)?;
        if !value.is_object() {
            if !create {
                return None;
            }
            *value = Value::Object(serde_json::Map::new());
        }
        object = value.as_object_mut()?;
    }
    Some(object)
}

pub(crate) fn schema_failure(domain: LocalStateDomain) -> WriteSettlement {
    Settlement::Failed(ErrorCode::Failed {
        domain,
        reason: FailureReason::Schema,
    })
}
