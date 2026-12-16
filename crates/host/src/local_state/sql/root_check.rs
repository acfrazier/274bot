//! Read-only state-root format validation: pre-0.3.0 zero-clobber root check,
//! private-path validation, and database schema header probe.

use super::*;

/// A state root's saved format cannot be opened by this build.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct StateRootFormatError {
    message: String,
}

/// Read-only startup check of `root` before opening saved state. Creates no
/// directory, lockfile, or database file.
pub fn check_state_root_format(root: &StateRoot) -> Result<(), StateRootFormatError> {
    match refuse_unsupported_root(root) {
        Ok(()) | Err(SqlFailure::Wait(_)) => Ok(()),
        Err(SqlFailure::Refused { detail, .. }) => Err(StateRootFormatError {
            message: detail.to_string(),
        }),
    }
}

fn refuse_loose_root(root: &StateRoot) -> Result<(), SqlFailure> {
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
        if !is_disposable_root_entry(&entry) {
            return Err(SqlFailure::refused(
                FailureReason::UnsupportedSavedFormat,
                format!(
                    "Saved state at {:?} has no SQLite database. Open it in 274bot 0.3.0 and 0.3.1 before upgrading.",
                    entry.path(),
                ),
            ));
        }
    }
    Ok(())
}

fn is_disposable_root_entry(entry: &fs::DirEntry) -> bool {
    let name = entry.file_name();
    let bytes = name.as_encoded_bytes();
    if bytes == b"state" {
        return fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.is_dir())
            && state_dir_is_disposable(&entry.path());
    }
    bytes == b"cache"
        || bytes.starts_with(b"cache-")
        || bytes == b"unpack"
        || bytes.starts_with(b"unpack-")
        || bytes.ends_with(b".lock")
        || matches!(
            bytes,
            b"map-cache"
                | b"js-cache"
                | b"logs"
                | b"tui-stderr.log"
                | b"smoke"
                | b"fixtures"
                | b"274bot.navpack"
                | b"289"
                | b"377"
                | b"quester"
                | b".DS_Store"
        )
}

fn state_dir_is_disposable(state_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(state_dir) else {
        return false;
    };
    entries.into_iter().all(is_ok_disposable_state_entry)
}

fn is_ok_disposable_state_entry(entry: io::Result<fs::DirEntry>) -> bool {
    entry.ok().as_ref().is_some_and(is_disposable_state_entry)
}

fn is_disposable_state_entry(entry: &fs::DirEntry) -> bool {
    let name = entry.file_name();
    let bytes = name.as_encoded_bytes();
    match bytes {
        b".DS_Store" | b"state.sqlite3-wal" | b"state.sqlite3-shm" => true,
        b"state.sqlite3" => {
            fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.is_file() && meta.len() == 0)
        }
        _ => bytes.starts_with(b".state.sqlite3.") && bytes.ends_with(b".tmp"),
    }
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
            "State database {:?} uses schema {version}. Open it in 274bot 0.3.1 before upgrading.",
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
        Ok((APPLICATION_ID, version)) if version < USER_VERSION => {
            Err(older_database(path, version))
        }
        _ => Ok(()),
    }
}

fn read_header_ids(conn: &Connection) -> rusqlite::Result<(i32, i32)> {
    Ok((
        conn.query_row("PRAGMA application_id", [], |row| row.get(0))?,
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))?,
    ))
}
