//! The operator preferences database (T5.3): one SQLite database per state
//! root, `<root>/state/state.sqlite3`, with SQLite's `-wal` and `-shm`
//! beside it. Only the service's writer thread calls this module, so every
//! open, PRAGMA, read, merge, write, checkpoint and close runs there; a bot
//! never holds a connection, a statement, a read transaction or a copy of
//! the document.
//!
//! **Zero lock waits.** The busy timeout is zero and no busy handler is
//! installed. Every mutating transaction (startup schema and epoch work,
//! import, a save, a checkpoint) first takes the product guard
//! (`panel-ui.json.lock`, the lock every preferences writer of this product
//! has always held) without waiting. A held guard, `SQLITE_BUSY`, a full
//! WAL or a maintenance lease answers [`SqlFailure::Wait`]: the caller
//! requeues the job and retries at the existing delayed intervals until the
//! request's own deadline.
//!
//! **Bounded WAL.** Autocheckpoint and close-time checkpoints are off and
//! cache spill is off, so each page is appended at most once per transaction.
//! Admission reserves the domain's maximum footprint while `F + P <= W`
//! ([`WAL_MAX_FRAMES`]), where `F` is the WAL's frame count since its last
//! reset. A commit that leaves `F >= W / 2` asks for one idle TRUNCATE
//! checkpoint, which resets the WAL to zero bytes. Every SQL write starts
//! at `begin_write` or `begin_write_reserved`, which takes a borrowed guard as proof and admits the
//! reservation first: schema, epoch, import and export ledgers, evidence
//! and saves alike.
//!
//! **Shutdown.** A save's transaction has a begun boundary
//! ([`Db::commit`]): before it the service may still cancel the save, after
//! it the transaction keeps its own outcome (commit, rollback or uncertain
//! resolution), so a request is never cancelled and committed at once.
//!
//! **Versions and request keys.** Every durable version is allocated inside
//! the write transaction from the stored sequence, so two processes on one
//! root never commit the same version. Each opening process draws a
//! process epoch from the database once; a commit records the pair (epoch,
//! process-local request id) with the committed document's digest, which
//! is what resolves an uncertain COMMIT.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use api::identity::RequestId;
use api::local_state::{ErrorCode, FailureReason, LocalStateDomain, StoreVersion};
use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::{Map, Value};

use super::files::{self, ContentDigest, StateRoot};
use super::root_use::RootUse;

mod codec;
mod connection;
mod save;

pub(super) use codec::*;
pub(super) use connection::*;

/// The database's application ID (`PRAGMA application_id`): ASCII `274S`.
/// A database with another non-zero ID is foreign and refused.
pub(super) const APPLICATION_ID: i32 = 0x3237_3453;
/// The schema version this build writes and reads (`PRAGMA user_version`).
pub(super) const USER_VERSION: i32 = 9;
/// The database page size: the neutral bound of one preference row value.
pub(super) const PAGE_SIZE: u64 = 4096;
/// D: the largest preference document, the old file's bound.
pub(super) const DOCUMENT_MAX: u64 = files::MAX_PREFERENCES_BYTES;
/// P: the database page cap, `4D / page`: one live document, one
/// replacement, one for heads, ledgers and schema, one for free pages.
pub(super) const MAX_PAGES: u64 = 4 * DOCUMENT_MAX / PAGE_SIZE;
/// The most bank-hint identities (account × content scope) the database
/// holds. A new identity past it is refused `Busy`; no stored hint is ever
/// evicted to make room. The page budget below derives from the accepted
/// bank budget (1,024 rows per hint, 256 resident stores).
pub(super) const MAX_BANK_HINTS: u64 = 1024;
/// The largest stored rows value of one hint: [`api::bank_memory::MAX_HINT_ROWS`]
/// rows of one 4-byte id and one 4-byte count.
pub(super) const BANK_ROWS_MAX: usize = api::bank_memory::MAX_HINT_ROWS * 8;
/// B: the pages the bank hints may add to the database. One hint takes at
/// most three pages (its row, with the rows value spilling into two overflow
/// pages); 64 more cover the key index and the new bank tables.
pub(super) const BANK_PAGES: u64 = 3 * MAX_BANK_HINTS + 64;
/// The database page cap of the earlier domains: the preference pages `P`
/// and the bank pages `B`. Their reservations and budgets keep this cap.
pub(super) const DB_MAX_PAGES: u64 = MAX_PAGES + BANK_PAGES;
/// R: the pages the profile rows may add (S8, Main rulings 2026-11-27): the
/// settings a legacy vault at the old 16 MiB reader ceiling moves into the
/// database with their B-tree, overflow and index pages, which measured
/// 4,302 pages on the largest admissible fixture (`S8/vault-budget.json`),
/// plus room for the row, binding and pending tables.
pub(super) const PROFILE_PAGES: u64 = 4608;
/// The whole database page cap with the profile rows: `P + B + R`.
pub(super) const DB_TOTAL_PAGES: u64 = DB_MAX_PAGES + PROFILE_PAGES;
/// How many preference transactions the queue admits: eight queued and one
/// active.
const TRANSACTION_SLOTS: u64 = 9;
/// W: the hard WAL maximum in frames, root-wide.
pub(super) const WAL_MAX_FRAMES: u64 = TRANSACTION_SLOTS * MAX_PAGES;
/// The frame count after a commit that schedules the idle TRUNCATE.
pub(super) const WAL_TRUNCATE_AT: u64 = WAL_MAX_FRAMES / 2;
/// One WAL frame on disk: its 24-byte header and one page.
const WAL_FRAME_BYTES: u64 = 24 + PAGE_SIZE;
/// The hard WAL maximum in bytes: the 32-byte header and W frames.
pub(super) const WAL_MAX_BYTES: u64 = 32 + WAL_MAX_FRAMES * WAL_FRAME_BYTES;
/// The page cache target (`cache_size` in KiB, negative): 2D.
const CACHE_SIZE: i64 = -(2 * DOCUMENT_MAX as i64 / 1024);
/// The advisory SQLite heap limit: 8D.
pub(super) const SOFT_HEAP_LIMIT: i64 = 8 * DOCUMENT_MAX as i64;
/// The longest string, BLOB or row: one document plus a row's own bytes.
const LENGTH_LIMIT: i32 = DOCUMENT_MAX as i32 + 4096;
/// The longest SQL statement: every statement here is a fixed one.
const SQL_LENGTH_LIMIT: i32 = 4096;
/// The most bound parameters of one statement.
const VARIABLE_LIMIT: i32 = 16;
/// How many recent commits the database keeps for uncertain-COMMIT matching.
const RECENT_COMMITS: i64 = 8;
/// The preferences row of `domain_head`.
pub(super) const PREFERENCES_HEAD: &str = "preferences";

const SCHEMA: &str = "
CREATE TABLE store_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    epoch BLOB NOT NULL CHECK (length(epoch) = 8),
    sequence BLOB NOT NULL CHECK (length(sequence) = 8)
) STRICT;
CREATE TABLE domain_head (
    domain TEXT PRIMARY KEY,
    version BLOB NOT NULL CHECK (length(version) = 8)
) STRICT;
CREATE TABLE preference_document (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    body BLOB NOT NULL CHECK (length(body) <= 1048576)
) STRICT;
CREATE TABLE recent_commit (
    seq INTEGER PRIMARY KEY,
    epoch BLOB NOT NULL CHECK (length(epoch) = 8),
    request BLOB NOT NULL CHECK (length(request) = 8),
    domain TEXT NOT NULL,
    old_version BLOB NOT NULL CHECK (length(old_version) = 8),
    new_version BLOB NOT NULL CHECK (length(new_version) = 8),
    action TEXT NOT NULL,
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    UNIQUE (epoch, request)
) STRICT;
INSERT INTO store_meta (id, epoch, sequence)
    VALUES (1, x'0000000000000000', x'0000000000000001');
INSERT INTO domain_head VALUES ('preferences', x'0000000000000001');
INSERT INTO preference_document VALUES (1, x'7b7d');
";

/// The bank hints: one row per account and content scope.
const BANK_TABLE: &str = "
CREATE TABLE bank_hint (
    id INTEGER PRIMARY KEY,
    profile TEXT NOT NULL CHECK (length(profile) <= 64),
    account TEXT NOT NULL CHECK (length(account) <= 12),
    revision INTEGER NOT NULL,
    content TEXT NOT NULL CHECK (length(content) <= 128),
    version BLOB NOT NULL CHECK (length(version) = 8),
    observed_at INTEGER NOT NULL,
    rows BLOB NOT NULL CHECK (length(rows) <= 8192 AND length(rows) % 8 = 0),
    omitted INTEGER NOT NULL DEFAULT 0 CHECK (omitted >= 0),
    UNIQUE (profile, account, revision, content)
) STRICT;
";
/// Which shipped frontend runs the service: the refusal texts name its
/// maintenance commands, and a headless composition names both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Frontend {
    /// `panel-play`.
    Panel,
    /// `tui-play`.
    Tui,
    /// A headless or test composition: both binaries' forms.
    #[default]
    Headless,
}

impl Frontend {
    /// The binary a maintenance message names first.
    pub(super) fn binary(self) -> &'static str {
        self.binaries()[0]
    }

    fn binaries(self) -> &'static [&'static str] {
        match self {
            Self::Panel => &["panel-play"],
            Self::Tui => &["tui-play"],
            Self::Headless => &["panel-play", "tui-play"],
        }
    }
}

/// What a database job ended with, short of success.
#[derive(Debug, Clone)]
pub(super) enum SqlFailure {
    /// Requeue and retry later.
    Wait(WaitCause),
    /// The preferences store is refused until a later read accepts it (or
    /// an explicit recovery): leases and saves fail with `reason`.
    Refused {
        reason: FailureReason,
        detail: Arc<str>,
    },
}

impl SqlFailure {
    pub(super) fn refused(reason: FailureReason, detail: impl Into<String>) -> Self {
        Self::Refused {
            reason,
            detail: Arc::from(detail.into()),
        }
    }
}

/// How a save's transaction ended.
pub(super) enum Commit<S: Staging> {
    /// Committed at `durable`'s version.
    Committed {
        staged: S,
        durable: S::Durable,
        /// What the transaction found when another writer had changed it
        /// since the caller's cached version.
        observed: Option<S::Durable>,
        /// The commit left `F >= W / 2`: schedule one idle TRUNCATE.
        truncate_due: bool,
        /// `Some` when the COMMIT's own result was uncertain and the
        /// recent-commit row proved it.
        recovered: bool,
    },
    /// The edit changes nothing durable: rolled back, settles at the
    /// current version without a write.
    Unchanged {
        staged: S,
        observed: Option<S::Durable>,
    },
    /// The edit was refused (conflict, validation, a COMMIT that failed
    /// cleanly): rolled back.
    Declined {
        code: ErrorCode,
        detail: Option<Arc<str>>,
        observed: Option<S::Durable>,
    },
    /// The COMMIT ended in a disk error and the database could not settle
    /// it (it reopened and held no row of the save, or it could not be
    /// reopened): the save may or may not be stored. It is neither retried
    /// nor said not to be saved, and settles `Failed(Io)` with its outcome
    /// flagged unknown (plan §4.2).
    Unresolved {
        detail: Arc<str>,
        observed: Option<S::Durable>,
    },
    /// The shutdown bound passed before this save's transaction began (the
    /// begun boundary of [`Db::commit`]): nothing was written, and the
    /// request is already settled cancelled.
    Abandoned,
}

/// What one TRUNCATE attempt saw: SQLite's busy flag, its log and
/// checkpointed frame counts, and the WAL file's length after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Truncated {
    pub(super) busy: bool,
    pub(super) log: i64,
    pub(super) checkpointed: i64,
    pub(super) wal_bytes: u64,
}

/// What a test sees of the worker connection after a save: `None` when it
/// was closed, else (back in autocommit, every setting read back).
#[cfg(test)]
pub(crate) type ConnectionProbe = Arc<dyn Fn(Option<(bool, bool)>) + Send + Sync>;

/// The test seams of one database: a stall run inside a real SQL statement
/// on the writer (the first hydration, a refresh, a save), and a failing
/// reconnect after an uncertain COMMIT.
#[cfg(test)]
#[derive(Default, Clone)]
pub(crate) struct Seams {
    pub(crate) stall_in_sql: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Asked when the connection is reopened to settle an uncertain COMMIT
    /// ([`Db::resolve_uncertain`]): `Some` fails that reopening as given
    /// (a busy database, a refused one).
    pub(super) reconnect_fault: Option<Arc<dyn Fn() -> Option<SqlFailure> + Send + Sync>>,
    /// Called at named points of the import and a save (a child process
    /// aborts there, or a stall holds there), and as `"lease-rows"` inside
    /// every lease-row build on the writer thread (`files::preference_rows`,
    /// whoever calls it and whatever lock the caller holds).
    pub(crate) point: Option<Arc<dyn Fn(&'static str) + Send + Sync>>,
    /// Called at the end of every [`Db::commit`] with the worker
    /// connection's state: `None` when it was closed, else whether it is
    /// back in autocommit and whether every relied-on setting (page size
    /// included) reads back on it.
    pub(crate) after_commit: Option<ConnectionProbe>,
}

/// The writer thread's database: its connection (opened on first use), the
/// process epoch drawn once, and the root-use lease.
pub(super) struct Db {
    pub(super) root: StateRoot,
    pub(super) frontend: Frontend,
    root_use: Option<RootUse>,
    pub(super) conn: Option<Connection>,
    pub(super) epoch: Option<u64>,
    pub(super) data_version: Option<i64>,
    #[cfg(test)]
    pub(crate) seams: Seams,
}

impl Db {
    pub(super) fn new(root: StateRoot, frontend: Frontend, root_use: Option<RootUse>) -> Self {
        Self {
            root,
            frontend,
            root_use,
            conn: None,
            epoch: None,
            data_version: None,
            #[cfg(test)]
            seams: Seams::default(),
        }
    }

    /// The process epoch, once drawn.
    pub(super) fn epoch(&self) -> Option<u64> {
        self.epoch
    }

    /// Whether a connection is open.
    pub(super) fn is_open(&self) -> bool {
        self.conn.is_some()
    }

    /// Open the database and read the durable preferences.
    pub(super) fn hydrate(&mut self) -> Result<Durable, SqlFailure> {
        self.open_for_domain()?;
        let mut result = self.read_durable();
        self.after_failure(&mut result);
        result
    }

    /// What every domain's first job needs, under the guard the caller
    /// holds: the connection, the schema at this build's version, and this
    /// process's epoch. One writer thread owns one connection, so a service
    /// that opens it for the bank hints and later for the preferences (or
    /// the other way round) opens it once.
    fn open_shared(&mut self, guard: &files::WriteLock) -> Result<(), SqlFailure> {
        if self.conn.is_none() {
            self.conn = Some(open_connection(&self.root)?);
            self.data_version = None;
        }
        #[cfg(test)]
        self.stall_in_sql()?;
        self.init_schema(guard, self.schema_pages()?)?;
        if self.epoch.is_none() {
            self.allocate_epoch(guard)?;
        }
        Ok(())
    }

    /// Open the connection for a domain whose jobs need no preference work
    /// (the bank hints): a no-op while it is open and the epoch is drawn.
    pub(super) fn open_for_domain(&mut self) -> Result<(), SqlFailure> {
        if self.conn.is_some() && self.epoch.is_some() {
            return Ok(());
        }
        let guard = self.startup_guard()?;
        let mut result = self.open_shared(&guard);
        self.after_failure(&mut result);
        result
    }

    /// The durable document when another connection committed since this
    /// connection last read (`PRAGMA data_version`), else `None`.
    pub(super) fn refresh(&mut self) -> Result<Option<Durable>, SqlFailure> {
        #[cfg(test)]
        self.stall_in_sql()?;
        let conn = self.conn.as_ref().ok_or_else(closed)?;
        let version: i64 = conn
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(|error| refused_by(error, "reading data_version"))?;
        if Some(version) == self.data_version {
            return Ok(None);
        }
        let mut result = self.read_durable().map(Some);
        self.after_failure(&mut result);
        result
    }

    /// After a failed COMMIT that should have rolled back: confirm the
    /// connection is back in autocommit, rolling back explicitly when not.
    /// A connection that cannot get there is closed and the store refused.
    pub(super) fn confirm_rolled_back(&mut self) -> Result<(), SqlFailure> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(());
        };
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        if conn.is_autocommit() {
            return Ok(());
        }
        self.conn = None;
        Err(SqlFailure::refused(
            FailureReason::Dirty,
            "a failed save left a transaction open; the connection was closed",
        ))
    }

    /// Resolve an uncertain COMMIT: close this connection, reconnect on the
    /// same worker (same epoch), and look for this operation's row with the
    /// committed digest. `true` when it committed.
    pub(super) fn resolve_uncertain(
        &mut self,
        epoch: u64,
        request: RequestId,
        version: StoreVersion,
        digest: &ContentDigest,
    ) -> Result<bool, SqlFailure> {
        self.conn = None;
        self.data_version = None;
        #[cfg(test)]
        if let Some(fault) = self
            .seams
            .reconnect_fault
            .as_ref()
            .and_then(|fault| fault())
        {
            return Err(fault);
        }
        let conn = open_connection(&self.root)?;
        let found = conn
            .query_row(
                "SELECT new_version FROM recent_commit
                 WHERE epoch = ?1 AND request = ?2 AND digest = ?3",
                params![be(epoch), be(request.get()), digest.as_slice()],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map_err(|error| refused_by(error, "resolving an uncertain save"))?;
        self.conn = Some(conn);
        Ok(found.and_then(|raw| decode_u64(&raw)) == Some(version.get()))
    }

    pub(super) fn after_failure<T>(&mut self, result: &mut Result<T, SqlFailure>) {
        if let Err(SqlFailure::Refused { reason, detail }) = result {
            // A damaged database names the explicit recovery commands.
            if *reason == FailureReason::Checksum && !detail.starts_with("Preferences refused") {
                *detail = Arc::from(recover_text(
                    &self.root.database_file().display().to_string(),
                    detail,
                    self.frontend,
                ));
            }
            // A refused store reopens from scratch on its next read: no
            // descriptor stays open on a database this service refused.
            self.conn = None;
            self.data_version = None;
        }
    }

    pub(super) fn ensure_root_use(&mut self) -> Result<(), SqlFailure> {
        if self.root_use.is_some() {
            return Ok(());
        }
        match RootUse::shared(&self.root) {
            Ok(Some(lease)) => {
                self.root_use = Some(lease);
                Ok(())
            }
            Ok(None) => Err(SqlFailure::Wait(WaitCause::Maintenance)),
            Err(error) => Err(SqlFailure::refused(
                FailureReason::Io,
                format!(
                    "Preferences refused at {:?}: the root-use lock could not be taken: {error}",
                    self.root.instance_lock_file().display().to_string()
                ),
            )),
        }
    }

    fn startup_guard(&mut self) -> Result<files::WriteLock, SqlFailure> {
        self.ensure_root_use()?;
        self.guard()
    }

    pub(super) fn guard(&self) -> Result<files::WriteLock, SqlFailure> {
        match files::try_lock_for_write(&self.root.preferences_file()) {
            Ok(Some(lock)) => Ok(lock),
            Ok(None) => Err(SqlFailure::Wait(WaitCause::Guard)),
            Err(error) => Err(SqlFailure::refused(
                FailureReason::Io,
                format!(
                    "Preferences refused at {:?}: the preferences guard could not be taken: \
                     {error}",
                    files::lock_path(&self.root.preferences_file())
                        .display()
                        .to_string()
                ),
            )),
        }
    }

    /// A test's named point (no effect in product builds).
    #[cfg(test)]
    pub(super) fn point(&self, name: &'static str) {
        if let Some(point) = &self.seams.point {
            point(name);
        }
    }

    #[cfg(not(test))]
    pub(super) fn point(&self, _name: &'static str) {}

    #[cfg(test)]
    fn stall_in_sql(&self) -> Result<(), SqlFailure> {
        let (Some(stall), Some(conn)) = (self.seams.stall_in_sql.clone(), self.conn.as_ref())
        else {
            return Ok(());
        };
        // The stall runs inside a real SQL statement on this connection.
        conn.create_scalar_function(
            "t53_hold",
            0,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            move |_| {
                stall();
                Ok(1_i64)
            },
        )
        .map_err(|error| refused_by(error, "installing the test stall"))?;
        conn.query_row("SELECT t53_hold()", [], |row| row.get::<_, i64>(0))
            .map_err(|error| refused_by(error, "the test stall"))?;
        Ok(())
    }

    fn schema_pages(&self) -> Result<u64, SqlFailure> {
        let conn = self.conn.as_ref().ok_or_else(closed)?;
        let previous: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| refused_by(error, "reading the schema"))?;
        Ok(if previous == 8 {
            DB_TOTAL_PAGES
        } else {
            MAX_PAGES
        })
    }

    /// Create the schema on an uninitialized database, adopt the schema
    /// another process completed, or refuse a foreign or newer one; in one
    /// `BEGIN IMMEDIATE` under the guard.
    fn init_schema(&mut self, guard: &files::WriteLock, pages: u64) -> Result<(), SqlFailure> {
        let path = self.root.database_file();
        let conn = self.conn.as_mut().ok_or_else(closed)?;
        let tx = begin_write_reserved(conn, &self.root, guard, "opening the schema", pages)?;
        let (application, user_version, tables) =
            schema_identity(&tx).map_err(|error| refused_by(error, "reading the schema"))?;
        let display = path.display().to_string();
        match (application, user_version) {
            _ if application == 0 && user_version == 0 && tables == 0 => {
                Self::create_schema(&tx)?;
            }
            (APPLICATION_ID, 8) => Self::upgrade_from_8(&tx, &self.root)?,
            (APPLICATION_ID, version) if version < 8 => {
                return Err(older_database(&path, version));
            }
            (APPLICATION_ID, version) if version > USER_VERSION => {
                return Err(newer_schema_refusal(&display, version));
            }
            (application, version) if application != APPLICATION_ID || version != USER_VERSION => {
                return Err(foreign_file_refusal(&display, application, version));
            }
            _ => {}
        }
        tx.commit().map_err(schema_commit_failure)?;
        Ok(())
    }

    fn create_schema(tx: &Connection) -> Result<(), SqlFailure> {
        for schema in [
            SCHEMA,
            BANK_TABLE,
            super::operator_settings::SCHEMA,
            super::runtime_settings::SCHEMA,
            super::servers::SCHEMA,
            super::servers::SEEN_PRESET_SCHEMA,
            super::loadouts::SCHEMA,
            super::knowledge::SCHEMA,
            super::profiles::SCHEMA,
            super::catalogue::SCHEMA,
        ] {
            tx.execute_batch(schema)
                .map_err(|error| refused_by(error, "creating the schema"))?;
        }
        tx.execute_batch(&format!(
            "PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {USER_VERSION};"
        ))
        .map_err(|error| refused_by(error, "creating the schema"))?;
        Ok(())
    }

    fn upgrade_from_8(tx: &rusqlite::Transaction<'_>, root: &StateRoot) -> Result<(), SqlFailure> {
        super::profiles::upgrade(tx, root)?;
        tx.execute_batch(super::servers::SEEN_PRESET_SCHEMA)
            .map_err(|error| refused_by(error, "creating the seen-preset table"))?;
        tx.execute_batch(&format!(
            "INSERT INTO seen_preset SELECT DISTINCT lower(source) FROM import_ledger WHERE domain = 'server-presets';
             DROP TABLE import_ledger; DROP TABLE export_head; PRAGMA user_version = {USER_VERSION};"
        ))
        .map_err(|error| refused_by(error, "upgrading the state database to schema 9"))?;
        Ok(())
    }

    /// Draw this process's epoch: a checked increment of the stored
    /// counter, never wrapped.
    fn allocate_epoch(&mut self, guard: &files::WriteLock) -> Result<(), SqlFailure> {
        let conn = self.conn.as_mut().ok_or_else(closed)?;
        let tx = begin_write(conn, &self.root, guard, "drawing the process epoch")?;
        let stored: Vec<u8> = tx
            .query_row("SELECT epoch FROM store_meta WHERE id = 1", [], |row| {
                row.get(0)
            })
            .map_err(|error| refused_by(error, "reading the epoch counter"))?;
        let Some(next) = decode_u64(&stored).and_then(|epoch| epoch.checked_add(1)) else {
            return Err(SqlFailure::refused(
                FailureReason::Schema,
                "the process epoch space of this preferences database is spent; nothing is \
                 reused or wrapped",
            ));
        };
        tx.execute(
            "UPDATE store_meta SET epoch = ?1 WHERE id = 1",
            params![be(next)],
        )
        .map_err(|error| refused_by(error, "storing the epoch"))?;
        tx.commit().map_err(|error| match wait_of(&error) {
            Some(cause) => SqlFailure::Wait(cause),
            None => refused_by(error, "committing the epoch"),
        })?;
        self.epoch = Some(next);
        Ok(())
    }

    fn recover_refusal(&self, cause: &str) -> SqlFailure {
        self.recover_refusal_at(&self.root.database_file().display().to_string(), cause)
    }

    fn recover_refusal_at(&self, display: &str, cause: &str) -> SqlFailure {
        SqlFailure::refused(
            FailureReason::Schema,
            recover_text(display, cause, self.frontend),
        )
    }

    /// Read the durable preferences and their data version from one snapshot.
    fn read_durable(&mut self) -> Result<Durable, SqlFailure> {
        let conn = self.conn.as_mut().ok_or_else(closed)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|error| match wait_of(&error) {
                Some(cause) => SqlFailure::Wait(cause),
                None => refused_by(error, "reading preferences"),
            })?;
        let head = read_head(&tx)?;
        let durable = read_document(&tx, head)?;
        let version: i64 = tx
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(|error| refused_by(error, "reading data_version"))?;
        tx.commit()
            .map_err(|error| refused_by(error, "ending the read"))?;
        self.data_version = Some(version);
        Ok(durable)
    }

    /// Replace only preferences, preserving every other domain of an intact database.
    pub(super) fn recover_preferences(
        &mut self,
        guard: &files::WriteLock,
        body: &[u8],
    ) -> Result<(StoreVersion, StoreVersion), SqlFailure> {
        if self.conn.is_none() {
            self.conn = Some(open_connection(&self.root)?);
            let pages = self.schema_pages()?;
            self.make_wal_room(guard, pages)?;
            self.init_schema(guard, pages)?;
            if pages > MAX_PAGES {
                // A large schema upgrade can leave too little room for the recovery write.
                self.make_wal_room(guard, MAX_PAGES)?;
            }
        }
        let conn = self.conn.as_mut().ok_or_else(closed)?;
        let tx = begin_write(conn, &self.root, guard, "recovering preferences")?;
        let previous = read_head(&tx)?;
        let version = next_version(&tx, None)?;
        write_preference_rows(&tx, body, version)
            .map_err(|error| refused_by(error, "recovering preferences"))?;
        tx.execute(
            "UPDATE store_meta SET sequence = ?1 WHERE id = 1",
            [be(version.get())],
        )
        .map_err(|error| refused_by(error, "recording the recovered preferences version"))?;
        tx.commit()
            .map_err(|error| refused_by(error, "committing recovered preferences"))?;
        Ok((previous, version))
    }

    /// Close the connection (no close-time checkpoint).
    pub(super) fn close(&mut self) {
        self.conn = None;
        self.data_version = None;
    }
}

/// One domain's staged save, as [`Db::commit`] writes it.
pub(super) trait Staging {
    /// What the domain holds durably after the save.
    type Durable;
    /// The domain whose refusals and failures the commit reports.
    const DOMAIN: LocalStateDomain;
    /// The maximum pages this domain can dirty, reserved before `BEGIN`.
    const MAX_PAGES: u64 = MAX_PAGES;
    /// The head name and action the recent-commit row records.
    const HEAD: &'static str;
    const ACTION: &'static str;
    /// The edit changes nothing durable.
    fn unchanged(&self) -> bool;
    /// A capacity check inside the open transaction, before a version is
    /// allocated: the refusal with its cause, or nothing.
    fn admit(&self, _tx: &Connection) -> Result<(), (ErrorCode, &'static str)> {
        Ok(())
    }
    /// The digest of the staged content: the key of an uncertain COMMIT's
    /// recent-commit row.
    fn digest(&self) -> ContentDigest;
    /// Record the allocated version.
    fn set_version(&mut self, version: StoreVersion);
    /// Write the domain's own rows and head at `version` (the sequence and
    /// the recent-commit row are the caller's).
    fn write(&self, tx: &Connection, version: StoreVersion) -> rusqlite::Result<()>;
    /// The durable value the save leaves, at the digest `digest` returned.
    fn durable(&self, version: StoreVersion, digest: ContentDigest) -> Self::Durable;
}

/// What a save's `load` step found inside its transaction: the domain's
/// head, and its durable value when that differs from what the caller held.
pub(super) struct Loaded<D> {
    pub(super) head: StoreVersion,
    pub(super) observed: Option<D>,
}

fn schema_identity(conn: &Connection) -> rusqlite::Result<(i32, i32, i64)> {
    Ok((
        conn.query_row("PRAGMA application_id", [], |row| row.get(0))?,
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))?,
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |row| row.get(0),
        )?,
    ))
}

fn newer_schema_refusal(display: &str, user_version: i32) -> SqlFailure {
    SqlFailure::refused(
        FailureReason::Schema,
        format!(
            "Preferences refused at {display:?}: the database has schema version \
             {user_version}, newer than this build reads ({USER_VERSION}). Use a \
             compatible 274bot version or a separate correctly owned root."
        ),
    )
}

fn foreign_file_refusal(display: &str, application: i32, user_version: i32) -> SqlFailure {
    SqlFailure::refused(
        FailureReason::Schema,
        format!(
            "Preferences refused at {display:?}: the file is not a 274bot state \
             database (application id {application:#x}, schema version \
             {user_version}). Use a compatible 274bot version or a separate correctly \
             owned root."
        ),
    )
}

fn schema_commit_failure(error: rusqlite::Error) -> SqlFailure {
    match wait_of(&error) {
        Some(cause) => SqlFailure::Wait(cause),
        None => refused_by(error, "committing the schema"),
    }
}
