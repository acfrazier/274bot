//! Script runtime settings live in the shared state database. The schema-1 JSON
//! envelope is the bounded storage encoding; each `raw` inside it remains text.

use super::{
    files::{
        self, ContentDigest, ReadDocument, Rewrite, StoreKey, MAX_SCRIPT_RUNTIME_SETTINGS_BYTES,
    },
    sql::{self, Commit, Db, Loaded, SqlFailure, Staging, WaitCause},
    Cached, FileState, Queued, Rejection, Shared, State, WriteIntent,
};
use api::identity::{Cancellation, DurableTimestamp, Settlement};
use api::local_state::{
    AuditCommit, AuditOrigin, CommitAction, DomainEdit, DurableReceipt, ErrorCode, FailureReason,
    LeaseSnapshot, LocalStateDomain, RuntimeSettingsEdit, StoreVersion, ValidationReason,
};
use rusqlite::{params, Connection, TransactionBehavior};
use std::time::Instant;

const DOMAIN: LocalStateDomain = LocalStateDomain::ScriptRuntimeSettings;

pub(super) const SCHEMA: &str = "
    CREATE TABLE script_runtime_settings (
        profile TEXT NOT NULL,
        account TEXT NOT NULL,
        revision INTEGER NOT NULL,
        content TEXT NOT NULL,
        version BLOB NOT NULL CHECK (length(version) = 8),
        body BLOB NOT NULL CHECK (length(body) <= 1048576),
        digest BLOB NOT NULL CHECK (length(digest) = 32),
        omitted INTEGER NOT NULL CHECK (omitted >= 0),
        PRIMARY KEY (profile, account, revision, content)
    ) STRICT, WITHOUT ROWID;";

#[derive(Clone, Copy)]
struct Scope<'a> {
    profile: &'a str,
    account: &'a str,
    revision: i32,
    content: &'a str,
}

impl<'a> Scope<'a> {
    fn of(key: &'a StoreKey) -> Self {
        let StoreKey::ScriptRuntimeSettings {
            profile,
            account,
            revision,
            content,
        } = key
        else {
            unreachable!("runtime settings scope");
        };
        Self {
            profile,
            account,
            revision: *revision,
            content,
        }
    }
}

fn empty() -> Cached {
    Cached {
        version: StoreVersion::INITIAL,
        snapshot: LeaseSnapshot::script_runtime_settings(Vec::new()),
        at: DurableTimestamp::now(),
        preferences: None,
        refreshed_at: Instant::now(),
        digest: None,
        durable: false,
        written_len: 0,
        rewrite: Rewrite::Lossless,
    }
}

fn omitted(rewrite: Rewrite) -> usize {
    match rewrite {
        Rewrite::Lossless => 0,
        Rewrite::Refused { unreadable, lossy } => unreadable + lossy,
    }
}

fn cached(document: ReadDocument, version: StoreVersion) -> Cached {
    Cached {
        version,
        at: document.at,
        snapshot: document.snapshot,
        preferences: None,
        refreshed_at: Instant::now(),
        digest: Some(document.digest),
        durable: true,
        written_len: document.written_len,
        rewrite: document.rewrite,
    }
}

struct Body<'a> {
    version: StoreVersion,
    bytes: &'a [u8],
    digest: ContentDigest,
    omitted: usize,
}

fn write_row(conn: &Connection, scope: Scope<'_>, body: Body<'_>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO script_runtime_settings
             (profile, account, revision, content, version, body, digest, omitted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (profile, account, revision, content) DO UPDATE SET
             version = excluded.version, body = excluded.body,
             digest = excluded.digest, omitted = excluded.omitted",
        params![
            scope.profile,
            scope.account,
            scope.revision,
            scope.content,
            sql::be(body.version.get()),
            body.bytes,
            body.digest.as_slice(),
            body.omitted as i64
        ],
    )?;
    Ok(())
}

fn db_error(error: rusqlite::Error, what: &str) -> SqlFailure {
    sql::wait_of(&error).map_or_else(|| sql::refused_by(error, what), SqlFailure::Wait)
}

fn read_error(error: rusqlite::Error) -> SqlFailure {
    db_error(error, "reading a script runtime settings scope")
}

fn damaged_row() -> SqlFailure {
    SqlFailure::refused(
        FailureReason::Checksum,
        "damaged script runtime settings row",
    )
}

fn load(
    conn: &Connection,
    key: &StoreKey,
    known: Option<&Cached>,
) -> Result<Loaded<Cached>, SqlFailure> {
    let scope = Scope::of(key);
    let mut query = conn
        .prepare(
            "SELECT version, digest, omitted,
                CASE WHEN version = ?5 AND digest = ?6 THEN NULL ELSE body END
         FROM script_runtime_settings
         WHERE profile = ?1 AND account = ?2 AND revision = ?3 AND content = ?4",
        )
        .map_err(read_error)?;
    let mut rows = query
        .query(params![
            scope.profile,
            scope.account,
            scope.revision,
            scope.content,
            known.map(|cached| sql::be(cached.version.get())),
            known
                .and_then(|cached| cached.digest.as_ref())
                .map(|digest| digest.as_slice()),
        ])
        .map_err(read_error)?;
    let Some(row) = rows.next().map_err(read_error)? else {
        return Ok(Loaded {
            head: StoreVersion::INITIAL,
            observed: known
                .is_none_or(|cached| cached.digest.is_some())
                .then(empty),
        });
    };
    decode_row(key, row)
}

fn decode_row(key: &StoreKey, row: &rusqlite::Row<'_>) -> Result<Loaded<Cached>, SqlFailure> {
    let version = row
        .get_ref(0)
        .map_err(read_error)?
        .as_blob()
        .map_err(|_| damaged_row())?;
    let head = StoreVersion::from_durable(sql::decode_u64(version).ok_or_else(damaged_row)?);
    let digest = row
        .get_ref(1)
        .map_err(read_error)?
        .as_blob()
        .map_err(|_| damaged_row())?;
    let stored_omitted: i64 = row.get(2).map_err(read_error)?;
    let observed = match row.get_ref(3).map_err(read_error)? {
        rusqlite::types::ValueRef::Null => None,
        body => Some(decode_body(key, body, digest, stored_omitted, head)?),
    };
    Ok(Loaded { head, observed })
}

fn decode_body(
    key: &StoreKey,
    body: rusqlite::types::ValueRef<'_>,
    digest: &[u8],
    stored_omitted: i64,
    head: StoreVersion,
) -> Result<Cached, SqlFailure> {
    let bytes = body.as_blob().map_err(|_| damaged_row())?;
    if bytes.len() as u64 > MAX_SCRIPT_RUNTIME_SETTINGS_BYTES {
        return Err(damaged_row());
    }
    let raw = std::str::from_utf8(bytes).map_err(|_| damaged_row())?;
    let document = files::decode_runtime_settings(key, raw, DurableTimestamp::now())
        .map_err(|_| damaged_row())?;
    if document.digest.as_slice() != digest || omitted(document.rewrite) as i64 != stored_omitted {
        return Err(damaged_row());
    }
    Ok(cached(document, head))
}

impl Db {
    fn read_runtime_settings(
        &mut self,
        key: &StoreKey,
        known: Option<&Cached>,
    ) -> Result<Option<Cached>, SqlFailure> {
        self.open_for_domain()?;
        let mut result = self.read_runtime_transaction(key, known);
        self.after_failure(&mut result);
        result
    }

    fn read_runtime_transaction(
        &mut self,
        key: &StoreKey,
        known: Option<&Cached>,
    ) -> Result<Option<Cached>, SqlFailure> {
        let conn = self.conn.as_mut().ok_or_else(sql::closed)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|error| db_error(error, "starting a runtime settings read"))?;
        let observed = load(&tx, key, known)?.observed;
        tx.commit()
            .map_err(|error| db_error(error, "ending a runtime settings read"))?;
        Ok(observed)
    }
}

struct Change {
    bytes: Vec<u8>,
    snapshot: LeaseSnapshot,
    digest: ContentDigest,
}

struct Staged<'a> {
    scope: Scope<'a>,
    previous: StoreVersion,
    change: Option<Change>,
}

impl Staging for Staged<'_> {
    type Durable = Cached;
    const DOMAIN: LocalStateDomain = DOMAIN;
    const HEAD: &'static str = "script-runtime-settings";
    const ACTION: &'static str = "script-runtime-settings-write";

    fn unchanged(&self) -> bool {
        self.change.is_none()
    }
    fn digest(&self) -> ContentDigest {
        self.change.as_ref().expect("changed save").digest
    }
    fn set_version(&mut self, _: StoreVersion) {}

    fn write(&self, tx: &Connection, version: StoreVersion) -> rusqlite::Result<()> {
        let change = self.change.as_ref().expect("changed save");
        write_row(
            tx,
            self.scope,
            Body {
                version,
                bytes: &change.bytes,
                digest: change.digest,
                omitted: 0,
            },
        )
    }

    fn durable(&self, version: StoreVersion, digest: ContentDigest) -> Cached {
        let change = self.change.as_ref().expect("changed save");
        Cached {
            version,
            at: DurableTimestamp::now(),
            snapshot: change.snapshot.clone(),
            preferences: None,
            refreshed_at: Instant::now(),
            digest: Some(digest),
            durable: true,
            written_len: change.bytes.len(),
            rewrite: Rewrite::Lossless,
        }
    }
}

fn stage<'a>(
    key: &'a StoreKey,
    current: &Cached,
    edit: &RuntimeSettingsEdit,
    external: bool,
    accepted_at: StoreVersion,
) -> Result<Staged<'a>, ErrorCode> {
    if external || !edit.applies_to(current.version) {
        return Err(ErrorCode::Conflict {
            expected: edit.expected().unwrap_or(accepted_at),
            found: current.version,
        });
    }
    if matches!(current.rewrite, Rewrite::Refused { .. }) {
        return Err(ErrorCode::Failed {
            domain: DOMAIN,
            reason: FailureReason::Schema,
        });
    }
    let rows = current
        .snapshot
        .as_script_runtime_settings()
        .expect("runtime settings lease");
    let change = if let Some(rows) = files::apply_script_runtime_setting(rows, edit)? {
        let bytes =
            files::script_runtime_settings_bytes(key, &rows).map_err(|_| ErrorCode::Failed {
                domain: DOMAIN,
                reason: FailureReason::Schema,
            })?;
        if bytes.len() as u64 > MAX_SCRIPT_RUNTIME_SETTINGS_BYTES {
            return Err(ErrorCode::Validation {
                domain: DOMAIN,
                reason: ValidationReason::TooLong,
            });
        }
        Some(Change {
            digest: files::digest(&bytes),
            bytes,
            snapshot: LeaseSnapshot::script_runtime_settings(rows),
        })
    } else {
        None
    };
    Ok(Staged {
        scope: Scope::of(key),
        previous: current.version,
        change,
    })
}

impl State {
    fn adopt_runtime(&mut self, key: &StoreKey, observed: Option<Cached>) {
        super::loadouts::adopt_read(self, key, observed);
    }

    fn reject_runtime(&mut self, key: &StoreKey, rejection: Rejection) {
        if let Some(store) = self.stores.get_mut(key) {
            if matches!(store.file, FileState::Read(_)) {
                store.external += 1;
            }
            store.file = FileState::Rejected(rejection);
        }
    }
}

impl Shared {
    pub(super) fn readback_runtime(&self, db: &mut Db, key: &StoreKey) -> Option<WaitCause> {
        self.stall_read();
        let known = self
            .state
            .lock()
            .stores
            .get(key)
            .and_then(|store| match &store.file {
                FileState::Read(cached) => Some(cached.clone()),
                _ => None,
            });
        let result = db.read_runtime_settings(key, known.as_ref());
        let truncate_due = matches!(&result, Ok(Some(_))) && db.wal_truncate_due();
        let mut state = self.state.lock();
        state.truncate.due |= truncate_due;
        match result {
            Ok(observed) => state.adopt_runtime(key, observed),
            Err(SqlFailure::Wait(cause)) => return Some(cause),
            Err(SqlFailure::Refused { reason, detail }) => {
                state.reject_runtime(key, Rejection { reason, detail });
            }
        }
        state.readback_done(key);
        None
    }

    fn runtime_base(
        &self,
        key: &StoreKey,
    ) -> (Result<Cached, FailureReason>, u64, Option<StoreVersion>) {
        let state = self.state.lock();
        let store = state
            .stores
            .get(key)
            .expect("queued runtime settings scope");
        let known = match &store.file {
            FileState::Read(known) => Ok(known.clone()),
            FileState::Rejected(rejection) => Err(rejection.reason),
            FileState::Cold => unreachable!("the writer hydrates before taking a write"),
        };
        (known, store.external, state.clock)
    }

    pub(super) fn write_runtime(
        &self,
        db: &mut Db,
        key: &StoreKey,
        queued: &Queued,
    ) -> Option<WaitCause> {
        let WriteIntent::Port(DomainEdit::ScriptRuntimeSettings(edit)) = &queued.intent else {
            unreachable!("runtime settings write");
        };
        let (known, external, clock) = self.runtime_base(key);
        let known = match known {
            Ok(known) => known,
            Err(reason) => {
                self.finish(
                    key,
                    queued,
                    Settlement::Failed(ErrorCode::Failed {
                        domain: DOMAIN,
                        reason,
                    }),
                    false,
                );
                return None;
            }
        };
        let request = queued.request;
        let committed = match db.open_for_domain() {
            Ok(()) => db.commit(
                request,
                clock,
                Some(&known),
                || self.begin_sql_write(key),
                |conn| load(conn, key, Some(&known)),
                |current| {
                    stage(
                        key,
                        current,
                        edit,
                        external != queued.external
                            || current.version != known.version
                            || current.digest != known.digest,
                        queued.accepted_at,
                    )
                },
            ),
            Err(error) => Err(error),
        };
        self.settle_runtime(key, queued, edit, committed)
    }

    fn settle_runtime(
        &self,
        key: &StoreKey,
        queued: &Queued,
        edit: &RuntimeSettingsEdit,
        committed: Result<Commit<Staged<'_>>, SqlFailure>,
    ) -> Option<WaitCause> {
        let request = queued.request;
        let (settlement, changed) = match committed {
            Err(SqlFailure::Wait(cause)) => return Some(cause),
            Err(SqlFailure::Refused { reason, detail }) => {
                self.state
                    .lock()
                    .reject_runtime(key, Rejection { reason, detail });
                (
                    Settlement::Failed(ErrorCode::Failed {
                        domain: DOMAIN,
                        reason,
                    }),
                    false,
                )
            }
            Ok(Commit::Declined { code, observed, .. }) => {
                self.state.lock().adopt_runtime(key, observed);
                (Settlement::Failed(code), false)
            }
            Ok(Commit::Unresolved { detail, observed }) => {
                self.state.lock().adopt_runtime(key, observed);
                self.finish_unresolved(key, queued, super::io_failure(DOMAIN), detail);
                return None;
            }
            Ok(Commit::Abandoned) => (Settlement::Cancelled(Cancellation::Shutdown), false),
            Ok(Commit::Unchanged { staged, observed }) => {
                self.state.lock().adopt_runtime(key, observed);
                (
                    Settlement::Completed(DurableReceipt::new(
                        edit.identity().clone(),
                        staged.previous,
                        DurableTimestamp::now(),
                        Some(request),
                    )),
                    false,
                )
            }
            Ok(Commit::Committed {
                staged,
                durable,
                truncate_due,
                ..
            }) => self.commit_runtime(key, edit, request, staged.previous, durable, truncate_due),
        };
        self.finish(key, queued, settlement, changed);
        None
    }

    fn commit_runtime(
        &self,
        key: &StoreKey,
        edit: &RuntimeSettingsEdit,
        request: api::identity::RequestId,
        previous: StoreVersion,
        durable: Cached,
        truncate_due: bool,
    ) -> (api::local_state::WriteSettlement, bool) {
        let version = durable.version;
        let now = durable.at;
        {
            let mut state = self.state.lock();
            state.observe_version(version);
            state.truncate.due |= truncate_due;
            if let Some(store) = state.stores.get_mut(key) {
                store.file = FileState::Read(durable);
            }
        }
        let identity = edit.identity().clone();
        self.audit(AuditCommit::after_commit(
            identity.clone(),
            CommitAction::ScriptRuntimeSettingsWrite,
            previous,
            version,
            AuditOrigin::Submitted { request },
            now,
        ));
        (
            Settlement::Completed(DurableReceipt::new(identity, version, now, Some(request))),
            true,
        )
    }
}
