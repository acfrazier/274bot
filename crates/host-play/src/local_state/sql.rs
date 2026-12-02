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

/// Why a database job did not run now. Each is retried at the delayed
/// intervals until the request's deadline, never waited for on the writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WaitCause {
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
    pub(super) fn text(self) -> &'static str {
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
    pub(super) fn reason(self) -> &'static str {
        let text = self.text();
        text.strip_prefix("Preferences not saved: ")
            .unwrap_or(text)
            .trim_end_matches('.')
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

/// The durable preference document at one version, as the writer holds it.
#[derive(Debug, Clone)]
pub(super) struct Durable {
    pub(super) version: StoreVersion,
    pub(super) projection: files::PreferenceProjection,
    pub(super) digest: ContentDigest,
    pub(super) len: usize,
}

impl Durable {
    fn parse(version: StoreVersion, body: &[u8]) -> Result<Self, SqlFailure> {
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

/// A test's injected COMMIT outcome, applied to a real open transaction.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitFault {
    /// Commit for real, then report `SQLITE_IOERR` (the outcome is known
    /// only by the recent-commit row).
    IoErrAfterCommit,
    /// Report `SQLITE_IOERR` without committing.
    IoErrWithoutCommit,
    /// Report `SQLITE_FULL` without committing.
    Full,
    /// Report `SQLITE_READONLY` without committing.
    ReadOnly,
    /// Report `SQLITE_BUSY` without committing.
    Busy,
}

/// What a test sees of the worker connection after a save: `None` when it
/// was closed, else (back in autocommit, every setting read back).
#[cfg(test)]
pub(crate) type ConnectionProbe = Arc<dyn Fn(Option<(bool, bool)>) + Send + Sync>;

/// The test seams of one database: a stall run inside a real SQL statement
/// on the writer (the first hydration, a refresh, a save), a COMMIT
/// outcome, and a failing reconnect after an uncertain COMMIT.
#[cfg(test)]
#[derive(Default, Clone)]
pub(crate) struct Seams {
    pub(crate) stall_in_sql: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) commit_fault: Option<Arc<dyn Fn() -> Option<CommitFault> + Send + Sync>>,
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

    /// One save: under the product guard, admit the transaction against the
    /// WAL bound, then in `BEGIN IMMEDIATE` let `load` read the domain's head
    /// (and its value when it changed since the caller's cached one), let
    /// `decide` stage the edit, and commit it at a version allocated from the
    /// stored sequence. Preferences and every later domain take this one
    /// path, so the allocator, the recent-commit proof of an uncertain COMMIT
    /// and the WAL admission have one owner.
    ///
    /// `begun` is the atomic abandonment boundary: it runs once the
    /// transaction has begun and before anything is written, and answers
    /// whether the service still wants the save. `false` rolls back with
    /// [`Commit::Abandoned`]; `true` commits to the transaction's own
    /// outcome (commit, rollback or uncertain resolution) whatever the
    /// service does next.
    pub(super) fn commit<S, L, X, B>(
        &mut self,
        request: RequestId,
        clock: Option<StoreVersion>,
        known: Option<&S::Durable>,
        begun: B,
        load: L,
        decide: X,
    ) -> Result<Commit<S>, SqlFailure>
    where
        S: Staging,
        L: FnOnce(&Connection) -> Result<Loaded<S::Durable>, SqlFailure>,
        X: FnOnce(&S::Durable) -> Result<S, ErrorCode>,
        B: FnOnce() -> bool,
    {
        let epoch = self.epoch.ok_or_else(closed)?;
        self.ensure_root_use()?;
        let guard = self.guard()?;
        let mut result = (|| {
            if self.conn.is_none() {
                // A reconnect within this service keeps its epoch.
                self.conn = Some(open_connection(&self.root)?);
                self.data_version = None;
            }
            let key = SaveKey {
                epoch,
                request,
                clock,
            };
            self.commit_locked(&guard, key, known, begun, load, decide)
        })();
        drop(guard);
        self.after_failure(&mut result);
        #[cfg(test)]
        if let Some(after) = &self.seams.after_commit {
            after(
                self.conn
                    .as_ref()
                    .map(|conn| (conn.is_autocommit(), verify_settings(conn).is_ok())),
            );
        }
        result
    }

    /// The idle TRUNCATE checkpoint, under the product guard. `Ok` with
    /// SQLite's counts either way; `busy` when a reader kept it from the
    /// reset.
    pub(super) fn truncate(&mut self) -> Result<Truncated, SqlFailure> {
        let guard = self.guard()?;
        self.truncate_locked(&guard)
    }

    /// [`Self::truncate`] for a caller that already holds the guard.
    fn truncate_locked(&mut self, _guard: &files::WriteLock) -> Result<Truncated, SqlFailure> {
        let conn = self.conn.as_ref().ok_or_else(closed)?;
        let (busy, log, checkpointed): (i64, i64, i64) = conn
            .query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|error| match wait_of(&error) {
                Some(cause) => SqlFailure::Wait(cause),
                None => refused_by(error, "checkpointing the WAL"),
            })?;
        Ok(Truncated {
            busy: busy != 0,
            log,
            checkpointed,
            wal_bytes: wal_len(&self.root),
        })
    }

    /// For a maintenance command, which holds the guard and the exclusive
    /// root: make room for its ledger writes. A WAL past the admission bound
    /// gets one idle TRUNCATE; when a reader keeps that from completing, the
    /// command refuses with the cause and the full retry, never growing the
    /// log.
    fn make_wal_room(&mut self, guard: &files::WriteLock, pages: u64) -> Result<(), SqlFailure> {
        let conn = self.conn.as_ref().ok_or_else(closed)?;
        match admit_wal(conn, &self.root, pages) {
            Err(SqlFailure::Wait(WaitCause::Wal)) => {}
            other => return other,
        }
        let reset = self.truncate_locked(guard)?;
        let conn = self.conn.as_ref().ok_or_else(closed)?;
        match admit_wal(conn, &self.root, pages) {
            Err(SqlFailure::Wait(WaitCause::Wal | WaitCause::Busy)) => Err(SqlFailure::refused(
                FailureReason::Io,
                format!(
                    "Preferences refused at {:?}: the SQLite write-ahead log holds {} frames \
                         ({} bytes), too many for another transaction ({WAL_MAX_FRAMES} frames \
                         at most), and another program keeps reading the database, so the log \
                         cannot be reset. Close every program that has the database open, then \
                         retry the same maintenance command.",
                    self.root.database_file().display().to_string(),
                    reset.log,
                    reset.wal_bytes
                ),
            )),
            other => other,
        }
    }

    fn commit_locked<S, L, X, B>(
        &mut self,
        guard: &files::WriteLock,
        key: SaveKey,
        known: Option<&S::Durable>,
        begun: B,
        load: L,
        decide: X,
    ) -> Result<Commit<S>, SqlFailure>
    where
        S: Staging,
        L: FnOnce(&Connection) -> Result<Loaded<S::Durable>, SqlFailure>,
        X: FnOnce(&S::Durable) -> Result<S, ErrorCode>,
        B: FnOnce() -> bool,
    {
        let SaveKey {
            epoch,
            request,
            clock,
        } = key;
        #[cfg(test)]
        let fault = self.seams.commit_fault.as_ref().and_then(|fault| fault());
        #[cfg(test)]
        let point = self.seams.point.clone();
        #[cfg(test)]
        self.stall_in_sql()?;
        let conn = self.conn.as_mut().ok_or_else(closed)?;
        let tx = begin_write_reserved(conn, &self.root, guard, "starting a save", S::MAX_PAGES)?;
        // The begun boundary: past this the transaction keeps its own
        // outcome; short of it a service that is shutting down cancels.
        if !begun() {
            drop(tx);
            return Ok(Commit::Abandoned);
        }
        let Loaded { head, observed } = load(&tx)?;
        let current = observed.as_ref().or(known).ok_or_else(closed)?;
        let mut staged = match decide(current) {
            Ok(staged) => staged,
            Err(code) => {
                drop(tx);
                return Ok(Commit::Declined {
                    code,
                    detail: None,
                    observed,
                });
            }
        };
        if staged.unchanged() {
            drop(tx);
            return Ok(Commit::Unchanged { staged, observed });
        }
        if let Err((code, detail)) = staged.admit(&tx) {
            drop(tx);
            return Ok(Commit::Declined {
                code,
                detail: Some(Arc::from(detail)),
                observed,
            });
        }
        let sequence = read_sequence(&tx)?;
        let base = [Some(sequence), clock, Some(head)]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(StoreVersion::INITIAL);
        let Some(version) = base.checked_next() else {
            drop(tx);
            return Ok(Commit::Declined {
                code: ErrorCode::Busy { domain: S::DOMAIN },
                detail: Some(Arc::from(format!(
                    "the {} version space is spent; nothing was saved",
                    S::DOMAIN
                ))),
                observed,
            });
        };
        staged.set_version(version);
        let digest = staged.digest();
        let written = (|| -> rusqlite::Result<()> {
            staged.write(&tx, version)?;
            tx.execute(
                "UPDATE store_meta SET sequence = ?1 WHERE id = 1",
                params![be(version.get())],
            )?;
            tx.execute(
                "INSERT INTO recent_commit
                     (epoch, request, domain, old_version, new_version, action, digest)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    be(epoch),
                    be(request.get()),
                    S::HEAD,
                    be(head.get()),
                    be(version.get()),
                    S::ACTION,
                    digest.as_slice()
                ],
            )?;
            tx.execute(
                "DELETE FROM recent_commit WHERE seq NOT IN
                     (SELECT seq FROM recent_commit ORDER BY seq DESC LIMIT ?1)",
                params![RECENT_COMMITS],
            )?;
            Ok(())
        })();
        if let Err(error) = written {
            drop(tx);
            self.confirm_rolled_back()?;
            return match wait_of(&error) {
                Some(cause) => Err(SqlFailure::Wait(cause)),
                None => Ok(Commit::Declined {
                    code: statement_failure(&error, S::DOMAIN),
                    detail: Some(Arc::from(format!("the save was not written: {error}"))),
                    observed,
                }),
            };
        }
        // A test's hand inside the open write transaction (it may hold it,
        // or die in it).
        #[cfg(test)]
        if let Some(point) = &point {
            point("before-commit");
        }
        #[cfg(test)]
        let committed = match fault {
            None => tx.commit(),
            Some(CommitFault::IoErrAfterCommit) => tx
                .commit()
                .and(Err(sqlite_error(rusqlite::ffi::SQLITE_IOERR_WRITE))),
            Some(other) => {
                // The failure arrives while the worker's transaction is
                // still active, as a COMMIT that errors without ending it
                // leaves it: the handling below has to roll back itself.
                let mut tx = tx;
                tx.set_drop_behavior(rusqlite::DropBehavior::Ignore);
                drop(tx);
                Err(sqlite_error(match other {
                    CommitFault::IoErrWithoutCommit => rusqlite::ffi::SQLITE_IOERR_FSYNC,
                    CommitFault::Full => rusqlite::ffi::SQLITE_FULL,
                    CommitFault::ReadOnly => rusqlite::ffi::SQLITE_READONLY,
                    CommitFault::Busy | CommitFault::IoErrAfterCommit => rusqlite::ffi::SQLITE_BUSY,
                }))
            }
        };
        #[cfg(not(test))]
        let committed = tx.commit();
        let durable = staged.durable(version, digest);
        // A test's hand right after the COMMIT returned: the save is durable
        // and nothing of it is settled yet (it may die here).
        #[cfg(test)]
        if committed.is_ok() {
            if let Some(point) = &point {
                point("after-commit");
            }
        }
        let mut recovered = false;
        if let Err(error) = committed {
            let code = error.sqlite_error_code();
            match code {
                Some(rusqlite::ErrorCode::SystemIoFailure) => {
                    // Uncertain: the COMMIT may or may not have reached the
                    // disk. Reconnect on this worker and look for this
                    // operation's row; never replay it as a new request.
                    match self.resolve_uncertain(epoch, request, version, &digest) {
                        Ok(true) => {
                            self.point("commit-uncertain-found");
                            recovered = true;
                        }
                        Ok(false) => {
                            self.point("commit-uncertain-lost");
                            return Ok(Commit::Unresolved {
                                detail: unresolved_detail(&error, None),
                                observed,
                            });
                        }
                        Err(failure) => {
                            // The reconnect that would have settled it
                            // failed (plan §4.2): the save stays unresolved.
                            // It is neither retried (a retry decides against
                            // the head its own COMMIT may have made, and
                            // would settle "unchanged" or apply twice) nor
                            // reported as not saved, and a refused reopening
                            // keeps that state in front of its own cause.
                            self.point("commit-uncertain-unresolved");
                            let cause = match &failure {
                                SqlFailure::Wait(cause) => cause.reason(),
                                SqlFailure::Refused { detail, .. } => detail.trim_end_matches('.'),
                            };
                            return Ok(Commit::Unresolved {
                                detail: unresolved_detail(&error, Some(cause)),
                                observed,
                            });
                        }
                    }
                }
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                    self.confirm_rolled_back()?;
                    self.point("commit-busy-rolled-back");
                    return Err(SqlFailure::Wait(WaitCause::Busy));
                }
                _ => {
                    self.confirm_rolled_back()?;
                    self.point("commit-refused-rolled-back");
                    let corrupt = matches!(
                        code,
                        Some(
                            rusqlite::ErrorCode::DatabaseCorrupt
                                | rusqlite::ErrorCode::NotADatabase
                        )
                    );
                    if corrupt {
                        return Err(
                            self.recover_refusal(&format!("the database is damaged: {error}"))
                        );
                    }
                    return Ok(Commit::Declined {
                        code: ErrorCode::Failed {
                            domain: S::DOMAIN,
                            reason: FailureReason::Io,
                        },
                        detail: Some(Arc::from(format!(
                            "{} not saved: the database refused the commit ({error})",
                            S::DOMAIN
                        ))),
                        observed,
                    });
                }
            }
        }
        let truncate_due = self.wal_truncate_due();
        Ok(Commit::Committed {
            staged,
            durable,
            observed,
            truncate_due,
            recovered,
        })
    }

    /// A successful save or first import can queue the owner's idle reset.
    pub(super) fn wal_truncate_due(&self) -> bool {
        self.conn
            .as_ref()
            .and_then(|conn| wal_frames(conn, &self.root).ok())
            .is_some_and(|frames| frames >= WAL_TRUNCATE_AT)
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
        let (application, user_version, tables) = (|| -> rusqlite::Result<(i32, i32, i64)> {
            Ok((
                tx.query_row("PRAGMA application_id", [], |row| row.get(0))?,
                tx.query_row("PRAGMA user_version", [], |row| row.get(0))?,
                tx.query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
                    [],
                    |row| row.get(0),
                )?,
            ))
        })()
        .map_err(|error| refused_by(error, "reading the schema"))?;
        let display = path.display().to_string();
        if application == 0 && user_version == 0 && tables == 0 {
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
        } else if application == APPLICATION_ID && user_version == 8 {
            super::profiles::upgrade(&tx, &self.root)?;
            tx.execute_batch(super::servers::SEEN_PRESET_SCHEMA)
                .map_err(|error| refused_by(error, "creating the seen-preset table"))?;
            tx.execute_batch(&format!(
                "INSERT INTO seen_preset SELECT DISTINCT lower(source) FROM import_ledger WHERE domain = 'server-presets';
                 DROP TABLE import_ledger; DROP TABLE export_head; PRAGMA user_version = {USER_VERSION};"
            )).map_err(|error| refused_by(error, "upgrading the state database to schema 9"))?;
        } else if application == APPLICATION_ID && user_version < 8 {
            return Err(older_database(&path, user_version));
        } else if application == APPLICATION_ID && user_version > USER_VERSION {
            return Err(SqlFailure::refused(
                FailureReason::Schema,
                format!(
                    "Preferences refused at {display:?}: the database has schema version \
                     {user_version}, newer than this build reads ({USER_VERSION}). Use a \
                     compatible 274bot version or a separate correctly owned root."
                ),
            ));
        } else if application != APPLICATION_ID || user_version != USER_VERSION {
            return Err(SqlFailure::refused(
                FailureReason::Schema,
                format!(
                    "Preferences refused at {display:?}: the file is not a 274bot state \
                     database (application id {application:#x}, schema version \
                     {user_version}). Use a compatible 274bot version or a separate correctly \
                     owned root."
                ),
            ));
        }
        tx.commit().map_err(|error| match wait_of(&error) {
            Some(cause) => SqlFailure::Wait(cause),
            None => refused_by(error, "committing the schema"),
        })?;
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

pub(super) fn refuse_loose_root(root: &StateRoot) -> Result<(), SqlFailure> {
    if fs::symlink_metadata(root.database_file()).is_ok_and(|meta| meta.len() > 0) {
        return Ok(());
    }
    let unreadable = |error: io::Error| {
        SqlFailure::refused(
            FailureReason::Io,
            format!("Cannot inspect saved state at {:?}: {error}", root.path()),
        )
    };
    let entries = match fs::read_dir(root.path()) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(unreadable(error)),
    };
    for entry in entries {
        let entry = entry.map_err(unreadable)?;
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        if name.ends_with(b".lock") {
            continue;
        }
        if matches!(
            name,
            b"servers.json"
                | b"panel-ui.json"
                | b"loadouts.json"
                | b"script-settings.json"
                | b"js-scripts.json"
                | b"worlds.json"
                | b"rs2b0t-path"
                | b"rs2b0t-import"
                | b"bank-hints"
                | b"script-runtime-settings"
                | b"vault"
        ) || name.starts_with(b"vault-")
        {
            return Err(SqlFailure::refused(
                FailureReason::UnsupportedSavedFormat,
                format!(
                    "Saved state at {:?} has no SQLite database. Open it in 274bot 0.3.0 before upgrading.",
                    entry.path(),
                ),
            ));
        }
    }
    Ok(())
}

pub(super) fn refuse_unsupported_root(root: &StateRoot) -> Result<(), SqlFailure> {
    refuse_loose_root(root)?;
    check_private(&root.state_dir(), vault::PrivateKind::Dir)?;
    let [path, wal, shm] = database_set(root);
    for file in [&path, &wal, &shm] {
        check_private(file, vault::PrivateKind::File)?;
    }
    refuse_older_database(&path)
}

fn older_database(path: &Path, version: i32) -> SqlFailure {
    SqlFailure::refused(
        FailureReason::UnsupportedSavedFormat,
        format!(
            "State database {:?} uses schema {version}. Open it in 274bot 0.3.0 before upgrading.",
            path.display().to_string(),
        ),
    )
}

fn refuse_older_database(path: &Path) -> Result<(), SqlFailure> {
    #[cfg(unix)]
    const VFS: &str = "unix-none";
    #[cfg(windows)]
    const VFS: &str = "win32-longpath-none";
    if fs::symlink_metadata(path).map_or(true, |meta| meta.len() == 0) {
        return Ok(());
    }
    // Read the on-disk version before enabling WAL or changing the file.
    // A read-only connection can still create a WAL index. The no-lock VFS
    // and exclusive mode put that index in memory, without ignoring WAL commits.
    let conn = Connection::open_with_flags_and_vfs(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        VFS,
    )
    .map_err(|error| refused_by(error, "reading the state database header"))?;
    conn.busy_timeout(Duration::ZERO)
        .map_err(|error| refused_by(error, "reading the state database header"))?;
    conn.query_row("PRAGMA locking_mode = EXCLUSIVE", [], |_| Ok(()))
        .map_err(|error| refused_by(error, "reading the state database header"))?;
    let found: rusqlite::Result<(i32, i32)> = (|| {
        Ok((
            conn.query_row("PRAGMA application_id", [], |row| row.get(0))?,
            conn.query_row("PRAGMA user_version", [], |row| row.get(0))?,
        ))
    })();
    match found {
        Ok((APPLICATION_ID, version)) if version < 8 => Err(older_database(path, version)),
        Err(error) if wait_of(&error).is_some() => Err(SqlFailure::Wait(WaitCause::Busy)),
        // The normal read path classifies malformed or foreign databases.
        _ => Ok(()),
    }
}

/// Open the database at `root` without creating it through SQLite: the
/// private directory and an empty private file are made first, then every
/// file of the set is checked by path metadata only. The names of a file no
/// commit has reached are made durable before the call returns
/// ([`publish_names`]), and again at every open until a commit reaches it.
pub(super) fn open_connection(root: &StateRoot) -> Result<Connection, SqlFailure> {
    let dir = root.state_dir();
    let path = root.database_file();
    let display = path.display().to_string();
    let io_refusal = |what: &Path, error: io::Error| {
        SqlFailure::refused(
            FailureReason::Io,
            format!(
                "Preferences refused at {:?}: {error}",
                what.display().to_string()
            ),
        )
    };
    refuse_loose_root(root)?;
    vault::create_private_dir(&dir).map_err(|error| io_refusal(&dir, error))?;
    check_private(&dir, vault::PrivateKind::Dir)?;
    match vault::create_private_file(&path, b"") {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(io_refusal(&path, error)),
    }
    // A WAL that is absent or empty holds no commit. SQLite makes it again at
    // the first read ([`publish_names`]), so its name is published again.
    let [_, wal, _] = database_set(root);
    let new_wal = match fs::symlink_metadata(&wal) {
        Ok(meta) => meta.len() == 0,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    };
    for file in database_set(root) {
        check_private(&file, vault::PrivateKind::File)?;
    }
    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|error| {
        SqlFailure::refused(
            FailureReason::Io,
            format!("Preferences refused at {display:?}: the database did not open: {error}"),
        )
    })?;
    configure(&conn, &display)?;
    publish_names(&conn, root, new_wal)?;
    #[cfg(test)]
    note_connection(root);
    Ok(conn)
}

/// How many connections each state root has had opened in this process, for
/// a test that counts them (one writer thread opens one).
#[cfg(test)]
static CONNECTIONS: std::sync::Mutex<Vec<(PathBuf, u64)>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn note_connection(root: &StateRoot) {
    let mut counts = CONNECTIONS.lock().unwrap();
    match counts.iter_mut().find(|(path, _)| path == root.path()) {
        Some((_, count)) => *count += 1,
        None => counts.push((root.path().to_path_buf(), 1)),
    }
}

/// The database, `-wal` and `-shm` paths.
pub(super) fn database_set(root: &StateRoot) -> [PathBuf; 3] {
    let path = root.database_file();
    let mut wal = path.clone().into_os_string();
    wal.push("-wal");
    let mut shm = path.clone().into_os_string();
    shm.push("-shm");
    [path, PathBuf::from(wal), PathBuf::from(shm)]
}

/// Make the names of a database no commit has reached durable (plan §4.5: a
/// new name needs its directory-publication sync). The empty file was
/// published by a hard link, and SQLite makes `-wal` and `-shm` at the first
/// read transaction in WAL mode, so one read runs here to bring them into the
/// directory. The same read tells whether a commit has reached the database:
/// one with no table is uninitialized (plan §4.3), whether this call made its
/// file, an earlier call left it empty or an earlier call stopped after its
/// header. The names of an uninitialized database are flushed with
/// `files::sync_directory` (`F_FULLFSYNC` on macOS): the state directory, the
/// root and the root's parent, the chain a JSON write flushes
/// (`files::entry_chain`). A call that fails there leaves the database
/// uninitialized, because the schema is written only after the open returns.
/// So the next open, in this process or another, flushes the chain again,
/// until one call completes it. A WAL that no commit has reached (`new_wal`)
/// is flushed again the same way, in the state directory alone.
///
/// SQLite syncs the directory of a new WAL itself, at the first sync of the
/// WAL, but with a plain `fsync`, which macOS does not push to the drive.
/// The `-shm` name needs no flush: SQLite rebuilds that file.
fn publish_names(conn: &Connection, root: &StateRoot, new_wal: bool) -> Result<(), SqlFailure> {
    let path = root.database_file();
    let display = path.display().to_string();
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| match wait_of(&error) {
            Some(cause) => SqlFailure::Wait(cause),
            None => refused_by(
                error,
                &format!("Preferences refused at {display:?}: the database could not be read"),
            ),
        })?;
    let dirs = if tables == 0 {
        files::entry_chain(&path, root)
    } else if new_wal {
        vec![root.state_dir()]
    } else {
        return Ok(());
    };
    for dir in dirs {
        #[cfg(test)]
        note_sync(&dir);
        files::sync_directory(&dir).map_err(|error| {
            SqlFailure::refused(
                FailureReason::Io,
                format!(
                    "Preferences refused at {display:?}: the database's name in {:?} could \
                     not be flushed to the disk: {error}",
                    dir.display().to_string()
                ),
            )
        })?;
    }
    Ok(())
}

/// What a test sees of the connections the calling thread opened: the PRAGMA
/// statements in the order they ran, and each directory flushed for a new
/// name with the names it held at that moment.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OpenEvent {
    Pragma(String),
    SyncDir { dir: PathBuf, names: Vec<String> },
}

#[cfg(test)]
thread_local! {
    static OPEN_EVENTS: std::cell::RefCell<Vec<OpenEvent>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The events since the last call, oldest first.
#[cfg(test)]
pub(super) fn take_open_events() -> Vec<OpenEvent> {
    OPEN_EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()))
}

#[cfg(test)]
fn note_pragma(statement: &str) {
    OPEN_EVENTS.with(|events| {
        events
            .borrow_mut()
            .push(OpenEvent::Pragma(statement.to_owned()));
    });
}

#[cfg(test)]
fn note_sync(dir: &Path) {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    OPEN_EVENTS.with(|events| {
        events.borrow_mut().push(OpenEvent::SyncDir {
            dir: dir.to_path_buf(),
            names,
        });
    });
}

fn wal_len(root: &StateRoot) -> u64 {
    let [_, wal, _] = database_set(root);
    fs::symlink_metadata(wal).map_or(0, |meta| meta.len())
}

/// The WAL's frame count since its last reset (`F`), from a NOOP checkpoint
/// outside any transaction, under the guard the caller holds. An absent or
/// zero-length WAL of a verified WAL-mode connection is zero; an unknown
/// count is never taken for an empty log.
fn wal_frames(conn: &Connection, root: &StateRoot) -> Result<u64, SqlFailure> {
    let (busy, log): (i64, i64) = conn
        .query_row("PRAGMA main.wal_checkpoint(NOOP)", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|error| match wait_of(&error) {
            Some(cause) => SqlFailure::Wait(cause),
            None => refused_by(error, "counting WAL frames"),
        })?;
    if busy != 0 {
        return Err(SqlFailure::Wait(WaitCause::Busy));
    }
    match u64::try_from(log) {
        Ok(frames) => Ok(frames),
        Err(_) if wal_len(root) == 0 => Ok(0),
        Err(_) => Err(SqlFailure::refused(
            FailureReason::Io,
            format!("the WAL frame count is unknown ({log}); the database is not in WAL mode"),
        )),
    }
}

/// Reserve the domain's maximum transaction footprint before admitting a
/// write. Neither live frames nor physical WAL bytes may exceed the root cap.
fn admit_wal(conn: &Connection, root: &StateRoot, pages: u64) -> Result<(), SqlFailure> {
    let frames = wal_frames(conn, root)?;
    let bytes = wal_len(root);
    if frames + pages > WAL_MAX_FRAMES
        || bytes.max(32 + frames * WAL_FRAME_BYTES) + pages * WAL_FRAME_BYTES > WAL_MAX_BYTES
    {
        return Err(SqlFailure::Wait(WaitCause::Wal));
    }
    Ok(())
}

/// Begin a mutating transaction (plan §4.4): the product guard is proven by
/// the borrowed lock, the WAL reservation is admitted, and only then does
/// `BEGIN IMMEDIATE` run. Every SQL write of this module starts here, so no
/// schema, epoch, ledger, evidence or export write bypasses the bound.
pub(super) fn begin_write<'c>(
    conn: &'c mut Connection,
    root: &StateRoot,
    _guard: &files::WriteLock,
    what: &str,
) -> Result<rusqlite::Transaction<'c>, SqlFailure> {
    begin_write_reserved(conn, root, _guard, what, MAX_PAGES)
}

/// Reserve a larger admitted domain without increasing the root's WAL cap.
pub(super) fn begin_write_reserved<'c>(
    conn: &'c mut Connection,
    root: &StateRoot,
    _guard: &files::WriteLock,
    what: &str,
    pages: u64,
) -> Result<rusqlite::Transaction<'c>, SqlFailure> {
    admit_wal(conn, root, pages)?;
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| match wait_of(&error) {
            Some(cause) => SqlFailure::Wait(cause),
            None => refused_by(error, what),
        })
}

/// What one save carries into its transaction: the process epoch, the
/// request's process-local ID and the service's clock.
#[derive(Clone, Copy)]
struct SaveKey {
    epoch: u64,
    request: RequestId,
    clock: Option<StoreVersion>,
}

/// Path-metadata owner, mode and type checks of one file of the set (never
/// an open beside SQLite's own descriptors). A missing file passes.
pub(super) fn check_private(path: &Path, kind: vault::PrivateKind) -> Result<(), SqlFailure> {
    match vault::check_private_path(path, kind) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(SqlFailure::refused(
            FailureReason::Io,
            format!(
                "Preferences refused at {:?}: {error}",
                path.display().to_string()
            ),
        )),
    }
}

/// Set every connection option §4.4–§4.5 relies on, and read each back: a
/// mismatch refuses preferences.
fn configure(conn: &Connection, display: &str) -> Result<(), SqlFailure> {
    let failed = |what: &str, error: rusqlite::Error| {
        SqlFailure::refused(
            FailureReason::Io,
            format!("Preferences refused at {display:?}: {what} failed: {error}"),
        )
    };
    // What a failed statement means: lock contention asks for a retry, a file
    // that is not a database (or is corrupt) names the recovery, and
    // anything else refuses with the statement. `PRAGMA synchronous` reads the
    // schema, so it can answer any of them before `journal_mode` does.
    let classify = |what: &str, error: rusqlite::Error| match wait_of(&error) {
        Some(cause) => SqlFailure::Wait(cause),
        None if matches!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
        ) =>
        {
            SqlFailure::refused(
                FailureReason::Checksum,
                format!("the database is damaged: {error}"),
            )
        }
        None => failed(what, error),
    };
    conn.busy_timeout(Duration::ZERO)
        .map_err(|error| failed("busy_timeout", error))?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(|error| failed("NO_CKPT_ON_CLOSE", error))?;
    for (limit, value) in [
        (Limit::SQLITE_LIMIT_LENGTH, LENGTH_LIMIT),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, SQL_LENGTH_LIMIT),
        (Limit::SQLITE_LIMIT_VARIABLE_NUMBER, VARIABLE_LIMIT),
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
    ] {
        conn.set_limit(limit, value)
            .map_err(|error| failed("a length limit", error))?;
    }
    #[cfg(test)]
    note_pragma("PRAGMA page_size = 4096");
    conn.execute_batch("PRAGMA page_size = 4096")
        .map_err(|error| failed("page_size", error))?;
    // The durability pragmas run before the switch to WAL mode. A new file
    // runs its first transaction (the header with the WAL format version)
    // inside `PRAGMA journal_mode = WAL`, in the rollback journal, and syncs
    // it as the connection is set when that statement runs. On macOS
    // `fullfsync` is what turns that `fsync` into `F_FULLFSYNC` (plan §4.5).
    let durability = if cfg!(target_os = "macos") {
        "PRAGMA synchronous = FULL; PRAGMA fullfsync = ON; PRAGMA checkpoint_fullfsync = ON;"
    } else {
        "PRAGMA synchronous = FULL;"
    };
    for statement in durability.split_inclusive(';') {
        let statement = statement.trim();
        #[cfg(test)]
        note_pragma(statement);
        run_pragma(conn, statement).map_err(|error| classify(statement, error))?;
    }
    #[cfg(test)]
    note_pragma("PRAGMA journal_mode = WAL");
    let mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|error| classify("journal_mode", error))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(SqlFailure::refused(
            FailureReason::Io,
            format!(
                "Preferences refused at {display:?}: SQLite WAL mode is unavailable here \
                 (journal mode {mode}); only local same-host filesystems are supported, and \
                 there is no weaker fallback. Use a state root on a local disk."
            ),
        ));
    }
    let settings = format!(
        "PRAGMA wal_autocheckpoint = 0; PRAGMA cache_spill = OFF; PRAGMA mmap_size = 0; \
         PRAGMA max_page_count = {DB_TOTAL_PAGES}; PRAGMA cache_size = {CACHE_SIZE}; \
         PRAGMA soft_heap_limit = {SOFT_HEAP_LIMIT};"
    );
    for statement in settings.split_inclusive(';') {
        let statement = statement.trim();
        #[cfg(test)]
        note_pragma(statement);
        run_pragma(conn, statement).map_err(|error| failed(statement, error))?;
    }
    verify_settings(conn).map_err(|mismatch| {
        // A database created with another page size cannot hold this
        // build's WAL and page bounds: name the way out.
        let remedy = if mismatch.contains("page_size") {
            ". Use a compatible 274bot version or a separate correctly owned root"
        } else {
            ""
        };
        SqlFailure::refused(
            FailureReason::Io,
            format!("Preferences refused at {display:?}: {mismatch}{remedy}."),
        )
    })
}

/// Read back every setting the WAL and page limits hold under.
pub(super) fn verify_settings(conn: &Connection) -> Result<(), String> {
    let value = |sql: &str| -> Result<i64, String> {
        conn.query_row(sql, [], |row| row.get::<_, i64>(0))
            .map_err(|error| format!("{sql} could not be read back: {error}"))
    };
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|error| format!("journal_mode could not be read back: {error}"))?;
    let mut checks = vec![
        ("PRAGMA synchronous", 2),
        ("PRAGMA busy_timeout", 0),
        ("PRAGMA wal_autocheckpoint", 0),
        ("PRAGMA cache_spill", 0),
        ("PRAGMA max_page_count", DB_TOTAL_PAGES as i64),
        ("PRAGMA page_size", PAGE_SIZE as i64),
        ("PRAGMA cache_size", CACHE_SIZE),
        ("PRAGMA soft_heap_limit", SOFT_HEAP_LIMIT),
    ];
    if cfg!(target_os = "macos") {
        checks.push(("PRAGMA fullfsync", 1));
        checks.push(("PRAGMA checkpoint_fullfsync", 1));
    }
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(format!("journal_mode is {mode}, expected wal"));
    }
    for (sql, expected) in checks {
        let found = value(sql)?;
        if found != expected {
            return Err(format!("{sql} is {found}, expected {expected}"));
        }
    }
    // `PRAGMA mmap_size` answers no row when memory mapping is compiled
    // out; either way it must not map.
    let mmap: Option<i64> = conn
        .query_row("PRAGMA mmap_size", [], |row| row.get(0))
        .optional()
        .map_err(|error| format!("mmap_size could not be read back: {error}"))?;
    if mmap.unwrap_or(0) != 0 {
        return Err(format!("mmap_size is {mmap:?}, expected 0"));
    }
    match conn.db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE) {
        Ok(true) => {}
        Ok(false) => return Err("close-time checkpoints are enabled".into()),
        Err(error) => return Err(format!("NO_CKPT_ON_CLOSE could not be read back: {error}")),
    }
    for (limit, expected) in [
        (Limit::SQLITE_LIMIT_LENGTH, LENGTH_LIMIT),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, SQL_LENGTH_LIMIT),
        (Limit::SQLITE_LIMIT_VARIABLE_NUMBER, VARIABLE_LIMIT),
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
    ] {
        let found = conn
            .limit(limit)
            .map_err(|error| format!("{limit:?} could not be read back: {error}"))?;
        if found != expected {
            return Err(format!("{limit:?} is {found}, expected {expected}"));
        }
    }
    Ok(())
}

fn run_pragma(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

fn read_head(conn: &Connection) -> Result<StoreVersion, SqlFailure> {
    let raw: Option<Vec<u8>> = conn
        .query_row(
            "SELECT version FROM domain_head WHERE domain = ?1",
            params![PREFERENCES_HEAD],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| refused_by(error, "reading the preferences head"))?;
    match raw {
        None => Ok(StoreVersion::INITIAL),
        Some(raw) => decode_u64(&raw)
            .map(StoreVersion::from_durable)
            .ok_or_else(|| {
                SqlFailure::refused(
                    FailureReason::Checksum,
                    "the stored preferences version is not 8 bytes",
                )
            }),
    }
}

pub(super) fn read_sequence(conn: &Connection) -> Result<StoreVersion, SqlFailure> {
    let raw: Vec<u8> = conn
        .query_row("SELECT sequence FROM store_meta WHERE id = 1", [], |row| {
            row.get(0)
        })
        .map_err(|error| refused_by(error, "reading the version sequence"))?;
    decode_u64(&raw)
        .map(StoreVersion::from_durable)
        .ok_or_else(|| {
            SqlFailure::refused(
                FailureReason::Checksum,
                "the stored version sequence is not 8 bytes",
            )
        })
}

/// The next durable version inside the caller's write transaction: a
/// checked increment of the largest of the stored sequence, the service
/// clock and the head. `Busy` (refuse, never wrap) when spent.
pub(super) fn next_version(
    conn: &Connection,
    clock: Option<StoreVersion>,
) -> Result<StoreVersion, SqlFailure> {
    let base = [Some(read_sequence(conn)?), clock, Some(read_head(conn)?)]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(StoreVersion::INITIAL);
    base.checked_next().ok_or_else(|| {
        SqlFailure::refused(
            FailureReason::Schema,
            "the local-state version space is spent; nothing is reused or wrapped",
        )
    })
}

fn write_head(conn: &Connection, version: StoreVersion) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO domain_head (domain, version) VALUES (?1, ?2)
         ON CONFLICT (domain) DO UPDATE SET version = excluded.version",
        params![PREFERENCES_HEAD, be(version.get())],
    )?;
    Ok(())
}

/// A preference save's own rows: the document and the head.
pub(super) fn write_preference_rows(
    conn: &Connection,
    body: &[u8],
    version: StoreVersion,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO preference_document (id, body) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET body = excluded.body",
        params![body],
    )?;
    write_head(conn, version)
}

/// What a preference save's transaction starts from: the head, and the
/// document when it is not the version the caller holds.
pub(super) fn load_preferences(
    conn: &Connection,
    known: Option<&Durable>,
) -> Result<Loaded<Durable>, SqlFailure> {
    let head = read_head(conn)?;
    let observed = match known {
        Some(known) if known.version == head => None,
        _ => Some(read_document(conn, head)?),
    };
    Ok(Loaded { head, observed })
}

fn read_document(conn: &Connection, version: StoreVersion) -> Result<Durable, SqlFailure> {
    let body: Option<Vec<u8>> = conn
        .query_row(
            "SELECT body FROM preference_document WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| refused_by(error, "reading the preferences document"))?;
    match body {
        Some(body) => Durable::parse(version, &body),
        None => {
            let empty = files::preferences_bytes(&Map::new()).map_err(|_| closed())?;
            Durable::parse(version, &empty)
        }
    }
}

/// A full u64 as the fixed-width big-endian BLOB the schema stores.
pub(super) fn be(value: u64) -> [u8; 8] {
    value.to_be_bytes()
}

pub(super) fn decode_u64(raw: &[u8]) -> Option<u64> {
    <[u8; 8]>::try_from(raw).ok().map(u64::from_be_bytes)
}

/// One saved-state info line of a ledger action (import, defaults after a
/// quarantine, reimport, export, recovery).
pub(super) fn audit_line(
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
pub(super) fn recover_text(display: &str, cause: &str, frontend: Frontend) -> String {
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
pub(super) fn first_read_panicked(root: &StateRoot, message: &str) -> Arc<str> {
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

pub(super) fn closed() -> SqlFailure {
    SqlFailure::refused(
        FailureReason::Dirty,
        "the preferences database is not open; it reopens on the next read",
    )
}

/// The wait an SQLite error asks for, when it is lock contention.
pub(super) fn wait_of(error: &rusqlite::Error) -> Option<WaitCause> {
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            Some(WaitCause::Busy)
        }
        _ => None,
    }
}

/// A store refusal for an SQLite error during `what`: corruption names the
/// recovery path, anything else its cause.
pub(super) fn refused_by(error: rusqlite::Error, what: &str) -> SqlFailure {
    let reason = match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase) => {
            FailureReason::Checksum
        }
        _ => FailureReason::Io,
    };
    SqlFailure::refused(reason, format!("{what}: {error}"))
}

/// A statement failure inside a save, after rollback.
fn statement_failure(error: &rusqlite::Error, domain: LocalStateDomain) -> ErrorCode {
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
pub(super) fn unresolved_detail(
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

#[cfg(test)]
fn sqlite_error(code: std::os::raw::c_int) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)
}
