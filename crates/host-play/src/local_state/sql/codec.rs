//! Value encodings and the failure and detail texts the database layer reports.

use super::*;

/// A full u64 as the fixed-width big-endian BLOB the schema stores.
pub(in crate::local_state) fn be(value: u64) -> [u8; 8] {
    value.to_be_bytes()
}

pub(in crate::local_state) fn decode_u64(raw: &[u8]) -> Option<u64> {
    <[u8; 8]>::try_from(raw).ok().map(u64::from_be_bytes)
}

/// One saved-state info line of a ledger action (import, defaults after a
/// quarantine, reimport, export, recovery).
pub(in crate::local_state) fn audit_line(
    action: &str,
    previous: StoreVersion,
    version: StoreVersion,
    detail: &str,
) -> String {
    format!(
        "audit domain=preferences profile=operator account=operator action={action} \
         origin=import {previous}→{version} at={}; preferences: {detail}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    )
}

/// The recovery refusal (plan §5.5): stop every process for the root, then
/// one of the explicit recovery commands of each named binary.
pub(in crate::local_state) fn recover_text(
    display: &str,
    cause: &str,
    frontend: Frontend,
) -> String {
    let mut text = format!(
        "Preferences refused at {display:?}: {cause}. Stop all 274bot processes for this root."
    );
    for bin in frontend.binaries() {
        text.push_str(&format!(
            " Run '{bin} state preferences recover --source \"<private-valid-json>\"' or '{bin} \
             state preferences recover --defaults'."
        ));
    }
    text.push_str(
        " Recovery only replaces preferences in a healthy database. Restore the paired state backup if the database is damaged.",
    );
    text
}

/// The refusal of preferences whose first read panicked (a contained writer
/// job): the cause the panic carried (bounded, on one line) and the way
/// out. Nothing was written by the refusal; a later open reads the database
/// again.
pub(in crate::local_state) fn first_read_panicked(root: &StateRoot, message: &str) -> Arc<str> {
    let cause: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    Arc::from(format!(
        "Preferences refused at {:?}: reading them stopped unexpectedly ({cause}). Nothing is \
         saved over them in this run. Restart 274bot to read them again; if it stops again, the \
         log line \"reading preferences panicked\" names the cause.",
        root.database_file().display().to_string()
    ))
}

pub(in crate::local_state) fn closed() -> SqlFailure {
    SqlFailure::refused(
        FailureReason::Dirty,
        "the preferences database is not open; it reopens on the next read",
    )
}

/// The wait an SQLite error asks for, when it is lock contention.
pub(in crate::local_state) fn wait_of(error: &rusqlite::Error) -> Option<WaitCause> {
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            Some(WaitCause::Busy)
        }
        _ => None,
    }
}

/// A store refusal for an SQLite error during `what`: corruption names the
/// recovery path, anything else its cause.
pub(in crate::local_state) fn refused_by(error: rusqlite::Error, what: &str) -> SqlFailure {
    let reason = match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase) => {
            FailureReason::Checksum
        }
        _ => FailureReason::Io,
    };
    SqlFailure::refused(reason, format!("{what}: {error}"))
}

/// A statement failure inside a save, after rollback.
pub(in crate::local_state) fn statement_failure(
    error: &rusqlite::Error,
    domain: LocalStateDomain,
) -> ErrorCode {
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DiskFull | rusqlite::ErrorCode::TooBig) => {
            ErrorCode::Validation {
                domain,
                reason: api::local_state::ValidationReason::TooLong,
            }
        }
        _ => ErrorCode::Failed {
            domain,
            reason: FailureReason::Io,
        },
    }
}

/// What a save says when the disk error at its COMMIT left its outcome
/// unknown (plan §4.2): the COMMIT may have reached the disk, so the save is
/// never said not to be saved, and never retried. `reopening` is why the
/// database could not be reopened to look for the save's row, or `None` when
/// it reopened and held none.
pub(in crate::local_state) fn unresolved_detail(
    error: &dyn std::fmt::Display,
    reopening: Option<&str>,
) -> Arc<str> {
    let then = match reopening {
        None => "it was not retried, and the preferences show what the database holds".to_owned(),
        Some(cause) => format!(
            "it was not retried, and the database could not be reopened to check it \
             ({cause}); the preferences show what the database holds once it opens"
        ),
    };
    Arc::from(format!(
        "the save's outcome is unknown after a disk error at COMMIT ({error}); {then}"
    ))
}
/// Why a database job did not run now. Each is retried at the delayed
/// intervals until the request's deadline, never waited for on the writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::local_state) enum WaitCause {
    /// Another process of this product holds the preferences guard.
    Guard,
    /// SQLite answered `SQLITE_BUSY`/`SQLITE_LOCKED`: another connection
    /// holds the write lock.
    Busy,
    /// The WAL cannot take another transaction until an idle reset: a
    /// reader keeps the TRUNCATE from completing.
    Wal,
    /// An explicit maintenance command holds the root exclusive.
    Maintenance,
}

impl WaitCause {
    /// What a pending save shows, and the cause a save that reaches its
    /// deadline fails with.
    pub(in crate::local_state) fn text(self) -> &'static str {
        match self {
            Self::Guard => "Preferences not saved: another 274bot process is saving preferences.",
            Self::Busy => {
                "Preferences not saved: another writer holds the preferences database lock."
            }
            Self::Wal => "Preferences not saved: waiting for a SQLite reader to release the WAL.",
            Self::Maintenance => {
                "Preferences not saved: a maintenance command (export or recovery) holds this root."
            }
        }
    }

    /// The cause alone, for a sentence that is not about a save that was
    /// not saved ("another writer holds the preferences database lock").
    pub(in crate::local_state) fn reason(self) -> &'static str {
        let text = self.text();
        text.strip_prefix("Preferences not saved: ")
            .unwrap_or(text)
            .trim_end_matches('.')
    }
}

/// The durable preference document at one version, as the writer holds it.
#[derive(Debug, Clone)]
pub(in crate::local_state) struct Durable {
    pub(in crate::local_state) version: StoreVersion,
    pub(in crate::local_state) projection: files::PreferenceProjection,
    pub(in crate::local_state) digest: ContentDigest,
    pub(in crate::local_state) len: usize,
}

impl Durable {
    pub(in crate::local_state) fn parse(
        version: StoreVersion,
        body: &[u8],
    ) -> Result<Self, SqlFailure> {
        let Ok(Value::Object(document)) = serde_json::from_slice::<Value>(body) else {
            return Err(SqlFailure::refused(
                FailureReason::Checksum,
                "the stored preferences document is not a JSON object",
            ));
        };
        Ok(Self {
            version,
            projection: files::project_preferences(document),
            digest: files::digest(body),
            len: body.len(),
        })
    }
}
