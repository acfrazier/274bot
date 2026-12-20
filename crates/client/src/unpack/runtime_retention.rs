use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use sha2::{Digest, Sha256};

use super::super::{PreparationLock, UnpackError};
use super::*;

pub(super) fn is_negotiation_key(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Register this preparation as an owner of the namespace `key`. With a
/// deadline, `None` means another preparation kept the retention lock
/// past it.
pub(super) fn register_retention_owner(
    revision_root: &Path,
    key: &str,
    until: Option<Instant>,
) -> Result<Option<RetentionLease>, RuntimeCacheError> {
    let Some(_lock) = retention_lock(revision_root, until)? else {
        return Ok(None);
    };
    static NEXT_OWNER: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = revision_root.join(format!(
            ".{key}.owner-{}-{}",
            std::process::id(),
            NEXT_OWNER.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => return Ok(Some(RetentionLease(path))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("register retained snapshot owner: {error}").into()),
        }
    }
}

// Three recent namespaces cover switching servers plus one server update without
// allowing abandoned snapshots to accumulate indefinitely. Owner leases may
// temporarily exceed this bound.
pub(super) const RETAINED_COPY_LIMIT: usize = 3;

/// The revision's `.retention.lock`, waited for until `until` (`None`:
/// as long as it takes). `Ok(None)`: another holder kept it past `until`.
pub(super) fn retention_lock(
    revision_root: &Path,
    until: Option<Instant>,
) -> Result<Option<PreparationLock>, UnpackError> {
    let path = revision_root.join(".retention.lock");
    match until {
        None => PreparationLock::acquire(&path).map(Some),
        Some(until) => PreparationLock::acquire_until(&path, until),
    }
}

/// Keep the most recently used namespaces and any namespace that a live or
/// unknown process may still read/write. Persistent preparation-lock inodes are
/// separate and never removed. The old unnamespaced layout is not visited.
/// False when another holder kept the retention lock past `until`; an
/// unusable lock skips pruning.
pub(super) fn prune_retained_copies(
    revision_root: &Path,
    newest: &str,
    until: Option<Instant>,
) -> bool {
    let lock = match retention_lock(revision_root, until) {
        Ok(Some(lock)) => lock,
        Ok(None) => return false,
        Err(_) => return true,
    };
    prune_retained_copies_with_liveness(
        revision_root,
        newest,
        std::process::id(),
        process_is_alive,
    );
    drop(lock);
    true
}

pub(super) fn stamp_retained_root(revision_root: &Path, newest: &str) -> bool {
    let stamped = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(revision_root.join(newest).join(".last-used"))
        .and_then(|stamp| stamp.set_modified(std::time::SystemTime::now()));
    stamped.is_ok()
}

pub(super) fn retention_candidate_time(path: &Path) -> Result<std::time::SystemTime, ()> {
    let metadata = match std::fs::metadata(path.join(".last-used")) {
        Ok(metadata) => metadata,
        // Namespaces retained before recency tracking are oldest.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(std::time::SystemTime::UNIX_EPOCH);
        }
        Err(_) => return Err(()),
    };
    metadata.modified().map_err(|_| ())
}

pub(super) fn retain_or_remove_dead_owner(
    entry: &std::fs::DirEntry,
    key: &str,
    owner: &str,
    self_pid: u32,
    is_alive: impl Fn(u32) -> bool,
    protected: &mut HashSet<String>,
) {
    match parse_runtime_staging_name(&format!(".runtime-{owner}")) {
        Some((pid, _)) if pid != self_pid && !is_alive(pid) => {
            let _ = std::fs::remove_file(entry.path());
        }
        _ => {
            protected.insert(key.to_owned());
        }
    }
}

pub(super) type RetentionCandidate = (String, PathBuf, std::time::SystemTime);

pub(super) fn read_retention_candidates(
    revision_root: &Path,
    self_pid: u32,
    is_alive: impl Fn(u32) -> bool,
) -> Result<(HashSet<String>, Vec<RetentionCandidate>), ()> {
    let Ok(entries) = std::fs::read_dir(revision_root) else {
        return Err(());
    };
    let mut protected = HashSet::new();
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if is_negotiation_key(name) && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let path = entry.path();
            let last_used = match retention_candidate_time(&path) {
                Ok(time) => time,
                Err(()) => return Err(()),
            };
            candidates.push((name.to_owned(), path, last_used));
            continue;
        }
        let Some((key, owner)) = name.strip_prefix('.').and_then(|n| n.split_once(".owner-"))
        else {
            continue;
        };
        if !is_negotiation_key(key) {
            continue;
        }
        retain_or_remove_dead_owner(&entry, key, owner, self_pid, &is_alive, &mut protected);
    }
    Ok((protected, candidates))
}

pub(super) fn prune_retained_copies_with_liveness(
    revision_root: &Path,
    newest: &str,
    self_pid: u32,
    is_alive: impl Fn(u32) -> bool,
) {
    // Updating a dedicated stamp, rather than the namespace directory's mtime,
    // records verified reuse as well as publication. The time is set outright:
    // rewriting an empty stamp writes no data, and Windows then leaves its
    // modification time alone. A failed stamp must not cause another server's
    // reusable assets to be evicted.
    if !stamp_retained_root(revision_root, newest) {
        return;
    }
    let Ok((protected, mut candidates)) =
        read_retention_candidates(revision_root, self_pid, &is_alive)
    else {
        return;
    };
    candidates.sort_unstable_by(|(a, _, a_time), (b, _, b_time)| {
        // The just-verified key stays first even if the wall clock moved back.
        (b == newest, b_time, b).cmp(&(a == newest, a_time, a))
    });
    for (key, path, _) in candidates.drain(..).skip(RETAINED_COPY_LIMIT) {
        if !protected.contains(&key) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

pub(super) fn negotiation_key(checksums: &[i32; 9]) -> String {
    let mut hash = Sha256::new();
    for crc in checksums {
        hash.update(crc.to_be_bytes());
    }
    format!("{:x}", hash.finalize())
}

/// Only candidate paths are enumerated here: readiness/digests and server CRCs
/// are checked by the existing publisher and refresh core under the lock.
pub(super) fn retained_jag_sources(root: &Path) -> Vec<PathBuf> {
    let Ok(transfers) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    for transfer in transfers.flatten() {
        if !transfer.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(versions) = std::fs::read_dir(transfer.path()) else {
            continue;
        };
        for version in versions.flatten() {
            if version.file_type().is_ok_and(|kind| kind.is_dir()) {
                sources.push(version.path());
            }
        }
    }
    sources.sort();
    sources
}

pub(super) fn hashes(dir: &Path, names: &[&str]) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let mut buffer = vec![0; 1024 * 1024];
    for name in names {
        let path = dir.join(name);
        let mut file =
            std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut hash = Sha256::new();
        loop {
            let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        out.insert(name.to_string(), format!("{:x}", hash.finalize()));
    }
    Ok(out)
}
