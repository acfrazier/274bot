//! Owner-only persistence helpers for the vault and the state files beside it.
//!
//! [`write_private_file`] replaces a file and [`create_private_file`] creates
//! one that must not exist yet. Both stage the bytes in a **unique**,
//! exclusively created temp file `0o600` in the target's directory, flush it,
//! and publish it by an atomic name operation, so a reader never sees a torn
//! file, no other writer's temp can be confused with this one, and the umask
//! cannot widen the mode. [`read_private_file`] is the matching reader for
//! state that later decides what the host loads or runs. [`check_private_path`]
//! judges a path's type, owner and mode from its metadata alone, for a file a
//! database connection holds open.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rand_core::{OsRng, RngCore};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;

/// Longest prefix of the target's file name kept in a temp name, so the temp
/// name stays inside the 255-byte component limit however long the target is.
const TEMP_NAME_PREFIX_MAX: usize = 100;
/// Fresh names tried before giving up when every candidate already exists.
const TEMP_NAME_ATTEMPTS: usize = 16;

/// Whether `value` is one safe path component under the state directory:
/// non-empty, not `.` or `..`, and only ASCII letters, digits, `.`, `_` and
/// `-`. Server-profile names and vault components meet this rule when the
/// profile list loads, and a state file keyed by such a name (the bank hint's
/// `<profile>` directory) checks the same rule rather than its own.
pub fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Writes `data` to `path`, replacing any file there, atomically: a reader (or
/// a crash) sees the old bytes or the new bytes, never a mix.
///
/// Every write stages its bytes in its own temp file, `.<name>.<random>.tmp`,
/// created with `create_new` (so it can never be an existing name, a planted
/// symlink or a directory) and `0o600` from the moment it exists, and removes
/// that temp again when the write fails. The target directory is created
/// `0o700` when missing. On Unix it must be owned by this user or root and not
/// writable by group or others: a directory this user owns that is
/// group/other-writable (an older or `umask 002` install) is tightened to
/// `mode & !0o022` on first publication, then re-checked; one owned by anyone
/// else that is writable by others is refused, and a sticky directory such as
/// `/tmp` is accepted as it is (others cannot remove or rename this user's
/// entries in it). That check keeps other users from replacing the file while
/// it is written; a failing one is `PermissionDenied`.
///
/// Threat model: concurrent writers in this process and in other 274bot
/// processes are handled; tampering with the directory from outside 274bot
/// (another program running as this user that moves or replaces its files) is
/// not defended against.
///
/// Writers to the same target inside one process are serialized, so the file
/// left behind is the one whose call returned last. Processes are not
/// serialized against each other: each publication is still atomic and each
/// writer's `Ok` means its own bytes were published, but a later writer
/// replaces an earlier one (last writer wins), so a read-modify-write across
/// processes needs its own lock. A writer that dies leaves its temp file
/// behind; it is never reused or removed by a later call.
///
/// Windows: the temp is unique, exclusive and opened with sharing denied while
/// it is written, but there are no mode bits to check and this crate does not
/// inspect or set ACLs, so the directory's inherited ACL is what protects the
/// file.
pub fn write_private_file(path: &Path, data: &[u8]) -> Result<(), io::Error> {
    publish(path, data, Publish::Replace, &mut || Ok(()))
}

/// [`write_private_file`] with a last look before publication: `check` runs
/// after the bytes are staged and flushed, immediately before the rename. An
/// error from it publishes nothing (the staged file is removed) and is
/// returned. A writer that holds its own cross-process lock uses this to
/// re-check what the target holds at the last moment, so a writer that does
/// not take that lock can replace the target only in the instant between the
/// check and the rename, not during the slow staging write and flush.
pub fn write_private_file_checked(
    path: &Path,
    data: &[u8],
    check: impl FnOnce() -> io::Result<()>,
) -> Result<(), io::Error> {
    let mut check = Some(check);
    publish(path, data, Publish::Replace, &mut || {
        check.take().map_or(Ok(()), |check| check())
    })
}

/// Creates `path` with `data`, failing with [`io::ErrorKind::AlreadyExists`]
/// (and leaving whatever is there untouched) when anything, including a
/// dangling symlink, already has that name. Same staging and directory rules
/// as [`write_private_file`]. Of any number of concurrent callers, in this
/// process or another, exactly one succeeds.
///
/// The staged file is linked to its final name, which the filesystem refuses
/// when the name exists and never replaces. On a filesystem without hard
/// links the final name is instead claimed with `create_new` and written in
/// place: still exclusive, but a crash mid-write leaves a truncated file
/// where a new file was being created (no earlier data is at risk).
pub fn create_private_file(path: &Path, data: &[u8]) -> Result<(), io::Error> {
    publish(path, data, Publish::CreateNew, &mut || Ok(()))
}

#[derive(Clone, Copy)]
enum Publish {
    Replace,
    CreateNew,
}

fn publish(
    path: &Path,
    data: &[u8],
    mode: Publish,
    before_publish: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{}: not a file path", path.display()),
        )
    })?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    ensure_private_dir(dir)?;
    serialized(fs::canonicalize(dir)?.join(name), || {
        publish_staged(dir, name, path, data, mode, before_publish)
    })
}

fn publish_staged(
    dir: &Path,
    name: &OsStr,
    path: &Path,
    data: &[u8],
    mode: Publish,
    before_publish: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let staged = Staged::write(dir, name, data)?;
    if let Err(error) = before_publish() {
        staged.discard();
        return Err(error);
    }
    let published = match mode {
        Publish::Replace => replace(&staged.path, path),
        Publish::CreateNew => link_without_replacing(&staged, path, data),
    };
    if published.is_err() || matches!(mode, Publish::CreateNew) {
        staged.discard();
    }
    published
}

/// How long [`replace`] waits for a Windows refusal to clear: 200 tries
/// 10 ms apart, about two seconds.
const REPLACE_RETRIES: u32 = 200;
const REPLACE_WAIT: std::time::Duration = std::time::Duration::from_millis(10);

/// Renames the staged file over `path`. Windows refuses the rename as access
/// denied while another process holds either file open without delete
/// sharing; the virus scanner reading a file just written is the usual one,
/// and the refusal clears when it closes the file. That refusal is retried for
/// about two seconds before it is returned. Elsewhere the rename runs once.
fn replace(staged: &Path, path: &Path) -> io::Result<()> {
    let mut retries = 0;
    loop {
        match fs::rename(staged, path) {
            Err(error)
                if cfg!(windows)
                    && error.kind() == io::ErrorKind::PermissionDenied
                    && retries < REPLACE_RETRIES =>
            {
                retries += 1;
                std::thread::sleep(REPLACE_WAIT);
            }
            result => return result,
        }
    }
}

/// Publishes the staged file at `path` unless something is there. The staged
/// name is left for the caller to discard.
fn link_without_replacing(staged: &Staged, path: &Path, data: &[u8]) -> io::Result<()> {
    match fs::hard_link(&staged.path, path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        // No hard links here (FAT/exFAT, some network filesystems): claim the
        // final name exclusively and write it in place.
        Err(_) => {
            let mut file = open_exclusive(path)?;
            let claimed = Identity::of(&file)?;
            if let Err(error) = file.write_all(data).and_then(|()| file.sync_all()) {
                drop(file);
                // Another 274bot process may have replaced the name since it
                // was claimed; its file is not this call's to remove.
                if claimed.names(path) {
                    let _ = fs::remove_file(path);
                }
                return Err(error);
            }
            Ok(())
        }
    }
}

/// A temp file this call created.
struct Staged {
    path: PathBuf,
}

impl Staged {
    /// Creates a fresh temp beside the target and fills and flushes it. Any
    /// failure removes the temp again before returning.
    fn write(dir: &Path, name: &OsStr, data: &[u8]) -> io::Result<Self> {
        let prefix: String = name
            .to_string_lossy()
            .chars()
            .take(TEMP_NAME_PREFIX_MAX)
            .collect();
        let mut last = None;
        for _ in 0..TEMP_NAME_ATTEMPTS {
            let path = dir.join(format!(".{prefix}.{:016x}.tmp", OsRng.next_u64()));
            match open_exclusive(&path) {
                Ok(mut file) => {
                    let staged = Staged { path };
                    return match file.write_all(data).and_then(|()| file.sync_all()) {
                        Ok(()) => Ok(staged),
                        Err(error) => {
                            drop(file);
                            staged.discard();
                            Err(error)
                        }
                    };
                }
                // Somebody else's name: never touch it, try another.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = Some(error),
                Err(error) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("no free temp file name")))
    }

    /// Removes the temp this call created.
    fn discard(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Which file a name refers to: device and inode on Unix. There is no stable
/// equivalent in `std` on Windows, where the check always holds and the
/// exclusive, sharing-denied handle stands in for it.
#[cfg(unix)]
struct Identity {
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
impl Identity {
    fn of(file: &File) -> io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    fn names(&self, path: &Path) -> bool {
        fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.dev() == self.dev && meta.ino() == self.ino)
    }
}

#[cfg(not(unix))]
struct Identity;

#[cfg(not(unix))]
impl Identity {
    fn of(_file: &File) -> io::Result<Self> {
        Ok(Self)
    }

    fn names(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
    }
}

fn open_exclusive(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    // Nobody may open, rename or delete the temp while it is being written.
    #[cfg(windows)]
    options.share_mode(0);
    options.open(path)
}

type TargetLocks = HashMap<PathBuf, Arc<Mutex<()>>>;

static TARGET_LOCKS: Mutex<Option<TargetLocks>> = Mutex::new(None);

/// Runs `work` while holding the lock for `key`, so writers to one target
/// within this process take turns. A poisoned registry or target lock fails
/// closed and requires restarting 274bot; it is not recovered automatically.
fn serialized<T>(key: PathBuf, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    serialized_with_registry(&TARGET_LOCKS, key, work)
}

fn serialized_with_registry<T>(
    registry: &Mutex<Option<TargetLocks>>,
    key: PathBuf,
    work: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let lock = registry
        .lock()
        .map_err(|_| {
            io::Error::other(
                "private-file lock registry is poisoned; restart 274bot before writing private files",
            )
        })?
        .get_or_insert_with(HashMap::new)
        .entry(key.clone())
        .or_default()
        .clone();
    let result = {
        let _turn = lock.lock().map_err(|_| {
            io::Error::other(
                "private-file target lock is poisoned; restart 274bot before writing this file",
            )
        })?;
        work()
    };
    // A registry failure after publication must not claim that the write failed.
    if let Ok(mut locks) = registry.lock() {
        // Only the map and this call hold it: nobody is waiting on the target lock.
        if Arc::strong_count(&lock) == 2 {
            if let Some(map) = locks.as_mut() {
                map.remove(&key);
            }
        }
    }
    result
}

/// Creates `dir` `0o700` when missing and makes it fit for staging: on Unix a
/// directory this user owns that group or others can write to (not sticky) is
/// tightened once to `mode & !0o022`, on the opened directory itself, then
/// re-checked; anything still unfit is refused.
#[cfg(unix)]
fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    // `recursive` accepts a directory that already exists, so there is no
    // exists-then-create window.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let euid = current_euid();
    let handle = File::open(dir).ok();
    let mut meta = match &handle {
        Some(handle) => handle.metadata()?,
        None => fs::metadata(dir)?,
    };
    if let Some(handle) = &handle {
        if let Some(mode) = tightened_dir_mode(&facts_of(&meta), euid) {
            // A failure leaves the mode as it was, and the verdict below
            // refuses it with the reason.
            if handle
                .set_permissions(fs::Permissions::from_mode(mode))
                .is_ok()
            {
                meta = handle.metadata()?;
            }
        }
    }
    match dir_verdict(dir, &facts_of(&meta), euid) {
        Ok(()) => Ok(()),
        Err(reason) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: {reason}", dir.display()),
        )),
    }
}

#[cfg(unix)]
fn facts_of(meta: &fs::Metadata) -> DirFacts {
    DirFacts {
        is_dir: meta.is_dir(),
        mode: meta.mode(),
        owner: meta.uid(),
    }
}

/// Creates `dir` (and any missing parents) owner-only where the platform has
/// modes, without judging an existing directory. For the application's own
/// root, so a first creation by the host is never wider than the vault's.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

#[cfg(not(unix))]
fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
struct DirFacts {
    is_dir: bool,
    mode: u32,
    owner: u32,
}

/// The mode to tighten a directory to before staging in it, if it needs it:
/// this user owns it, group or others can write it and it is not sticky.
/// Foreign-owned directories and root-owned ones (when this user is not root)
/// are never touched; the verdict refuses them.
#[cfg(unix)]
fn tightened_dir_mode(facts: &DirFacts, euid: u32) -> Option<u32> {
    let sticky = facts.mode & 0o1000 != 0;
    (facts.is_dir && facts.owner == euid && facts.mode & 0o022 != 0 && !sticky)
        .then_some(facts.mode & 0o7777 & !0o022)
}

/// Whether private state may be staged and published in a directory: owned by
/// this user or root, and not one others can add, remove or rename entries in
/// (group/other write), unless it is sticky, where they can only touch their
/// own entries.
#[cfg(unix)]
fn dir_verdict(path: &Path, facts: &DirFacts, euid: u32) -> Result<(), String> {
    if !facts.is_dir {
        return Err("is not a directory".into());
    }
    if facts.owner != euid && facts.owner != 0 {
        return Err(format!(
            "is owned by another user (uid {}, this process runs as uid {euid}); refusing to \
             keep private state in it. chmod does not change ownership: restore ownership of \
             the directory to the intended user, or use a correctly owned copy",
            facts.owner
        ));
    }
    let sticky = facts.mode & 0o1000 != 0;
    if facts.mode & 0o022 != 0 && !sticky {
        return Err(format!(
            "is writable by other users (mode {:04o}); they could replace the file \
             while it is being written. If you own the directory, run `chmod go-w {}`",
            facts.mode & 0o7777,
            path.display()
        ));
    }
    Ok(())
}

/// What kind of path [`check_private_path`] judges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateKind {
    /// A regular file that holds private state.
    File,
    /// A directory that holds private state.
    Dir,
}

/// Judges the path's type, owner and mode from its metadata alone, without
/// ever opening it: `symlink_metadata` is the only call made. A caller that
/// keeps a database connection open on the path uses this for the live files,
/// because opening and closing a descriptor beside SQLite cancels its POSIX
/// advisory locks.
///
/// A missing path is [`io::ErrorKind::NotFound`]. A refusal is
/// [`io::ErrorKind::PermissionDenied`] with the message `"{path}: {reason}"`.
/// On Unix a file is refused when it is a symlink or not a regular file, when
/// its owner is neither the current user nor root, or when group or others can
/// write it. A directory is refused when it is not a directory (a symlink is
/// not one here), is foreign-owned, or is group/other-writable and not sticky.
/// Group/other read bits alone are accepted, and nothing is changed on disk.
/// Windows has no mode bits here, so only the type is checked.
pub fn check_private_path(path: &Path, kind: PrivateKind) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    let verdict = {
        let euid = current_euid();
        match kind {
            PrivateKind::File => {
                match store_file_verdict(path, &store_facts_of(&meta), euid, u64::MAX) {
                    Verdict::Refuse(reason) => Err(reason),
                    Verdict::Accept | Verdict::Tighten => Ok(()),
                }
            }
            PrivateKind::Dir => dir_verdict(path, &facts_of(&meta), euid),
        }
    };
    #[cfg(not(unix))]
    let verdict = match kind {
        PrivateKind::File if !meta.is_file() => Err("is not a regular file"),
        PrivateKind::Dir if !meta.is_dir() => Err("is not a directory"),
        _ => Ok(()),
    };
    verdict.map_err(|reason| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: {reason}", path.display()),
        )
    })
}

/// The effective user id the owner rule compares against.
#[cfg(unix)]
fn current_euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Reads a persisted state file whose contents later decide what the host
/// loads or runs (the script library, the catalog root), refusing one another
/// user could have written.
///
/// Refused with a clear error: anything that is not a regular file (a FIFO or
/// device would hang or never end), a file larger than `max_bytes`, and, on
/// Unix, a file owned by neither the current user nor root or writable by its
/// group or by others. A file that others can merely read (state written before
/// the `0o600` writer) is tightened to `0o600` in place and read. Checks run on
/// the opened file, not the path, so the file cannot be swapped after the
/// check. A missing file is `NotFound`, which callers treat as a first run.
///
/// Windows has no Unix mode bits here and this crate reads no ACLs, so only the
/// regular-file and size checks apply there. On Unix a filesystem that reports
/// every file as `0o777` is refused like any other group/other-writable file.
pub fn read_private_file(path: &Path, max_bytes: u64) -> io::Result<String> {
    let file = open_for_check(path)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    match store_file_verdict(path, &store_facts_of(&meta), current_euid(), max_bytes) {
        Verdict::Accept => {}
        // Only group/other read bits: the state is not secret, so a failed
        // tighten (read-only mount) does not stop the read.
        Verdict::Tighten => {
            let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
        }
        Verdict::Refuse(reason) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{}: {reason}", path.display()),
            ));
        }
    }
    #[cfg(not(unix))]
    check_regular_and_size(path, &meta, max_bytes)?;
    read_bounded(file, path, max_bytes)
}

/// Reads a file the caller only needs to be a regular file of bounded size (a
/// script source: it lives wherever the operator keeps it, including
/// filesystems that show every file world-writable, so there is no owner or
/// mode check). Opened once without blocking; the shape and size are checked
/// on that open file and the read is bounded, so a swap after the check cannot
/// substitute a FIFO or an endless file. Refusals are `PermissionDenied`; a
/// missing file is `NotFound`.
pub fn read_regular_file(path: &Path, max_bytes: u64) -> io::Result<String> {
    let file = open_for_check(path)?;
    check_regular_and_size(path, &file.metadata()?, max_bytes)?;
    read_bounded(file, path, max_bytes)
}

fn check_regular_and_size(path: &Path, meta: &fs::Metadata, max_bytes: u64) -> io::Result<()> {
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: not a regular file", path.display()),
        ));
    }
    if meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: larger than {max_bytes} bytes", path.display()),
        ));
    }
    Ok(())
}

fn read_bounded(file: File, path: &Path, max_bytes: u64) -> io::Result<String> {
    let mut text = String::new();
    // `take` also bounds a file that grows after the size check.
    file.take(max_bytes.saturating_add(1))
        .read_to_string(&mut text)?;
    if text.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: larger than {max_bytes} bytes", path.display()),
        ));
    }
    Ok(text)
}

/// Opens without blocking on a FIFO (the type check follows) or acquiring a
/// controlling terminal, following symlinks on purpose: the checks below apply
/// to whatever the link resolves to.
fn open_for_check(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    options.open(path)
}

#[cfg(unix)]
struct StoreFacts {
    is_file: bool,
    mode: u32,
    owner: u32,
    len: u64,
}

#[cfg(unix)]
fn store_facts_of(meta: &fs::Metadata) -> StoreFacts {
    StoreFacts {
        is_file: meta.is_file(),
        mode: meta.mode(),
        owner: meta.uid(),
        len: meta.len(),
    }
}

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Accept,
    Tighten,
    Refuse(String),
}

#[cfg(unix)]
fn store_file_verdict(path: &Path, facts: &StoreFacts, euid: u32, max_bytes: u64) -> Verdict {
    if !facts.is_file {
        return Verdict::Refuse("is not a regular file".into());
    }
    if facts.owner != euid && facts.owner != 0 {
        return Verdict::Refuse(format!(
            "is owned by another user (uid {}, this process runs as uid {euid}); refusing \
             state it may have written. chmod does not change ownership: restore ownership \
             of the file to the intended user, or use a correctly owned copy",
            facts.owner
        ));
    }
    if facts.mode & 0o022 != 0 {
        return Verdict::Refuse(format!(
            "is writable by other users (mode {:04o}); refusing state they may have \
             written. If you own the file, run `chmod 600 {}`",
            facts.mode & 0o7777,
            path.display()
        ));
    }
    if facts.len > max_bytes {
        return Verdict::Refuse(format!("is larger than {max_bytes} bytes"));
    }
    if facts.mode & 0o044 != 0 {
        return Verdict::Tighten;
    }
    Verdict::Accept
}


