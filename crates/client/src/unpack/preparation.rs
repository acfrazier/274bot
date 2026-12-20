use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::client::http_reply::BodyProof;
use crate::client::Client;
use crate::io::packet::Packet;
use crate::Transport;

use super::*;

/// Where the update server (asset origin) lives for a cache fetch. The fetch
/// reuses the client's real `/crc` + `getJagFile` machinery, so a fetched jag
/// is CRC-checked and persisted exactly like `maininit`'s own fetch.
#[derive(Debug, Clone, Copy)]
pub struct FetchEndpoint<'a> {
    pub transport: Transport,
    pub host: &'a str,
    pub port: u16,
}

/// Result of a pre-freeze `/crc` negotiation that materializes jags into an
/// explicit destination directory. Source directories are read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JagRefresh {
    /// Negotiated 9-slot checksum array (`title`..`sounds` at 1..8).
    pub checksums: [i32; 9],
    /// Packs downloaded into `dest` because they were missing or mismatched.
    pub fetched: Vec<String>,
    /// Packs reused from dest or a source file whose CRC already matched.
    pub reused: Vec<String>,
}

/// What ordered preparation achieved for one cache identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotPreparation {
    /// The selected version's snapshot is complete and usable.
    Ready {
        version: String,
        dir: String,
        models: u32,
        anim_records: u32,
        /// Where the record payloads came from: `local-store` or
        /// `update-server`.
        source: &'static str,
        /// Jag packs fetched from the update server (empty on a warm start).
        fetched: Vec<String>,
        /// True when this attempt published the snapshot (cold start or
        /// repair); false when it reused an already complete snapshot.
        published: bool,
    },
    /// No usable snapshot after every available source was tried: clients
    /// keep the OnDemand fallback.
    Unavailable { reason: String },
}

impl SnapshotPreparation {
    pub fn is_ready(&self) -> bool {
        matches!(self, SnapshotPreparation::Ready { .. })
    }
}

/// Process-wide one-time-work evidence for cache preparation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrepareCounters {
    /// Preparation attempts actually executed (one per cold/repair request;
    /// concurrent callers share an attempt).
    pub attempts: u64,
    /// Jag packs fetched from the update server.
    pub jags_fetched: u64,
    /// Attempts that published a snapshot (cold start or repair).
    pub snapshots_published: u64,
    /// Attempts that found the snapshot already complete (warm start).
    pub warm_reuses: u64,
    /// Attempts whose snapshot was filled from the update-server entry
    /// protocol instead of the local file store.
    pub network_fills: u64,
    /// Snapshot injects actually run: the process-wide boot inject loads the
    /// stores once per cache identity, so two clients share one injection.
    pub injections: u64,
}

/// Ordered preparation for the selected cache version: validate the snapshot,
/// fetch only genuinely missing jag packs through the update-server fetch,
/// unpack from the local store — or, when that store is absent or incomplete,
/// fill the snapshot from `source` (the client's update-protocol worker) —
/// and report the outcome. At most one attempt runs per cache identity at a
/// time; concurrent callers wait for it and share its outcome. A completed
/// success is reused for the whole process; a failed attempt is not cached, so
/// a later request retries.
pub fn prepare_snapshot(
    cache_dir: &str,
    out_dir: &str,
    endpoint: Option<FetchEndpoint<'_>>,
    source: Option<&mut dyn EntrySource>,
) -> Arc<SnapshotPreparation> {
    let key = snapshot_key(cache_dir, out_dir);
    let (outcome, _ran) = once_per_key(&SNAPSHOT_PREPARE, &key, || {
        let prepared = Arc::new(attempt_prepare(cache_dir, out_dir, endpoint, source));
        match &*prepared {
            SnapshotPreparation::Ready { .. } => Outcome::Success(prepared),
            SnapshotPreparation::Unavailable { .. } => Outcome::Failure(prepared),
        }
    });
    outcome
}

/// Process-wide preparation counters (one-time-work evidence).
pub fn prepare_counters() -> PrepareCounters {
    PrepareCounters {
        attempts: PREPARE_ATTEMPTS.load(Ordering::Relaxed),
        jags_fetched: PREPARE_FETCHED.load(Ordering::Relaxed),
        snapshots_published: PREPARE_PUBLISHED.load(Ordering::Relaxed),
        warm_reuses: PREPARE_REUSED.load(Ordering::Relaxed),
        network_fills: PREPARE_NETWORK.load(Ordering::Relaxed),
        injections: PREPARE_INJECTS.load(Ordering::Relaxed),
    }
}

pub(super) fn fetch_missing_packs(
    cache_dir: &str,
    endpoint: Option<FetchEndpoint<'_>>,
    missing: &[&str],
) -> Result<Vec<String>, String> {
    if missing.is_empty() {
        return Ok(Vec::new());
    }
    let Some(endpoint) = endpoint else {
        return Err(format!(
            "cache pack files missing ({}); no update-server endpoint for the fetch",
            missing.join(", ")
        ));
    };
    fetch_jags(cache_dir, endpoint, missing).map_err(|error| format!("cache fetch failed: {error}"))
}

fn fetch_required_packs(
    cache_dir: &str,
    endpoint: Option<FetchEndpoint<'_>>,
) -> Result<Vec<String>, SnapshotPreparation> {
    let missing: Vec<&str> = JAGS
        .into_iter()
        .filter(|name| !Path::new(cache_dir).join(name).is_file())
        .collect();
    fetch_missing_packs(cache_dir, endpoint, &missing)
        .map_err(|reason| SnapshotPreparation::Unavailable { reason })
}

fn read_prepare_versionlist(cache_dir: &str) -> Result<Vec<u8>, SnapshotPreparation> {
    read_versionlist(cache_dir).map_err(|error| SnapshotPreparation::Unavailable {
        reason: format!("selected cache versionlist unreadable after fetch: {error}"),
    })
}

fn reuse_prepared_snapshot(version: String, manifest: Manifest) -> SnapshotPreparation {
    PREPARE_REUSED.fetch_add(1, Ordering::Relaxed);
    SnapshotPreparation::Ready {
        version,
        dir: manifest.dir,
        models: manifest.models.unpacked,
        anim_records: manifest.anims.unpacked,
        source: if manifest.source == "update-server" {
            "update-server"
        } else {
            "local-store"
        },
        fetched: Vec::new(),
        published: false,
    }
}

fn publish_local_snapshot(cache_dir: &str, out_dir: &str) -> Result<Manifest, String> {
    unpack_cache(cache_dir, out_dir).map_err(|error| format!("local store: {error}"))
}

fn fill_network_snapshot(
    cache_dir: &str,
    out_dir: &str,
    source: &mut dyn EntrySource,
    fetched: Vec<String>,
    reasons: &mut Vec<String>,
) -> SnapshotPreparation {
    match fetch_snapshot(cache_dir, out_dir, source) {
        Ok(manifest) => {
            PREPARE_PUBLISHED.fetch_add(1, Ordering::Relaxed);
            PREPARE_NETWORK.fetch_add(1, Ordering::Relaxed);
            SnapshotPreparation::Ready {
                version: manifest.version,
                dir: manifest.dir,
                models: manifest.models.unpacked,
                anim_records: manifest.anims.unpacked,
                source: "update-server",
                fetched,
                published: true,
            }
        }
        Err(error) => {
            reasons.push(format!("update-server fill: {error}"));
            SnapshotPreparation::Unavailable {
                reason: reasons.join("; "),
            }
        }
    }
}

pub(super) fn attempt_prepare(
    cache_dir: &str,
    out_dir: &str,
    endpoint: Option<FetchEndpoint<'_>>,
    source: Option<&mut dyn EntrySource>,
) -> SnapshotPreparation {
    PREPARE_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
    let fetched = match fetch_required_packs(cache_dir, endpoint) {
        Ok(fetched) => fetched,
        Err(unavailable) => return unavailable,
    };
    let versionlist = match read_prepare_versionlist(cache_dir) {
        Ok(versionlist) => versionlist,
        Err(unavailable) => return unavailable,
    };
    let version = version_hash(&versionlist);
    if let SnapshotState::Ready(manifest) =
        snapshot_state_for_version(out_dir, &version, &versionlist)
    {
        return reuse_prepared_snapshot(version, manifest);
    }
    let mut reasons = Vec::new();
    match publish_local_snapshot(cache_dir, out_dir) {
        Ok(manifest) => {
            PREPARE_PUBLISHED.fetch_add(1, Ordering::Relaxed);
            return SnapshotPreparation::Ready {
                version: manifest.version,
                dir: manifest.dir,
                models: manifest.models.unpacked,
                anim_records: manifest.anims.unpacked,
                source: "local-store",
                fetched,
                published: true,
            };
        }
        Err(reason) => reasons.push(reason),
    }
    match source {
        Some(source) => fill_network_snapshot(cache_dir, out_dir, source, fetched, &mut reasons),
        None => {
            reasons.push("no update-server entry source is available for a cold fill".to_string());
            SnapshotPreparation::Unavailable {
                reason: reasons.join("; "),
            }
        }
    }
}

/// Fetch the named jag packs through the client's update-server fetch: one
/// `/crc` read for the checksum slots, then one CRC-checked GET per file that
/// persists into `cache_dir`.
pub(super) fn fetch_jags(
    cache_dir: &str,
    endpoint: FetchEndpoint<'_>,
    missing: &[&str],
) -> Result<Vec<String>, UnpackError> {
    let checksums = Client::get_jag_checksums_for(endpoint.transport, endpoint.host, endpoint.port)
        .map_err(|e| UnpackError::new(format!("update server /crc: {e}")))?;
    let mut fetched = Vec::with_capacity(missing.len());
    for name in missing {
        let index = JAG_INDEX
            .iter()
            .find(|(jag, _)| jag == name)
            .map(|(_, index)| *index)
            .ok_or_else(|| UnpackError::new(format!("{name}: not a jag pack file")))?;
        Client::get_jag_file_for(crate::JagFileSpec {
            transport: endpoint.transport,
            cache_dir,
            host: endpoint.host,
            port: endpoint.port,
            filename: name,
            index,
            checksums: &checksums,
        })
        .ok_or_else(|| UnpackError::new(format!("{name}: fetch or CRC check failed")))?;
        fetched.push((*name).to_string());
    }
    PREPARE_FETCHED.fetch_add(fetched.len() as u64, Ordering::Relaxed);
    Ok(fetched)
}

/// Negotiate `/crc` and materialize every jag into `dest`.
///
/// Existing dest files whose CRC matches the server slot are kept. Otherwise a
/// matching file is copied from `sources` (never written). Remaining packs are
/// fetched with CRC-checked persist into `dest` only. `sources` are not
/// modified.
pub fn refresh_jags(
    sources: &[&Path],
    dest: &Path,
    endpoint: FetchEndpoint<'_>,
) -> Result<JagRefresh, UnpackError> {
    if sources.iter().any(|source| same_path(source, dest)) {
        return Err(UnpackError::new(
            "jag destination must not be a source directory",
        ));
    }
    let checksums =
        Client::get_jag_checksums_checked(endpoint.transport, endpoint.host, endpoint.port)
            .map_err(|e| UnpackError::asset(format!("update server /crc: {}", e.message()), e))?;
    refresh_jags_with_checksums(sources, dest, endpoint, checksums)
}

pub(super) fn refresh_jags_with_checksums(
    sources: &[&Path],
    dest: &Path,
    endpoint: FetchEndpoint<'_>,
    checksums: [i32; 9],
) -> Result<JagRefresh, UnpackError> {
    prepare_jag_dest(sources, dest)?;
    let mut refresh = JagRefresh {
        checksums,
        fetched: Vec::new(),
        reused: Vec::new(),
    };
    for slot in 0..JAG_INDEX.len() {
        refresh_jag(sources, dest, endpoint, slot, &mut refresh)?;
    }
    PREPARE_FETCHED.fetch_add(refresh.fetched.len() as u64, Ordering::Relaxed);
    Ok(refresh)
}

/// Check and create the jag destination before any pack is materialized.
pub(super) fn prepare_jag_dest(sources: &[&Path], dest: &Path) -> Result<(), UnpackError> {
    if sources.iter().any(|source| same_path(source, dest)) {
        return Err(UnpackError::new(
            "jag destination must not be a source directory",
        ));
    }
    dest.to_str().ok_or_else(|| {
        UnpackError::new(format!("cache dest {} must be valid UTF-8", dest.display()))
    })?;
    std::fs::create_dir_all(dest).map_err(|e| UnpackError::io("create jag dest", e))
}

/// Materialize pack `JAG_INDEX[slot]` into `dest`: keep a matching dest file,
/// else copy a matching source, else one CRC-checked download. At most one
/// update-server request.
pub(super) fn refresh_jag(
    sources: &[&Path],
    dest: &Path,
    endpoint: FetchEndpoint<'_>,
    slot: usize,
    refresh: &mut JagRefresh,
) -> Result<(), UnpackError> {
    if reuse_jag(sources, dest, slot, refresh)? {
        return Ok(());
    }
    download_jag(dest, endpoint, slot, refresh)
}

/// The local part of [`refresh_jag`]: keep a matching dest file or copy a
/// matching source. False when the pack must be downloaded.
pub(super) fn reuse_jag(
    sources: &[&Path],
    dest: &Path,
    slot: usize,
    refresh: &mut JagRefresh,
) -> Result<bool, UnpackError> {
    let (name, index) = JAG_INDEX[slot];
    let expected = refresh.checksums[index];
    let dest_file = dest.join(name);
    if file_crc_matches(&dest_file, expected) {
        refresh.reused.push(name.to_string());
        return Ok(true);
    }
    for source in sources {
        let candidate = source.join(name);
        if file_crc_matches(&candidate, expected) {
            let bytes = std::fs::read(&candidate)
                .map_err(|e| UnpackError::io(&format!("reuse {name}"), e))?;
            if Packet::getcrc(&bytes, 0, bytes.len()) != expected {
                return Err(UnpackError::new(format!(
                    "source {name} changed during preparation"
                )));
            }
            std::fs::write(&dest_file, &bytes)
                .map_err(|e| UnpackError::io(&format!("reuse {name}"), e))?;
            refresh.reused.push(name.to_string());
            return Ok(true);
        }
    }
    Ok(false)
}

/// The download part of [`refresh_jag`], waiting for the whole response.
pub(super) fn download_jag(
    dest: &Path,
    endpoint: FetchEndpoint<'_>,
    slot: usize,
    refresh: &mut JagRefresh,
) -> Result<(), UnpackError> {
    let (name, index) = JAG_INDEX[slot];
    Client::get_jag_file_checked(crate::JagFileSpec {
        transport: endpoint.transport,
        cache_dir: jag_dest_str(dest)?,
        host: endpoint.host,
        port: endpoint.port,
        filename: name,
        index,
        checksums: &refresh.checksums,
    })
    .map_err(|e| jag_fetch_error(slot, e))?;
    confirm_jag_download(dest, slot, refresh)
}

/// Start the download part of [`refresh_jag`] as a stepped fetch to
/// `addrs`, the endpoint host's looked-up addresses; finish it with
/// [`accept_jag_download`].
pub(super) fn start_jag_download(
    endpoint: FetchEndpoint<'_>,
    addrs: &[std::net::SocketAddr],
    slot: usize,
    refresh: &JagRefresh,
) -> Result<http::HttpFetch, UnpackError> {
    let (name, index) = JAG_INDEX[slot];
    let crc = refresh.checksums[index];
    http::HttpFetch::start(
        endpoint.transport,
        endpoint.host,
        addrs,
        &format!("/{name}{crc}"),
        BodyProof::Crc(crc),
    )
    .map_err(|e| jag_fetch_error(slot, e))
}

/// Check and persist the body of a [`start_jag_download`] fetch as
/// [`download_jag`] does.
pub(super) fn accept_jag_download(
    dest: &Path,
    slot: usize,
    refresh: &mut JagRefresh,
    bytes: Vec<u8>,
) -> Result<(), UnpackError> {
    let (name, index) = JAG_INDEX[slot];
    Client::accept_jag_download(jag_dest_str(dest)?, name, refresh.checksums[index], bytes)
        .map_err(|e| jag_fetch_error(slot, e))?;
    confirm_jag_download(dest, slot, refresh)
}

pub(super) fn jag_fetch_error(
    slot: usize,
    error: crate::client::client::AssetFetchError,
) -> UnpackError {
    let (name, _) = JAG_INDEX[slot];
    UnpackError::asset(format!("{name}: fetch or CRC check failed"), error)
}

pub(super) fn jag_dest_str(dest: &Path) -> Result<&str, UnpackError> {
    dest.to_str().ok_or_else(|| {
        UnpackError::new(format!("cache dest {} must be valid UTF-8", dest.display()))
    })
}

pub(super) fn confirm_jag_download(
    dest: &Path,
    slot: usize,
    refresh: &mut JagRefresh,
) -> Result<(), UnpackError> {
    let (name, index) = JAG_INDEX[slot];
    if !file_crc_matches(&dest.join(name), refresh.checksums[index]) {
        return Err(UnpackError::new(format!(
            "{name}: CRC-checked download was not persisted"
        )));
    }
    refresh.fetched.push(name.to_string());
    Ok(())
}

pub(super) fn file_crc_matches(path: &Path, crc: i32) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => Packet::getcrc(&bytes, 0, bytes.len()) == crc,
        Err(_) => false,
    }
}

pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(left), Ok(right)) => left == right,
        _ => a == b,
    }
}

/// The client boot path: ordered preparation followed by the process-wide
/// inject. `first` is true for the process' first client on this cache
/// identity, so status lines print once instead of once per slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotBoot {
    Ready {
        loaded: Loaded,
        first: bool,
        /// True when this boot prepared the snapshot (cold start or repair).
        published: bool,
    },
    /// No usable snapshot; the caller keeps the OnDemand fallback.
    Degraded { reason: String, first: bool },
}

/// Check, prepare (fetch/unpack as needed) and inject the selected version's
/// snapshot. Never fatal: an unusable snapshot returns [`SnapshotBoot::Degraded`]
/// with the reason, and the caller falls back to the OnDemand path. `source`
/// is the caller's OnDemand worker, used only when the local store cannot
/// supply a complete snapshot.
pub fn boot_snapshot(
    cache_dir: &str,
    out_dir: &str,
    endpoint: Option<FetchEndpoint<'_>>,
    source: Option<&mut dyn EntrySource>,
) -> SnapshotBoot {
    match &*prepare_snapshot(cache_dir, out_dir, endpoint, source) {
        SnapshotPreparation::Ready { published, .. } => {
            match load_snapshot_once(cache_dir, out_dir) {
                Ok((loaded, first)) => SnapshotBoot::Ready {
                    loaded,
                    first,
                    published: *published,
                },
                Err(e) => SnapshotBoot::Degraded {
                    reason: format!("snapshot inject failed: {e}"),
                    first: claim_boot_report(cache_dir, out_dir),
                },
            }
        }
        SnapshotPreparation::Unavailable { reason } => SnapshotBoot::Degraded {
            reason: reason.clone(),
            first: claim_boot_report(cache_dir, out_dir),
        },
    }
}

/// True the first time this process reports the boot outcome for a cache
/// identity: per-slot warning noise is what this prevents.
pub(super) fn claim_boot_report(cache_dir: &str, out_dir: &str) -> bool {
    static REPORTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let reported = REPORTED.get_or_init(|| Mutex::new(HashSet::new()));
    let mut reported = reported.lock().unwrap_or_else(|p| p.into_inner());
    reported.insert(snapshot_key(cache_dir, out_dir))
}

/// Identity of one prepared snapshot: the cache directory it was unpacked
/// from and the snapshot root it was published to.
pub(super) fn snapshot_key(cache_dir: &str, out_dir: &str) -> String {
    format!("{cache_dir}\u{1}{out_dir}")
}

/// The outcome of one once-per-key attempt. A `Failure` is shared with the
/// callers that waited for the attempt, but is not reused by later callers:
/// they run a fresh attempt.
#[derive(Debug, Clone)]
pub(super) enum Outcome<T> {
    Success(T),
    Failure(T),
}

#[derive(Debug)]
pub(super) struct OnceTable<T> {
    /// Recorded outcome per key (the newest attempt's).
    record: HashMap<String, Outcome<T>>,
    /// Keys whose attempt is currently running.
    in_flight: HashSet<String>,
}

impl<T> Default for OnceTable<T> {
    fn default() -> Self {
        OnceTable {
            record: HashMap::new(),
            in_flight: HashSet::new(),
        }
    }
}

pub(super) type OnceCell<T> = OnceLock<(Mutex<OnceTable<T>>, Condvar)>;

/// Run `work` at most once at a time per `key` in this process. Concurrent
/// callers wait for the running attempt and share its outcome, success or
/// failure. A recorded success is returned to every later caller; a recorded
/// failure is only shared with callers that actually waited for it, so a
/// later request retries instead of inheriting a stale failure. The returned
/// bool is true for the caller that ran the work.
pub(super) fn once_per_key<T: Clone>(
    cell: &'static OnceCell<T>,
    key: &str,
    work: impl FnOnce() -> Outcome<T>,
) -> (T, bool) {
    let (lock, cv) = cell.get_or_init(|| (Mutex::new(OnceTable::default()), Condvar::new()));
    let mut waited = false;
    let mut table = lock.lock().unwrap_or_else(|p| p.into_inner());
    loop {
        match table.record.entry(key.to_string()) {
            Entry::Occupied(entry) => match entry.get() {
                Outcome::Success(outcome) => return (outcome.clone(), false),
                Outcome::Failure(outcome) if waited => return (outcome.clone(), false),
                Outcome::Failure(_) => {}
            },
            Entry::Vacant(_) => {}
        }
        if table.in_flight.contains(key) {
            waited = true;
            table = cv.wait(table).unwrap_or_else(|p| p.into_inner());
            continue;
        }
        table.in_flight.insert(key.to_string());
        break;
    }
    drop(table);

    let outcome = work();

    let mut table = lock.lock().unwrap_or_else(|p| p.into_inner());
    table.in_flight.remove(key);
    table.record.insert(key.to_string(), outcome.clone());
    cv.notify_all();
    drop(table);
    (outcome_value(outcome), true)
}

pub(super) fn outcome_value<T>(outcome: Outcome<T>) -> T {
    match outcome {
        Outcome::Success(value) | Outcome::Failure(value) => value,
    }
}

pub(super) static SNAPSHOT_INJECT: OnceCell<Result<Loaded, String>> = OnceLock::new();
pub(super) static SNAPSHOT_PREPARE: OnceCell<Arc<SnapshotPreparation>> = OnceLock::new();

pub(super) static PREPARE_ATTEMPTS: AtomicU64 = AtomicU64::new(0);
pub(super) static PREPARE_FETCHED: AtomicU64 = AtomicU64::new(0);
pub(super) static PREPARE_PUBLISHED: AtomicU64 = AtomicU64::new(0);
pub(super) static PREPARE_REUSED: AtomicU64 = AtomicU64::new(0);
pub(super) static PREPARE_NETWORK: AtomicU64 = AtomicU64::new(0);
pub(super) static PREPARE_INJECTS: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub fn reset_snapshot_inject_for_tests() {
    let (lock, _) =
        SNAPSHOT_INJECT.get_or_init(|| (Mutex::new(OnceTable::default()), Condvar::new()));
    lock.lock()
        .unwrap_or_else(|p| p.into_inner())
        .record
        .clear();
}

#[cfg(test)]
pub fn reset_preparation_for_tests() {
    let (lock, _) =
        SNAPSHOT_PREPARE.get_or_init(|| (Mutex::new(OnceTable::default()), Condvar::new()));
    lock.lock()
        .unwrap_or_else(|p| p.into_inner())
        .record
        .clear();
}
