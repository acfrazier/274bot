//! Shared bank transfer helpers: hook locking, readiness checks, bank row
//! lookups and the timeouts each phase uses.

use super::TransferHooks;
use crate::bank::ops::{self, NoteIntent, SERVER_TICK_MS, TRANSFER_OBSERVED_TICK_LIMIT};
use crate::native::ActionError;
use api::snapshot::{ItemView, SnapshotView};
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const WAIT_DEFAULT_MS: f64 = 5_000.0;

pub(super) fn lock_hooks(hooks: &Mutex<TransferHooks>) -> MutexGuard<'_, TransferHooks> {
    hooks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn unavailable(message: &'static str) -> ActionError {
    ActionError::Unavailable(Arc::from(message))
}

pub(super) fn bank_open(snapshot: SnapshotView<'_>) -> bool {
    snapshot
        .bank_session()
        .is_some_and(|session| session.value.open)
}

pub(super) fn bank_ready(snapshot: SnapshotView<'_>) -> bool {
    let Some(session) = snapshot.bank_session() else {
        return false;
    };
    session.value.open
        && (snapshot.bank().is_some()
            || snapshot
                .bank_rows()
                .is_some_and(|rows| !rows.value.is_empty()))
}

/// The backpack capacity in slots, or `0` while it is unknown.
pub(super) fn pack_capacity(snapshot: SnapshotView<'_>) -> i32 {
    snapshot
        .inventory_capacity()
        .map_or(0, |capacity| i32::from(capacity.value))
}

pub(super) fn row_name(row: &ItemView) -> Option<&str> {
    row.def.name.as_deref()
}

/// Whether a bank row carries the given item name.
pub(super) fn row_has_name(row: &ItemView, name: &str) -> bool {
    row.def
        .name
        .as_deref()
        .is_some_and(|actual| ops::same_name(actual, name))
}

pub(super) fn find_bank_row<'a>(
    rows: &'a [ItemView],
    id: Option<i32>,
    name: Option<&str>,
) -> Option<&'a ItemView> {
    match (id, name) {
        (Some(id), None) => rows.iter().find(|row| row.def.id == id),
        (None, Some(name)) => rows.iter().find(|row| row_has_name(row, name)),
        _ => None,
    }
}

pub(super) fn landing_id(row: &ItemView, intent: NoteIntent) -> i32 {
    match intent {
        NoteIntent::Noted if !row.def.noted && row.def.certificate_link >= 0 => {
            row.def.certificate_link
        }
        _ => row.def.id,
    }
}

pub(super) fn withdraw_amount_action(
    rows: &[ItemView],
    name: &str,
    quantity: Option<i64>,
) -> String {
    let amount = quantity.map_or(f64::NAN, |quantity| quantity as f64);
    let count = rows
        .iter()
        .find(|row| row_has_name(row, name))
        .map_or(0.0, |row| f64::from(row.count));
    if amount >= 10.0 && amount >= count {
        "Withdraw All".to_owned()
    } else if amount >= 10.0 {
        "Withdraw 10".to_owned()
    } else {
        "Withdraw 1".to_owned()
    }
}

pub(super) fn wait_timeout(timeout_ms: Option<f64>) -> Duration {
    let millis = timeout_ms
        .filter(|millis| *millis > 0.0)
        .unwrap_or(WAIT_DEFAULT_MS);
    if !millis.is_finite() || millis >= u64::MAX as f64 {
        Duration::MAX
    } else {
        Duration::from_secs_f64(millis / 1_000.0)
    }
}

pub(super) fn close_timeout(timeout_ms: f64) -> Duration {
    Duration::from_millis(if timeout_ms > 0.0 {
        timeout_ms as u64
    } else {
        0
    })
}

pub(super) fn transfer_expired(
    started_tick: u64,
    current_tick: u64,
    started_at: Duration,
    active_now: Duration,
) -> bool {
    ops::observed_wait_expired_with_time_bound(
        started_tick,
        current_tick,
        active_now.saturating_sub(started_at)
            >= Duration::from_millis(TRANSFER_OBSERVED_TICK_LIMIT.saturating_mul(SERVER_TICK_MS)),
        TRANSFER_OBSERVED_TICK_LIMIT,
    )
}

pub(super) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value
            .as_f64()
            .is_some_and(|value| value != 0.0 && !value.is_nan()),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
