//! Profile settings and vault bindings on the state service's SQLite writer.

use std::collections::BTreeMap;
use std::sync::mpsc;

use rusqlite::{limits::Limit, params, Connection, OptionalExtension, Transaction};
use vault::{FileDigest, ProfileSettings};

use super::sql::{self, Db, SqlFailure};
use super::*;

mod schema_upgrade;
use schema_upgrade::migrate_v8;
mod writes;
use writes::*;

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
                run_profile_job(db, &mut op, &done, &*map_run)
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
            read_profile_state(db, &server, &component)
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
        self.binding_write(server, component, "recording a vault", mark_present)
    }

    pub(crate) fn cancel_reset(
        &self,
        server: &str,
        component: &str,
    ) -> Result<(), ProfileSqlError> {
        self.binding_write(server, component, "cancelling a vault reset", clear_reset)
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
            move |tx, server, component| prepare_reset_row(tx, server, component, digest),
        )
    }

    pub(crate) fn finish_reset(
        &self,
        server: &str,
        component: &str,
    ) -> Result<(), ProfileSqlError> {
        let (server, component) = (server.to_owned(), component.to_owned());
        self.profile_sql("resetting profile rows", move |db| {
            reset_profile_rows(db, &server, &component)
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
            write_bound(db, what, &server, &component, &f)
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
            save_profile_rows(db, &server, &component, &encoded, image)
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
    tx.commit().map_err(|error| commit_failure(error, what))?;
    drop(guard);
    Ok(value)
}

fn commit_failure(error: rusqlite::Error, what: &str) -> SqlFailure {
    sql::wait_of(&error).map_or_else(
        || {
            SqlFailure::refused(
                FailureReason::Dirty,
                format!("{what}: commit outcome is unknown ({error}). Unlock the vault again."),
            )
        },
        SqlFailure::Wait,
    )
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
        rows.push(stored_profile(row)?);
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
        [server],
        binding_row,
    )
    .optional()
    .map_err(|e| db_error(e, "reading the vault binding"))
}

fn binding_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BindingRow> {
    let before: Option<FileDigest> = row.get(3)?;
    let after: Option<FileDigest> = row.get(4)?;
    Ok(BindingRow {
        component: row.get(0)?,
        absent_ok: row.get(1)?,
        uid_high: row.get(2)?,
        image: before
            .zip(after)
            .map(|(before, after)| WriteImage { before, after }),
        reset_image: row.get(5)?,
    })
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

pub(super) fn upgrade(tx: &Transaction<'_>, root: &StateRoot) -> Result<(), SqlFailure> {
    with_settings_limit(tx, || migrate_v8(tx, root))
}
