//! Opening the state database: the private file set, the connection's options and
//! the schema checks.

use super::*;

/// Open the database at `root` without creating it through SQLite: the
/// private directory and an empty private file are made first, then every
/// file of the set is checked by path metadata only. The names of a file no
/// commit has reached are made durable before the call returns
/// ([`publish_names`]), and again at every open until a commit reaches it.
pub(in crate::local_state) fn open_connection(root: &StateRoot) -> Result<Connection, SqlFailure> {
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
pub(in crate::local_state) fn note_connection(root: &StateRoot) {
    let mut counts = CONNECTIONS.lock().unwrap();
    match counts.iter_mut().find(|(path, _)| path == root.path()) {
        Some((_, count)) => *count += 1,
        None => counts.push((root.path().to_path_buf(), 1)),
    }
}

/// The database, `-wal` and `-shm` paths.
pub(in crate::local_state) fn database_set(root: &StateRoot) -> [PathBuf; 3] {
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
pub(in crate::local_state) fn publish_names(
    conn: &Connection,
    root: &StateRoot,
    new_wal: bool,
) -> Result<(), SqlFailure> {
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
pub(in crate::local_state) enum OpenEvent {
    Pragma(String),
    SyncDir { dir: PathBuf, names: Vec<String> },
}

#[cfg(test)]
thread_local! {
    static OPEN_EVENTS: std::cell::RefCell<Vec<OpenEvent>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(in crate::local_state) fn note_pragma(statement: &str) {
    OPEN_EVENTS.with(|events| {
        events
            .borrow_mut()
            .push(OpenEvent::Pragma(statement.to_owned()));
    });
}

#[cfg(test)]
pub(in crate::local_state) fn note_sync(dir: &Path) {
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

pub(in crate::local_state) fn wal_len(root: &StateRoot) -> u64 {
    let [_, wal, _] = database_set(root);
    fs::symlink_metadata(wal).map_or(0, |meta| meta.len())
}

/// The WAL's frame count since its last reset (`F`), from a NOOP checkpoint
/// outside any transaction, under the guard the caller holds. An absent or
/// zero-length WAL of a verified WAL-mode connection is zero; an unknown
/// count is never taken for an empty log.
pub(in crate::local_state) fn wal_frames(
    conn: &Connection,
    root: &StateRoot,
) -> Result<u64, SqlFailure> {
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
pub(in crate::local_state) fn admit_wal(
    conn: &Connection,
    root: &StateRoot,
    pages: u64,
) -> Result<(), SqlFailure> {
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
pub(in crate::local_state) fn begin_write<'c>(
    conn: &'c mut Connection,
    root: &StateRoot,
    _guard: &files::WriteLock,
    what: &str,
) -> Result<rusqlite::Transaction<'c>, SqlFailure> {
    begin_write_reserved(conn, root, _guard, what, MAX_PAGES)
}

/// Reserve a larger admitted domain without increasing the root's WAL cap.
pub(in crate::local_state) fn begin_write_reserved<'c>(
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
pub(in crate::local_state) struct SaveKey {
    pub(in crate::local_state) epoch: u64,
    pub(in crate::local_state) request: RequestId,
    pub(in crate::local_state) clock: Option<StoreVersion>,
}

/// Path-metadata owner, mode and type checks of one file of the set (never
/// an open beside SQLite's own descriptors). A missing file passes.
pub(in crate::local_state) fn check_private(
    path: &Path,
    kind: vault::PrivateKind,
) -> Result<(), SqlFailure> {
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
pub(in crate::local_state) fn configure(
    conn: &Connection,
    display: &str,
) -> Result<(), SqlFailure> {
    conn.busy_timeout(Duration::ZERO)
        .map_err(|error| failed(display, "busy_timeout", error))?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(|error| failed(display, "NO_CKPT_ON_CLOSE", error))?;
    set_length_limits(conn, display)?;
    #[cfg(test)]
    note_pragma("PRAGMA page_size = 4096");
    conn.execute_batch("PRAGMA page_size = 4096")
        .map_err(|error| failed(display, "page_size", error))?;
    // The durability pragmas run before the switch to WAL mode. A new file
    // runs its first transaction (the header with the WAL format version)
    // inside `PRAGMA journal_mode = WAL`, in the rollback journal, and syncs
    // it as the connection is set when that statement runs. On macOS
    // `fullfsync` is what turns that `fsync` into `F_FULLFSYNC` (plan §4.5).
    set_durability(conn, display)?;
    #[cfg(test)]
    note_pragma("PRAGMA journal_mode = WAL");
    enter_wal_mode(conn, display)?;
    apply_wal_settings(conn, display)?;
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

fn failed(display: &str, what: &str, error: rusqlite::Error) -> SqlFailure {
    SqlFailure::refused(
        FailureReason::Io,
        format!("Preferences refused at {display:?}: {what} failed: {error}"),
    )
}

// What a failed statement means: lock contention asks for a retry, a file
// that is not a database (or is corrupt) names the recovery, and
// anything else refuses with the statement. `PRAGMA synchronous` reads the
// schema, so it can answer any of them before `journal_mode` does.
fn classify(display: &str, what: &str, error: rusqlite::Error) -> SqlFailure {
    match wait_of(&error) {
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
        None => failed(display, what, error),
    }
}

fn set_length_limits(conn: &Connection, display: &str) -> Result<(), SqlFailure> {
    for (limit, value) in [
        (Limit::SQLITE_LIMIT_LENGTH, LENGTH_LIMIT),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, SQL_LENGTH_LIMIT),
        (Limit::SQLITE_LIMIT_VARIABLE_NUMBER, VARIABLE_LIMIT),
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
    ] {
        conn.set_limit(limit, value)
            .map_err(|error| failed(display, "a length limit", error))?;
    }
    Ok(())
}

fn set_durability(conn: &Connection, display: &str) -> Result<(), SqlFailure> {
    let durability = if cfg!(target_os = "macos") {
        "PRAGMA synchronous = FULL; PRAGMA fullfsync = ON; PRAGMA checkpoint_fullfsync = ON;"
    } else {
        "PRAGMA synchronous = FULL;"
    };
    for statement in durability.split_inclusive(';') {
        let statement = statement.trim();
        #[cfg(test)]
        note_pragma(statement);
        run_pragma(conn, statement).map_err(|error| classify(display, statement, error))?;
    }
    Ok(())
}

fn enter_wal_mode(conn: &Connection, display: &str) -> Result<(), SqlFailure> {
    let mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|error| classify(display, "journal_mode", error))?;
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
    Ok(())
}

fn apply_wal_settings(conn: &Connection, display: &str) -> Result<(), SqlFailure> {
    let settings = format!(
        "PRAGMA wal_autocheckpoint = 0; PRAGMA cache_spill = OFF; PRAGMA mmap_size = 0; \
         PRAGMA max_page_count = {DB_TOTAL_PAGES}; PRAGMA cache_size = {CACHE_SIZE}; \
         PRAGMA soft_heap_limit = {SOFT_HEAP_LIMIT};"
    );
    for statement in settings.split_inclusive(';') {
        let statement = statement.trim();
        #[cfg(test)]
        note_pragma(statement);
        run_pragma(conn, statement).map_err(|error| failed(display, statement, error))?;
    }
    Ok(())
}

/// Read back every setting the WAL and page limits hold under.
pub(in crate::local_state) fn verify_settings(conn: &Connection) -> Result<(), String> {
    verify_journal(conn)?;
    verify_pragmas(conn)?;
    verify_mmap(conn)?;
    verify_checkpoint_config(conn)?;
    verify_limits(conn)
}

fn pragma_value(conn: &Connection, sql: &str) -> Result<i64, String> {
    conn.query_row(sql, [], |row| row.get::<_, i64>(0))
        .map_err(|error| format!("{sql} could not be read back: {error}"))
}

fn verify_journal(conn: &Connection) -> Result<(), String> {
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|error| format!("journal_mode could not be read back: {error}"))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(format!("journal_mode is {mode}, expected wal"));
    }
    Ok(())
}

fn verify_pragmas(conn: &Connection) -> Result<(), String> {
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
    for (sql, expected) in checks {
        let found = pragma_value(conn, sql)?;
        if found != expected {
            return Err(format!("{sql} is {found}, expected {expected}"));
        }
    }
    Ok(())
}

// `PRAGMA mmap_size` answers no row when memory mapping is compiled out;
// either way it must not map.
fn verify_mmap(conn: &Connection) -> Result<(), String> {
    let mmap: Option<i64> = conn
        .query_row("PRAGMA mmap_size", [], |row| row.get(0))
        .optional()
        .map_err(|error| format!("mmap_size could not be read back: {error}"))?;
    if mmap.unwrap_or(0) != 0 {
        return Err(format!("mmap_size is {mmap:?}, expected 0"));
    }
    Ok(())
}

fn verify_checkpoint_config(conn: &Connection) -> Result<(), String> {
    match conn.db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE) {
        Ok(true) => Ok(()),
        Ok(false) => Err("close-time checkpoints are enabled".into()),
        Err(error) => Err(format!("NO_CKPT_ON_CLOSE could not be read back: {error}")),
    }
}

fn verify_limits(conn: &Connection) -> Result<(), String> {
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

pub(in crate::local_state) fn run_pragma(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

pub(in crate::local_state) fn read_head(conn: &Connection) -> Result<StoreVersion, SqlFailure> {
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

pub(in crate::local_state) fn read_sequence(conn: &Connection) -> Result<StoreVersion, SqlFailure> {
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
pub(in crate::local_state) fn next_version(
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

pub(in crate::local_state) fn write_head(
    conn: &Connection,
    version: StoreVersion,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO domain_head (domain, version) VALUES (?1, ?2)
         ON CONFLICT (domain) DO UPDATE SET version = excluded.version",
        params![PREFERENCES_HEAD, be(version.get())],
    )?;
    Ok(())
}

/// A preference save's own rows: the document and the head.
pub(in crate::local_state) fn write_preference_rows(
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
pub(in crate::local_state) fn load_preferences(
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

pub(in crate::local_state) fn read_document(
    conn: &Connection,
    version: StoreVersion,
) -> Result<Durable, SqlFailure> {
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

pub(in crate::local_state) fn refuse_loose_root(root: &StateRoot) -> Result<(), SqlFailure> {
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

pub(in crate::local_state) fn refuse_unsupported_root(root: &StateRoot) -> Result<(), SqlFailure> {
    refuse_loose_root(root)?;
    check_private(&root.state_dir(), vault::PrivateKind::Dir)?;
    let [path, wal, shm] = database_set(root);
    for file in [&path, &wal, &shm] {
        check_private(file, vault::PrivateKind::File)?;
    }
    refuse_older_database(&path)
}

pub(in crate::local_state) fn older_database(path: &Path, version: i32) -> SqlFailure {
    SqlFailure::refused(
        FailureReason::UnsupportedSavedFormat,
        format!(
            "State database {:?} uses schema {version}. Open it in 274bot 0.3.0 before upgrading.",
            path.display().to_string(),
        ),
    )
}

pub(in crate::local_state) fn refuse_older_database(path: &Path) -> Result<(), SqlFailure> {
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
    let found = read_header_ids(&conn);
    match found {
        Ok((APPLICATION_ID, version)) if version < 8 => Err(older_database(path, version)),
        Err(error) if wait_of(&error).is_some() => Err(SqlFailure::Wait(WaitCause::Busy)),
        // The normal read path classifies malformed or foreign databases.
        _ => Ok(()),
    }
}

fn read_header_ids(conn: &Connection) -> rusqlite::Result<(i32, i32)> {
    Ok((
        conn.query_row("PRAGMA application_id", [], |row| row.get(0))?,
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))?,
    ))
}
