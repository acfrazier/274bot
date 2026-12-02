//! Profile settings and vault bindings on the state service's SQLite writer.

use std::collections::BTreeMap;
use std::sync::mpsc;

use rusqlite::{limits::Limit, params, Connection, OptionalExtension, Transaction};
use vault::{FileDigest, ProfileSettings};

use super::sql::{self, Db, SqlFailure};
use super::*;

const PROFILE_SQL_TIMEOUT: Duration = Duration::from_secs(60);
const SETTINGS_MAX: usize = (sql::PROFILE_PAGES * sql::PAGE_SIZE) as usize;

pub(super) const SCHEMA: &str = "
CREATE TABLE vault_binding (
    server TEXT PRIMARY KEY CHECK (length(server) BETWEEN 1 AND 64),
    component TEXT NOT NULL UNIQUE CHECK (length(component) BETWEEN 1 AND 255),
    absent_ok INTEGER NOT NULL CHECK (absent_ok IN (0, 1)),
    uid_high INTEGER NOT NULL DEFAULT 0 CHECK (uid_high >= 0),
    image_before BLOB CHECK (image_before IS NULL OR length(image_before) = 32),
    image_after BLOB CHECK (image_after IS NULL OR length(image_after) = 32),
    reset_image BLOB CHECK (reset_image IS NULL OR length(reset_image) = 32),
    CHECK ((image_before IS NULL) = (image_after IS NULL))
) STRICT, WITHOUT ROWID;
CREATE TABLE profile_row (
    server TEXT NOT NULL REFERENCES vault_binding(server),
    account TEXT NOT NULL CHECK (length(account) BETWEEN 1 AND 12),
    username TEXT NOT NULL CHECK (length(username) BETWEEN 1 AND 12),
    uid INTEGER NOT NULL,
    settings BLOB NOT NULL,
    PRIMARY KEY (server, account)
) STRICT, WITHOUT ROWID;
";

/// Why a profile database operation did not complete.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileSqlError {
    /// The database refused the operation; the detail names the remedy.
    #[error("{0}")]
    Refused(String),
    /// The durable rows may differ from the unlocked profile snapshot.
    #[error("{0}")]
    NeedsUnlock(String),
    /// No result was received; the writer may not have run.
    #[error("{0}")]
    Unavailable(String),
}

#[derive(Debug)]
pub(crate) struct BindingRow {
    pub component: String,
    pub absent_ok: bool,
    pub uid_high: i64,
    pub image: Option<WriteImage>,
    pub reset_image: Option<FileDigest>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct WriteImage {
    pub before: FileDigest,
    pub after: FileDigest,
}

#[derive(PartialEq)]
pub(crate) struct StoredProfile {
    pub account: String,
    pub username: String,
    pub uid: i32,
    pub settings: ProfileSettings,
}

pub(crate) struct ProfileState {
    pub binding: Option<BindingRow>,
    pub component_server: Option<String>,
    pub rows: Vec<StoredProfile>,
}

pub(crate) enum ProfileRowChange {
    Add(StoredProfile),
    Update(StoredProfile),
    Remove(String),
}

fn damaged() -> SqlFailure {
    SqlFailure::refused(
        FailureReason::Checksum,
        "The stored profile rows are damaged. Restore the paired state backup.",
    )
}

fn db_error(error: rusqlite::Error, what: &str) -> SqlFailure {
    sql::wait_of(&error).map_or_else(|| sql::refused_by(error, what), SqlFailure::Wait)
}

/// One profile database operation on the writer's connection.
type ProfileOp = Box<dyn FnMut(&mut Db) -> Result<(), SqlFailure> + Send>;

/// One queued profile database operation and its caller's reply.
pub(super) struct ProfileJob {
    run: Mutex<ProfileOp>,
    fail: Box<dyn Fn(String) + Send + Sync>,
    pub(super) retry: Retry,
    pub(super) what: &'static str,
}

impl ProfileJob {
    /// Run the job once on the writer: `Some` asks to retry later.
    pub(super) fn run(&self, db: &mut Db) -> Option<sql::WaitCause> {
        let mut run = self.run.lock();
        match run(db) {
            Ok(()) => None,
            Err(SqlFailure::Wait(cause)) => Some(cause),
            Err(SqlFailure::Refused { detail, .. }) => {
                (self.fail)(detail.to_string());
                None
            }
        }
    }

    /// Settle the caller with `text`: the job will not run.
    pub(super) fn fail(&self, text: String) {
        (self.fail)(text);
    }
}

impl LocalStateService {
    pub(crate) fn lock_profile_vault(&self, server: &str) -> Result<impl Sized, ProfileSqlError> {
        let path = self.root().state_dir().join(format!("{server}.vault-next"));
        // On first use, admit the database before creating the vault lock.
        if !files::lock_path(&path).exists() {
            self.profile_sql("opening the profile store", |_| Ok(()))?;
        }
        files::try_lock_for_write(&path)
            .map_err(|error| {
                ProfileSqlError::Unavailable(format!("Cannot lock the vault writer: {error}"))
            })?
            .ok_or_else(|| {
                ProfileSqlError::Unavailable(
                    "Another process is updating this vault; try again".into(),
                )
            })
    }

    /// Run `op` on the writer's connection and wait for its result. The
    /// caller's thread blocks (an unlock, the profile writer, a maintenance
    /// command); a frame or slot thread never calls this. A busy database is
    /// retried at the delayed intervals until the preference deadline.
    pub(super) fn profile_sql<T: Send + 'static>(
        &self,
        what: &'static str,
        op: impl FnMut(&mut Db) -> Result<T, SqlFailure> + Send + 'static,
    ) -> Result<T, ProfileSqlError> {
        let answer = self.submit_profile_sql(what, op)?;
        answer
            .recv_timeout(PROFILE_SQL_TIMEOUT)
            .unwrap_or_else(|_| {
                Err(ProfileSqlError::Unavailable(format!(
                    "{what}: the state service did not answer"
                )))
            })
    }

    /// Queue `op` on the single writer connection without waiting for its result.
    /// Callers poll the returned receiver later without blocking the frame or UI
    /// thread. A busy database retries without blocking the owner thread.
    pub(super) fn submit_profile_sql<T: Send + 'static>(
        &self,
        what: &'static str,
        mut op: impl FnMut(&mut Db) -> Result<T, SqlFailure> + Send + 'static,
    ) -> Result<mpsc::Receiver<Result<T, ProfileSqlError>>, ProfileSqlError> {
        self.submit_profile_sql_mapped(what, move |db| op(db).map(Ok), |error| error)
    }

    /// Queue `op` on the single writer connection and map service errors into `E`
    /// before sending on the reply channel.
    pub(super) fn submit_profile_sql_mapped<T, E>(
        &self,
        what: &'static str,
        mut op: impl FnMut(&mut Db) -> Result<Result<T, E>, SqlFailure> + Send + 'static,
        map_err: impl Fn(ProfileSqlError) -> E + Send + Sync + 'static,
    ) -> Result<mpsc::Receiver<Result<T, E>>, E>
    where
        T: Send + 'static,
        E: Send + 'static,
    {
        let map_err = Arc::new(map_err);
        let (reply, answer) = mpsc::sync_channel::<Result<T, E>>(1);
        let done = reply.clone();
        let map_run = Arc::clone(&map_err);
        let map_fail = Arc::clone(&map_err);
        let job = ProfileJob {
            run: Mutex::new(Box::new(move |db: &mut Db| {
                let mut result = db.open_for_domain().and_then(|()| op(db));
                db.after_failure(&mut result);
                match result {
                    Ok(value) => {
                        let _ = done.try_send(value);
                        Ok(())
                    }
                    Err(SqlFailure::Wait(cause)) => Err(SqlFailure::Wait(cause)),
                    Err(SqlFailure::Refused { reason, detail }) => {
                        let error = if reason == FailureReason::Dirty {
                            ProfileSqlError::NeedsUnlock(detail.to_string())
                        } else {
                            ProfileSqlError::Refused(detail.to_string())
                        };
                        let _ = done.try_send(Err(map_run(error)));
                        Ok(())
                    }
                }
            })),
            fail: Box::new(move |text| {
                let _ = reply.try_send(Err(map_fail(ProfileSqlError::Unavailable(text))));
            }),
            retry: Retry::default(),
            what,
        };
        let mut state = self.shared.state.lock();
        if state.profile_jobs.len() >= OPERATOR_QUEUE_CAP {
            return Err(map_err(ProfileSqlError::Unavailable(format!(
                "{what}: the state owner queue is full; retry when pending work completes"
            ))));
        }
        if state.shutdown || !self.shared.start_writer(&mut state) {
            return Err(map_err(ProfileSqlError::Unavailable(format!(
                "{what}: the state service has stopped"
            ))));
        }
        state.profile_jobs.push_back(job);
        self.shared.wake.notify_one();
        Ok(answer)
    }

    pub(crate) fn profile_state(
        &self,
        server: &str,
        component: &str,
    ) -> Result<ProfileState, ProfileSqlError> {
        let (server, component) = (server.to_string(), component.to_string());
        self.profile_sql("reading profile rows", move |db| {
            let conn = db.conn.as_ref().ok_or_else(sql::closed)?;
            let tx = conn
                .unchecked_transaction()
                .map_err(|e| db_error(e, "reading profiles"))?;
            let state = with_settings_limit(&tx, || read_state(&tx, &server, &component))?;
            tx.commit()
                .map_err(|e| db_error(e, "ending the profile read"))?;
            Ok(state)
        })
    }

    pub(crate) fn profile_binding(
        &self,
        server: &str,
    ) -> Result<Option<BindingRow>, ProfileSqlError> {
        let server = server.to_owned();
        self.profile_sql("reading the vault binding", move |db| {
            binding_of(db.conn.as_ref().ok_or_else(sql::closed)?, &server)
        })
    }

    pub(crate) fn bind_created(
        &self,
        server: &str,
        component: &str,
    ) -> Result<(), ProfileSqlError> {
        self.binding_write(
            server,
            component,
            "binding a new vault",
            |tx, server, component| match binding_of(tx, server)? {
                Some(binding) if binding.absent_ok && binding.reset_image.is_none() => Ok(()),
                Some(_) => Err(SqlFailure::refused(
                    FailureReason::Dirty,
                    "The vault file is missing. Restore it or reset the vault first.",
                )),
                None => insert_binding(tx, server, component),
            },
        )
    }

    pub(crate) fn mark_vault_present(
        &self,
        server: &str,
        component: &str,
    ) -> Result<(), ProfileSqlError> {
        self.binding_write(server, component, "recording a vault", |tx, server, _| {
            tx.execute(
                "UPDATE vault_binding SET absent_ok = 0 WHERE server = ?1",
                [server],
            )
            .map_err(|e| db_error(e, "recording a vault"))?;
            Ok(())
        })
    }

    pub(crate) fn cancel_reset(
        &self,
        server: &str,
        component: &str,
    ) -> Result<(), ProfileSqlError> {
        self.binding_write(
            server,
            component,
            "cancelling a vault reset",
            |tx, server, _| {
                tx.execute(
                    "UPDATE vault_binding SET reset_image = NULL WHERE server = ?1",
                    [server],
                )
                .map_err(|e| db_error(e, "cancelling a vault reset"))?;
                Ok(())
            },
        )
    }

    pub(crate) fn prepare_reset(
        &self,
        server: &str,
        component: &str,
        digest: FileDigest,
    ) -> Result<(), ProfileSqlError> {
        self.binding_write(
            server,
            component,
            "preparing a vault reset",
            move |tx, server, component| {
                insert_binding(tx, server, component)?;
                tx.execute(
                    "UPDATE vault_binding SET reset_image = ?2 WHERE server = ?1",
                    params![server, digest],
                )
                .map_err(|e| db_error(e, "preparing a vault reset"))?;
                Ok(())
            },
        )
    }

    pub(crate) fn finish_reset(
        &self,
        server: &str,
        component: &str,
    ) -> Result<(), ProfileSqlError> {
        let (server, component) = (server.to_owned(), component.to_owned());
        self.profile_sql("resetting profile rows", move |db| {
            write(db, "resetting profile rows", sql::DB_TOTAL_PAGES, |tx| {
                check_binding(tx, &server, &component)?;
                insert_binding(tx, &server, &component)?;
                tx.execute("DELETE FROM profile_row WHERE server = ?1", [&server])
                    .map_err(|e| db_error(e, "resetting profile rows"))?;
                tx.execute("UPDATE vault_binding SET absent_ok = 1, image_before = NULL,                             image_after = NULL, reset_image = NULL WHERE server = ?1", [&server])
                    .map_err(|e| db_error(e, "clearing the vault binding image"))?;
                Ok(())
            })
        })
    }

    fn binding_write(
        &self,
        server: &str,
        component: &str,
        what: &'static str,
        f: impl Fn(&Transaction<'_>, &str, &str) -> Result<(), SqlFailure> + Send + 'static,
    ) -> Result<(), ProfileSqlError> {
        let (server, component) = (server.to_owned(), component.to_owned());
        self.profile_sql(what, move |db| {
            write(db, what, 16, |tx| {
                check_binding(tx, &server, &component)?;
                f(tx, &server, &component)
            })
        })
    }

    pub(crate) fn apply_profile_changes(
        &self,
        server: &str,
        component: &str,
        changes: Vec<ProfileRowChange>,
        image: Option<WriteImage>,
    ) -> Result<(), ProfileSqlError> {
        let (server, component) = (server.to_owned(), component.to_owned());
        let encoded = changes
            .into_iter()
            .map(|change| match change {
                ProfileRowChange::Add(row) => EncodedRow::from(row).map(RowChange::Add),
                ProfileRowChange::Update(row) => EncodedRow::from(row).map(RowChange::Update),
                ProfileRowChange::Remove(account) => Ok(RowChange::Remove(account)),
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.profile_sql("saving profile rows", move |db| {
            write(db, "saving profile rows", sql::DB_TOTAL_PAGES, |tx| with_settings_limit(tx, || {
                check_binding(tx, &server, &component)?;
                insert_binding(tx, &server, &component)?;
                let binding = binding_of(tx, &server)?.ok_or_else(damaged)?;
                if binding.reset_image.is_some() || image.zip(binding.image).is_some_and(|(next, current)| next.before != current.after) {
                    return Err(SqlFailure::refused(FailureReason::Dirty, "The vault changed. Unlock it again before saving."));
                }
                let mut uid_high = binding.uid_high;
                for change in &encoded {
                    let altered = match change {
                        RowChange::Remove(account) => tx.execute(
                            "DELETE FROM profile_row WHERE server = ?1 AND account = ?2", params![server, account]),
                        RowChange::Add(row) => {
                            uid_high = uid_high.max(i64::from(row.uid));
                            tx.execute(
                                "INSERT INTO profile_row (server, account, username, uid, settings) VALUES (?1, ?2, ?3, ?4, ?5)",
                                params![server, row.account, row.username, row.uid, row.settings])
                        }
                        RowChange::Update(row) => tx.execute(
                            "UPDATE profile_row SET settings = ?5 WHERE server = ?1 AND account = ?2 AND username = ?3 AND uid = ?4",
                            params![server, row.account, row.username, row.uid, row.settings]),
                    }.map_err(|e| db_error(e, "saving a profile row"))?;
                    if altered != 1 {
                        return Err(SqlFailure::refused(FailureReason::Dirty, "A saved profile changed. Unlock the vault again."));
                    }
                }
                if let Some(image) = image {
                    tx.execute("UPDATE vault_binding SET uid_high = ?2, image_before = ?3, image_after = ?4 WHERE server = ?1",
                        params![server, uid_high, image.before, image.after])
                        .map_err(|e| db_error(e, "recording the committed vault image"))?;
                } else if uid_high != binding.uid_high {
                    tx.execute("UPDATE vault_binding SET uid_high = ?2 WHERE server = ?1", params![server, uid_high])
                        .map_err(|e| db_error(e, "recording the profile uid high-water"))?;
                }
                Ok(())
            }))
        })
    }
}

struct EncodedRow {
    account: String,
    username: String,
    uid: i32,
    settings: Vec<u8>,
}

impl EncodedRow {
    fn from(row: StoredProfile) -> Result<Self, ProfileSqlError> {
        let settings = serde_json::to_vec(&row.settings)
            .map_err(|_| ProfileSqlError::Refused("Could not encode profile settings.".into()))?;
        if settings.len() > SETTINGS_MAX {
            return Err(ProfileSqlError::Refused(
                "The profile settings exceed the database size limit.".into(),
            ));
        }
        Ok(Self {
            account: row.account,
            username: row.username,
            uid: row.uid,
            settings,
        })
    }
}

enum RowChange {
    Add(EncodedRow),
    Update(EncodedRow),
    Remove(String),
}

/// Begin a write under the product guard with `pages` reserved, run `f`,
/// and commit.
fn write<T>(
    db: &mut Db,
    what: &str,
    pages: u64,
    f: impl FnOnce(&Transaction<'_>) -> Result<T, SqlFailure>,
) -> Result<T, SqlFailure> {
    let guard = db.guard()?;
    let conn = db.conn.as_mut().ok_or_else(sql::closed)?;
    let tx =
        sql::begin_write_reserved(conn, &db.root, &guard, what, pages.min(sql::WAL_MAX_FRAMES))?;
    let value = f(&tx)?;
    tx.commit().map_err(|error| {
        sql::wait_of(&error).map_or_else(
            || {
                SqlFailure::refused(
                    FailureReason::Dirty,
                    format!("{what}: commit outcome is unknown ({error}). Unlock the vault again."),
                )
            },
            SqlFailure::Wait,
        )
    })?;
    drop(guard);
    Ok(value)
}

fn with_settings_limit<T>(
    conn: &Connection,
    f: impl FnOnce() -> Result<T, SqlFailure>,
) -> Result<T, SqlFailure> {
    let limit = Limit::SQLITE_LIMIT_LENGTH;
    let previous = conn
        .set_limit(limit, SETTINGS_MAX as i32 + 4096)
        .map_err(|e| db_error(e, "setting the profile row limit"))?;
    let result = f();
    conn.set_limit(limit, previous)
        .map_err(|e| db_error(e, "restoring the row limit"))?;
    result
}

fn read_state(
    conn: &Connection,
    server: &str,
    component: &str,
) -> Result<ProfileState, SqlFailure> {
    let binding = binding_of(conn, server)?;
    let component_server = component_owner(conn, component)?;
    let mut query = conn
        .prepare("SELECT account, username, uid, settings FROM profile_row WHERE server = ?1")
        .map_err(|e| db_error(e, "reading profile rows"))?;
    let mut records = query
        .query([server])
        .map_err(|e| db_error(e, "reading profile rows"))?;
    let mut rows = Vec::new();
    while let Some(row) = records
        .next()
        .map_err(|e| db_error(e, "reading profile rows"))?
    {
        let bytes = row
            .get_ref(3)
            .map_err(|_| damaged())?
            .as_blob()
            .map_err(|_| damaged())?;
        rows.push(StoredProfile {
            account: row.get(0).map_err(|_| damaged())?,
            username: row.get(1).map_err(|_| damaged())?,
            uid: row.get(2).map_err(|_| damaged())?,
            settings: serde_json::from_slice(bytes).map_err(|_| damaged())?,
        });
    }
    Ok(ProfileState {
        binding,
        component_server,
        rows,
    })
}

fn binding_of(conn: &Connection, server: &str) -> Result<Option<BindingRow>, SqlFailure> {
    conn.query_row(
        "SELECT component, absent_ok, uid_high, image_before, image_after, reset_image FROM vault_binding WHERE server = ?1",
        [server], |row| {
            let before: Option<FileDigest> = row.get(3)?;
            let after: Option<FileDigest> = row.get(4)?;
            Ok(BindingRow {
                component: row.get(0)?,
                absent_ok: row.get(1)?,
                uid_high: row.get(2)?,
                image: before.zip(after).map(|(before, after)| WriteImage { before, after }),
                reset_image: row.get(5)?,
            })
        }).optional().map_err(|e| db_error(e, "reading the vault binding"))
}

fn insert_binding(tx: &Connection, server: &str, component: &str) -> Result<(), SqlFailure> {
    tx.execute("INSERT INTO vault_binding (server, component, absent_ok) VALUES (?1, ?2, 1) ON CONFLICT(server) DO NOTHING", params![server, component])
        .map_err(|e| db_error(e, "binding the vault"))?;
    Ok(())
}

fn component_owner(tx: &Connection, component: &str) -> Result<Option<String>, SqlFailure> {
    tx.query_row(
        "SELECT server FROM vault_binding WHERE component = ?1",
        params![component],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| db_error(error, "reading the vault binding"))
}

fn check_binding(tx: &Connection, server: &str, component: &str) -> Result<(), SqlFailure> {
    let refuse = |detail| SqlFailure::refused(FailureReason::Identity, detail);
    if let Some(binding) = binding_of(tx, server)? {
        if binding.component != component {
            return Err(refuse(binding_mismatch(
                server,
                component,
                &binding.component,
            )));
        }
    }
    if let Some(owner) = component_owner(tx, component)? {
        if owner != server {
            return Err(refuse(component_taken(server, component, &owner)));
        }
    }
    Ok(())
}

/// The refusal for a server whose configured component is not its binding.
pub fn binding_mismatch(server: &str, configured: &str, bound: &str) -> String {
    format!(
        "Server profile {server} is bound to vault component {bound:?}, but its configuration \
         names {configured:?}. Restore the configured binding (vault {bound:?}) in the server \
         roster. Nothing was opened or changed."
    )
}

/// The refusal for a component another server is bound to.
pub fn component_taken(server: &str, component: &str, owner: &str) -> String {
    format!(
        "Vault component {component:?} is bound to server profile {owner}, not {server}. \
         Restore the configured binding in the server roster. Nothing was opened or changed."
    )
}

/// Reassemble only the rows 0.3.0 would join, including a published pending
/// rename or mixed save. No vault is rewritten by the schema migration.
pub(super) fn migrate_v8(tx: &Transaction<'_>, root: &StateRoot) -> Result<(), SqlFailure> {
    let migration = |e| db_error(e, "upgrading 0.3.0 profile storage");
    let pending_resets = settle_v8(tx, root)?;
    tx.execute_batch("ALTER TABLE profile_row RENAME TO profile_row_v8; ALTER TABLE vault_binding RENAME TO vault_binding_v8;")
        .map_err(migration)?;
    tx.execute_batch(SCHEMA).map_err(migration)?;
    tx.execute_batch(
        "INSERT INTO vault_binding (server, component, absent_ok, uid_high)
        SELECT server, component, absent_ok, uid_high FROM vault_binding_v8;
        DELETE FROM profile_setting WHERE row NOT IN (
           SELECT r.id FROM profile_row_v8 r JOIN vault_binding_v8 b USING (server)
           WHERE r.state = 'active' AND r.generation = b.generation
        );",
    )
    .map_err(migration)?;
    for (server, component, digest) in pending_resets {
        insert_binding(tx, &server, &component)?;
        tx.execute(
            "UPDATE vault_binding SET reset_image = ?2 WHERE server = ?1",
            params![server, digest],
        )
        .map_err(migration)?;
    }
    let mut query = tx.prepare("SELECT r.id, r.server, r.account, r.username, r.uid FROM profile_row_v8 r
        JOIN vault_binding_v8 b USING (server) WHERE r.state = 'active' AND r.generation = b.generation")
        .map_err(migration)?;
    let mut rows = query.query([]).map_err(migration)?;
    let mut parts = tx
        .prepare(
            "SELECT part, chunk, body FROM profile_setting WHERE row = ?1 ORDER BY part, chunk",
        )
        .map_err(migration)?;
    while let Some(row) = rows.next().map_err(migration)? {
        let id: i64 = row.get(0).map_err(migration)?;
        let settings = decode_v8(&mut parts, id)?;
        let bytes = serde_json::to_vec(&settings).map_err(|_| damaged())?;
        if bytes.len() > SETTINGS_MAX {
            return Err(damaged());
        }
        tx.execute("DELETE FROM profile_setting WHERE row = ?1", [id])
            .map_err(migration)?;
        tx.execute(
            "INSERT INTO profile_row VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                row.get::<_, String>(1).map_err(migration)?,
                row.get::<_, String>(2).map_err(migration)?,
                row.get::<_, String>(3).map_err(migration)?,
                row.get::<_, i32>(4).map_err(migration)?,
                bytes,
            ],
        )
        .map_err(migration)?;
    }
    drop(rows);
    drop(parts);
    drop(query);
    tx.execute_batch("DROP TABLE profile_setting; DROP TABLE profile_row_v8; DROP TABLE vault_pending; DROP TABLE vault_binding_v8;")
        .map_err(migration)
}

fn decode_v8(query: &mut rusqlite::Statement<'_>, id: i64) -> Result<ProfileSettings, SqlFailure> {
    let migration = |e| db_error(e, "reading 0.3.0 profile settings");
    let mut rows = query.query([id]).map_err(migration)?;
    let mut parts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut previous: Option<(String, i64)> = None;
    while let Some(row) = rows.next().map_err(migration)? {
        let part: String = row.get(0).map_err(migration)?;
        let chunk: i64 = row.get(1).map_err(migration)?;
        let expected = previous
            .as_ref()
            .filter(|(name, _)| name == &part)
            .map_or(0, |(_, index)| index + 1);
        if chunk != expected {
            return Err(damaged());
        }
        let body = row
            .get_ref(2)
            .map_err(migration)?
            .as_blob()
            .map_err(|_| damaged())?;
        parts
            .entry(part.clone())
            .or_default()
            .extend_from_slice(body);
        previous = Some((part, chunk));
    }
    let base = parts.remove("").ok_or_else(damaged)?;
    let mut settings: ProfileSettings = serde_json::from_slice(&base).map_err(|_| damaged())?;
    for (name, bytes) in parts {
        let key = name.strip_prefix("bag:").ok_or_else(damaged)?;
        let bag = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
        settings.script_settings.insert(key.to_owned(), bag);
    }
    Ok(settings)
}

fn settle_v8(
    tx: &Transaction<'_>,
    root: &StateRoot,
) -> Result<Vec<(String, String, FileDigest)>, SqlFailure> {
    let migration = |e| db_error(e, "settling a 0.3.0 vault write");
    let mut query = tx.prepare("SELECT p.server, p.kind, p.old_digest, p.new_digest, p.old_row, p.new_row,
             coalesce(s.vault, b.component) FROM vault_pending p
             LEFT JOIN vault_binding b USING (server) LEFT JOIN server_profile s ON s.name_key = p.server
             ORDER BY p.server, p.kind = 'reset' DESC").map_err(migration)?;
    let mut rows = query.query([]).map_err(migration)?;
    let mut pending_resets = Vec::new();
    let mut completed_reset = None;
    while let Some(row) = rows.next().map_err(migration)? {
        let server: String = row.get(0).map_err(migration)?;
        if completed_reset.as_deref() == Some(server.as_str()) {
            continue;
        }
        let kind: String = row.get(1).map_err(migration)?;
        let before: Option<FileDigest> = row.get(2).map_err(migration)?;
        let after: Option<FileDigest> = row.get(3).map_err(migration)?;
        let old_id: Option<i64> = row.get(4).map_err(migration)?;
        let new_id: Option<i64> = row.get(5).map_err(migration)?;
        let component: Option<String> = row.get(6).map_err(migration)?;
        let refuse = || {
            SqlFailure::refused(
                FailureReason::Dirty,
                format!(
                    "Finish the pending vault write for {server} in 274bot 0.3.0 before upgrading."
                ),
            )
        };
        let component = component.ok_or_else(refuse)?;
        vault::VaultBinding::new(&server, &component).map_err(|_| refuse())?;
        let path = root.path().join(&component);
        let actual = vault::current_digest(&path).map_err(|_| refuse())?;
        if kind == "reset" {
            match (actual, before) {
                // Keep the reset pending until an authenticated unlock or reconfirmed reset.
                (Some(actual), Some(before)) if actual == before => {
                    pending_resets.push((server, component, before));
                }
                (None, previous) => {
                    if previous.is_some() {
                        vault::sync_directory(&path).map_err(|_| refuse())?;
                    }
                    tx.execute(
                        "INSERT INTO vault_binding (server, component, origin, generation, absent_ok)
                         VALUES (?1, ?2, 'reset', 1 + max(
                             coalesce((SELECT max(generation) FROM profile_row WHERE server = ?1), 0),
                             coalesce((SELECT generation FROM vault_binding WHERE server = ?1), 0)
                         ), 1)
                         ON CONFLICT(server) DO UPDATE SET generation = excluded.generation, absent_ok = 1",
                        params![server, component],
                    )
                    .map_err(migration)?;
                    // A completed reset cancels every other pending write for this server.
                    completed_reset = Some(server);
                }
                _ => return Err(refuse()),
            }
        } else if kind == "rename" && actual.is_some() && actual == after {
            vault::sync_directory(&path).map_err(|_| refuse())?;
            if let (Some(old), Some(new)) = (old_id, new_id) {
                tx.execute(
                    "UPDATE profile_row SET state = 'retired' WHERE id = ?1 AND server = ?2",
                    params![old, server],
                )
                .map_err(migration)?;
                tx.execute(
                    "UPDATE profile_row SET state = 'active' WHERE id = ?1 AND server = ?2",
                    params![new, server],
                )
                .map_err(migration)?;
            } else {
                tx.execute("UPDATE profile_row AS old SET state = 'retired' WHERE server = ?1 AND state = 'active'
                    AND EXISTS (SELECT 1 FROM profile_row AS new WHERE new.server = old.server AND new.generation = old.generation
                        AND new.account = old.account AND new.state = 'pending')", [&server]).map_err(migration)?;
                tx.execute("UPDATE profile_row SET state = 'active' WHERE server = ?1 AND state = 'pending' AND generation = (
                    SELECT generation FROM vault_binding WHERE server = ?1)", [&server]).map_err(migration)?;
            }
        } else if kind == "seal" && actual.is_some() && actual == after {
            vault::sync_directory(&path).map_err(|_| refuse())?;
        } else if kind == "seal" || actual.is_none() || actual != before {
            return Err(refuse());
        }
    }
    Ok(pending_resets)
}

pub(super) fn upgrade(tx: &Transaction<'_>, root: &StateRoot) -> Result<(), SqlFailure> {
    with_settings_limit(tx, || migrate_v8(tx, root))
}
