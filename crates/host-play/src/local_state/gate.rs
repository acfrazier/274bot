use api::host_log;
use api::hostlog::{Category, Level};
use api::local_state::{
    DomainEdit, ErrorCode, FailureReason, LoadoutOp, LocalStateDomain, PreferenceChange,
    StoreVersion, SubmitReceipt, ValidationReason,
};

use super::files::{self, Rewrite, StoreKey};
use super::loadouts;
use super::store::{Cached, FileState, Growth, Store, WriteIntent};
use super::{MAX_BANK_STORES, MAX_SCRIPT_RUNTIME_SETTINGS_STORES, OPERATOR_QUEUE_CAP};

/// What admission decided for a submission against a store.
pub(crate) enum Gate {
    /// Accept against the store at this version, charging this growth.
    Accept(StoreVersion, Growth),
    /// Refuse, and read the file (cold, or refused and maybe repaired).
    Hydrate(ErrorCode),
    /// Refuse as it is, visibly.
    Refuse(ErrorCode),
}

/// Admit `edit` against `store`, or refuse it: a cold or refused store is
/// read first, a store whose rows a rewrite would lose is never written, and
/// a loadouts edit is charged against the file's row and byte budget.
pub(crate) fn gate(key: &StoreKey, store: &Store, edit: &DomainEdit, mut growth: Growth) -> Gate {
    let domain = key.domain();
    let replaces_pending = pending_replacement(store, edit);
    if let Some(gate) = queue_cap_refusal(key, store, replaces_pending, domain) {
        return gate;
    }
    let cached = match store_ready(key, store, edit, domain, growth) {
        StoreReady::Cached(cached) => cached,
        StoreReady::Decided(gate) => return gate,
    };
    if matches!(key, StoreKey::ScriptRuntimeSettings { .. })
        && matches!(cached.rewrite, Rewrite::Refused { .. })
    {
        return Gate::Hydrate(ErrorCode::Failed {
            domain,
            reason: FailureReason::Schema,
        });
    }
    if let Some(gate) = preferences_refusal(edit, domain) {
        return gate;
    }
    if matches!(key, StoreKey::Loadouts | StoreKey::AccountLoadouts { .. }) {
        if let Some(gate) = charge_loadouts(cached, store, edit, domain, &mut growth) {
            return gate;
        }
    }
    Gate::Accept(cached.version, growth)
}

fn pending_replacement(store: &Store, edit: &DomainEdit) -> bool {
    match edit {
        DomainEdit::ScriptRuntimeSettings(edit) => store.queue.iter().any(|queued| {
            matches!(
                &queued.intent,
                WriteIntent::Port(DomainEdit::ScriptRuntimeSettings(pending))
                    if pending.namespace() == edit.namespace() && pending.key() == edit.key()
            )
        }),
        _ => false,
    }
}

fn change_value_malformed(change: &PreferenceChange) -> bool {
    change
        .value()
        .is_some_and(|value| serde_json::from_str::<serde_json::Value>(value).is_err())
}

fn preferences_refusal(edit: &DomainEdit, domain: LocalStateDomain) -> Option<Gate> {
    let DomainEdit::Preferences(edit) = edit else {
        return None;
    };
    if edit.changes().iter().any(change_value_malformed) {
        return Some(Gate::Refuse(ErrorCode::Validation {
            domain,
            reason: ValidationReason::Schema,
        }));
    }
    None
}

fn queue_cap_refusal(
    key: &StoreKey,
    store: &Store,
    replaces_pending: bool,
    domain: LocalStateDomain,
) -> Option<Gate> {
    if key.operator_wide() && store.queue.len() >= OPERATOR_QUEUE_CAP {
        return Some(Gate::Refuse(ErrorCode::Busy { domain }));
    }
    if matches!(
        key,
        StoreKey::ScriptRuntimeSettings { .. } | StoreKey::AccountLoadouts { .. }
    ) && store.queue.len() >= OPERATOR_QUEUE_CAP
        && !replaces_pending
    {
        return Some(Gate::Refuse(ErrorCode::Busy { domain }));
    }
    None
}

enum StoreReady<'a> {
    Cached(&'a Cached),
    Decided(Gate),
}

fn store_ready<'a>(
    key: &StoreKey,
    store: &'a Store,
    edit: &DomainEdit,
    domain: LocalStateDomain,
    growth: Growth,
) -> StoreReady<'a> {
    match &store.file {
        FileState::Cold
            if matches!(key, StoreKey::ScriptRuntimeSettings { .. })
                && edit.expected().is_none() =>
        {
            StoreReady::Decided(Gate::Accept(StoreVersion::INITIAL, growth))
        }
        FileState::Cold => StoreReady::Decided(Gate::Hydrate(ErrorCode::NotReady { domain })),
        FileState::Rejected(rejection) => StoreReady::Decided(Gate::Hydrate(ErrorCode::Failed {
            domain,
            reason: rejection.reason,
        })),
        FileState::Read(cached) => StoreReady::Cached(cached),
    }
}

fn charge_loadouts(
    cached: &Cached,
    store: &Store,
    edit: &DomainEdit,
    domain: LocalStateDomain,
    growth: &mut Growth,
) -> Option<Gate> {
    let rows = cached.snapshot.as_loadouts().unwrap_or(&[]);
    if let DomainEdit::Loadout(edit) = edit {
        let previous_bytes = match loadouts::check_edit_size(edit, rows, growth.row_bytes) {
            Ok(bytes) => bytes,
            Err(code) => return Some(Gate::Refuse(code)),
        };
        growth.bytes = growth.row_bytes.saturating_sub(previous_bytes);
        if let LoadoutOp::Upsert(loadout) = edit.op() {
            // Replacing a row does not consume another row slot.
            if rows.iter().any(|row| row.name == loadout.name) {
                growth.rows = 0;
            }
        }
    }
    let queued_rows: usize = store.queue.iter().map(|queued| queued.growth.rows).sum();
    let queued_bytes: usize = store.queue.iter().map(|queued| queued.growth.bytes).sum();
    if growth.bytes > 0
        && cached.written_len + queued_bytes + growth.bytes > files::MAX_LOADOUTS_BYTES as usize
    {
        return Some(Gate::Refuse(ErrorCode::Validation {
            domain,
            reason: ValidationReason::TooLong,
        }));
    }
    if growth.rows > 0 && rows.len() + queued_rows + growth.rows > files::MAX_LOADOUT_ROWS {
        return Some(Gate::Refuse(ErrorCode::Validation {
            domain,
            reason: ValidationReason::TooManyRows,
        }));
    }
    None
}

/// An upper bound of what `edit` adds to its file: a loadout upsert adds one
/// row, a rename replaces one, and nothing else grows a file.
pub(crate) fn growth_of(edit: &DomainEdit) -> Result<Growth, ErrorCode> {
    let DomainEdit::Loadout(edit) = edit else {
        return Ok(Growth::default());
    };
    let (loadout, rows) = match edit.op() {
        LoadoutOp::Upsert(loadout) => (loadout, 1),
        LoadoutOp::Rename { loadout, .. } => (loadout, 0),
        LoadoutOp::Remove { .. } => return Ok(Growth::default()),
    };
    let domain = LocalStateDomain::LoadoutsReferences;
    let bytes = files::row_bytes(loadout).map_err(|_| ErrorCode::Validation {
        domain,
        reason: ValidationReason::Schema,
    })?;
    Ok(Growth {
        rows,
        row_bytes: bytes,
        bytes,
    })
}

/// Refuse a submission past a budget or into a refused store, with one
/// line saying so.
pub(crate) fn refused_visibly(key: &StoreKey, code: ErrorCode) -> SubmitReceipt {
    host_log!(
        Category::Lifecycle,
        Level::Warn,
        "local state: {} submission refused: {code}",
        key.domain()
    );
    SubmitReceipt::Refused(code)
}

pub(crate) fn bounded_store_limit(key: &StoreKey) -> Option<usize> {
    match key {
        StoreKey::BankHint { .. } => Some(MAX_BANK_STORES),
        StoreKey::AccountLoadouts { .. } => Some(MAX_BANK_STORES),
        StoreKey::ScriptRuntimeSettings { .. } => Some(MAX_SCRIPT_RUNTIME_SETTINGS_STORES),
        StoreKey::Loadouts | StoreKey::Preferences => None,
    }
}

pub(crate) fn same_bounded_store_kind(left: &StoreKey, right: &StoreKey) -> bool {
    matches!(
        (left, right),
        (StoreKey::BankHint { .. }, StoreKey::BankHint { .. })
            | (
                StoreKey::ScriptRuntimeSettings { .. },
                StoreKey::ScriptRuntimeSettings { .. }
            )
            | (
                StoreKey::AccountLoadouts { .. },
                StoreKey::AccountLoadouts { .. }
            )
    )
}
