//! Cache snapshot lifecycle: ordered preparation, complete publication and
//! process-wide reuse for the local `main_file_cache`. The host runs this once
//! per cache version: every non-empty file from the idx archives is stripped
//! of its gzip + 2-byte version trailer and written as a length-prefixed
//! record into a versioned snapshot under `~/.274bot/unpack/<version>/`, so
//! later boots inject the unpacked data without re-reading the live
//! (mutating) cache.
//!
//! Ordered preparation (see [`prepare_snapshot`] / [`boot_snapshot`]):
//!
//! 1. read the selected cache's versionlist and hash it into the version;
//! 2. validate the snapshot already present for that version ([`SnapshotState`]);
//! 3. fetch only genuinely missing jag packs through the client's real
//!    update-server fetch (`/crc` + `getJagFile`), CRC-checked and persisted;
//! 4. unpack into a staging directory; publish payloads and integrity metadata
//!    first, with the completion manifest renamed last;
//! 5. inject the verified snapshot into the process-wide model/anim stores.
//!
//! A snapshot is [`SnapshotState::Ready`] only when its completion manifest
//! proves it was published whole *and* matches the selected cache version; a
//! metadata-bearing snapshot additionally verifies stream hashes for all
//! twelve payload files, the exact versionlist bytes, and the manifest itself.
//! Runtime-retained snapshots are namespaced by negotiated revision and held
//! under a cross-process preparation lock while JAGs and snapshot state are
//! refreshed or published. `PreparationLock` uses a persistent lock-file inode:
//! callers must never remove the lock file after releasing it.
//! The size-only legacy check remains for non-runtime callers. Runtime retained
//! snapshot reads require the integrity marker.

#[cfg(test)]
use std::collections::HashMap;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
#[cfg(test)]
use std::io::Write;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::sync::Arc;
use std::time::Instant;

#[cfg(test)]
use crate::io::ondemand::cache_read;
#[cfg(test)]
use crate::io::packet::Packet;

mod preparation;
mod publication;
mod snapshot;
mod store;
use preparation::{
    accept_jag_download, download_jag, jag_fetch_error, once_per_key, prepare_jag_dest, reuse_jag,
    snapshot_key, start_jag_download, Outcome, PREPARE_FETCHED, PREPARE_INJECTS, SNAPSHOT_INJECT,
};
pub use preparation::{
    boot_snapshot, prepare_counters, prepare_snapshot, refresh_jags, FetchEndpoint, JagRefresh,
    PrepareCounters, SnapshotBoot, SnapshotPreparation,
};
#[cfg(test)]
pub use preparation::{reset_preparation_for_tests, reset_snapshot_inject_for_tests};
#[cfg(test)]
use publication::sweep_retained_staging;
use publication::{
    create_staging_dir, publish_snapshot, publish_staged, retain_completed_snapshot, stage_jags,
    stage_manifest, verify_published, ManifestInput,
};
use snapshot::{checked_snapshot_state, file_size, read_versionlist};
#[cfg(test)]
use snapshot::{manifest_from_text, manifest_text};
pub use snapshot::{selected_version, snapshot_state, snapshot_state_for_version, version_hash};
pub(crate) use store::file_store_dir;
use store::ArchiveTables;
#[cfg(test)]
use store::StorePayload;
use store::{decode_record, encode_record, read_archive_tables};
#[cfg(test)]
use store::{gunzip, idx_size, unpack_archive};

/// `main_file_cache` archive index per OnDemand archive (archive + 1):
/// models=1, anims=2, midi=3, maps=4. idx0 (the title index) is skipped.
const MODELS: i32 = 1;
const ANIMS: i32 = 2;
const MIDI: i32 = 3;
const MAPS: i32 = 4;

/// Jag pack files copied verbatim into the snapshot.
const JAGS: [&str; 8] = [
    "config",
    "interface",
    "textures",
    "media",
    "title",
    "sounds",
    "wordenc",
    "versionlist",
];

/// Unpacked archive files written by [`unpack_archive`].
const BINS: [&str; 4] = ["models.bin", "anims.bin", "midi.bin", "maps.bin"];
/// Completion metadata containing actual stream digests for persisted snapshots.
const INTEGRITY_FILE: &str = "integrity";
const INTEGRITY_SCHEMA: &str = "1";

/// One archive's tables and destinations:
/// `(version table, crc table, store idx, snapshot file)`. The store idx is
/// the `main_file_cache.idxN` / `cache_read` archive (1..4); the OnDemand
/// archive index is `store_idx - 1`.
const ARCHIVES: [(&str, &str, i32, &str); 4] = [
    ("model_version", "model_crc", MODELS, "models.bin"),
    ("anim_version", "anim_crc", ANIMS, "anims.bin"),
    ("midi_version", "midi_crc", MIDI, "midi.bin"),
    ("map_version", "map_crc", MAPS, "maps.bin"),
];

/// Source of cache *entries* for a genuinely cold cache (no usable local
/// `main_file_cache`): the client's update-protocol worker. Snapshot
/// preparation drives this trait, so the snapshot writer never owns a socket
/// and the worker never owns the snapshot format. Implementations must return
/// only payloads that validate against the versionlist crc/version tables
/// (Java `OnDemand.validate`), gunzipped.
pub trait EntrySource {
    /// Queue one required entry without waiting for it. `archive` is the
    /// OnDemand archive index (0..3).
    fn request_entry(&mut self, archive: i32, file: i32) -> Result<(), String>;
    /// Append every entry that has arrived to `out`. When none has, wait
    /// for the first one until `until`. A required entry the engine or the
    /// version/CRC check cannot produce is an `Err`.
    fn take_entries(&mut self, until: Instant, out: &mut Vec<FetchedEntry>) -> Result<(), String>;
}

/// One validated, gunzipped entry from an [`EntrySource`].
#[derive(Debug)]
pub struct FetchedEntry {
    /// OnDemand archive index (0..3).
    pub archive: i32,
    pub file: i32,
    pub payload: Vec<u8>,
}

/// Update-server checksum slot for each jag pack (`JAG_FILES` order in the
/// client: title=1 .. sounds=8). Used by the cache fetch, which reuses
/// `Client::get_jag_checksums_for` / `Client::get_jag_file_for`.
const JAG_INDEX: [(&str, usize); 8] = [
    ("title", 1),
    ("config", 2),
    ("interface", 3),
    ("media", 4),
    ("versionlist", 5),
    ("textures", 6),
    ("wordenc", 7),
    ("sounds", 8),
];

/// Per-archive totals for the manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveStats {
    /// File count from the versionlist (`{archive}_version` entries).
    pub total: u32,
    /// Records written (files whose `cache_read` returned data).
    pub unpacked: u32,
    /// `size == 0` idx entries: never preserved, skipped (not an error).
    pub skipped: u32,
    /// Bytes of the written record stream (`*.bin` file size).
    pub bytes: u64,
}

/// The versioned snapshot result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Short stable hash of the versionlist jag content.
    pub version: String,
    /// The snapshot directory (`out_dir + "/" + version`).
    pub dir: String,
    /// Byte size of each copied jag pack, in [`JAGS`] order.
    pub jags: Vec<(String, u64)>,
    /// Where the record payloads came from: `local-store` or `update-server`.
    pub source: String,
    /// Set only when the manifest was written after every payload file was
    /// published. The readiness gate requires it: a snapshot without it is
    /// interrupted or predates the completion marker.
    pub complete: bool,
    pub models: ArchiveStats,
    pub anims: ArchiveStats,
    pub midi: ArchiveStats,
    pub maps: ArchiveStats,
}

/// A real read/write failure: missing inputs, an IO error, or a corrupt
/// (size>0 but unreadable) sector chain. `size==0` entries are skipped and
/// counted, never an error.
#[derive(Debug)]
pub struct UnpackError {
    message: String,
    asset_failure: Option<crate::client::client::AssetFetchError>,
}

impl UnpackError {
    fn new(message: impl Into<String>) -> Self {
        UnpackError {
            message: message.into(),
            asset_failure: None,
        }
    }

    fn asset(message: impl Into<String>, error: crate::client::client::AssetFetchError) -> Self {
        Self {
            message: message.into(),
            asset_failure: Some(error),
        }
    }

    fn io(context: &str, e: io::Error) -> Self {
        UnpackError::new(format!("{context}: {e}"))
    }

    /// Rebuild an error from a message shared through a once-per-key table.
    fn from_message(message: String) -> Self {
        UnpackError {
            message,
            asset_failure: None,
        }
    }
}

impl fmt::Display for UnpackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UnpackError {}

/// Cross-process serialization for one retained snapshot namespace. The lock
/// file is intentionally persistent: removing it could let waiters lock a
/// different inode and enter concurrently.
#[derive(Debug)]
pub(super) struct PreparationLock {
    file: File,
}

impl PreparationLock {
    pub(super) fn acquire(path: &Path) -> Result<Self, UnpackError> {
        let file = Self::open(path)?;
        file.lock()
            .map_err(|error| UnpackError::io("lock snapshot preparation", error))?;
        Ok(Self { file })
    }

    /// [`Self::acquire`] that gives up at `until` while another holder keeps
    /// the lock, so a stepped preparation never blocks past its step.
    pub(super) fn acquire_until(path: &Path, until: Instant) -> Result<Option<Self>, UnpackError> {
        const RETRY: std::time::Duration = std::time::Duration::from_millis(2);
        let file = Self::open(path)?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(Self { file })),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(UnpackError::io("lock snapshot preparation", error));
                }
            }
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            std::thread::sleep(remaining.min(RETRY));
        }
    }

    fn open(path: &Path) -> Result<File, UnpackError> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| UnpackError::io("create preparation lock directory", error))?;
        }
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|error| UnpackError::io("open preparation lock", error))
    }
}

impl Drop for PreparationLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Readiness of the snapshot for one selected cache version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotState {
    /// `{out_dir}/{version}` does not exist.
    Missing,
    /// Present but not proven complete for this version; the reason names the
    /// file or check that failed.
    Incomplete(String),
    /// Complete, version-bound and usable.
    Ready(Manifest),
}

impl SnapshotState {
    /// Short description for status lines and error messages.
    pub fn describe(&self) -> String {
        match self {
            SnapshotState::Missing => "snapshot missing".to_string(),
            SnapshotState::Incomplete(reason) => format!("snapshot incomplete: {reason}"),
            SnapshotState::Ready(manifest) => {
                format!("snapshot {} complete", manifest.version)
            }
        }
    }
}

/// Unpack the local cache into `{out_dir}/{version}/` and return its
/// manifest. `cache_dir` is the jag pack directory (the engine's
/// `data/pack/client`); the `main_file_cache.*` store lives one level up and
/// is located by `cache_read`'s parent fallback.
///
/// The snapshot for the selected version is written into a staging directory
/// and published file by file with `manifest` renamed last, so an interrupted
/// run never leaves a readable snapshot behind. An already complete snapshot
/// for this version is returned untouched (warm reuse, no rewrite); an
/// incomplete or legacy one is republished.
pub fn unpack_cache(cache_dir: &str, out_dir: &str) -> Result<Manifest, UnpackError> {
    publish_snapshot(cache_dir, out_dir, cache_dir)
}

mod fill;
mod http;
mod runtime;
pub use fill::FILL_WINDOW;
pub use runtime::{
    prepare_runtime_cache, process_is_alive, PreparedMapArchive, PreparedRuntimeCache,
    RuntimeCacheError, RuntimeCacheFill, RuntimeCacheRequest, RuntimeCacheStep, SlowLookup,
};

/// Read a selected local store without moving or writing its files. The
/// negotiated jag directory supplies the authoritative version/CRC tables.
pub fn unpack_cache_from_store(
    cache_dir: &str,
    out_dir: &str,
    store_dir: &str,
) -> Result<Manifest, UnpackError> {
    publish_snapshot(cache_dir, out_dir, store_dir)
}

/// Cold start without a usable local file store: fetch every required entry
/// through `source` (the client's OnDemand worker) and publish the same
/// snapshot. The data comes from the real update-server fetch, each payload
/// validated against the selected versionlist; nothing is admitted as ready
/// until every required entry is present.
pub fn fetch_snapshot(
    cache_dir: &str,
    out_dir: &str,
    source: &mut dyn EntrySource,
) -> Result<Manifest, UnpackError> {
    let mut snapshot = match fill::NetworkSnapshot::begin(cache_dir, out_dir)? {
        fill::SnapshotStart::Ready(manifest) => return Ok(manifest),
        fill::SnapshotStart::Fill(snapshot) => *snapshot,
    };
    while snapshot.step(source, None)? != fill::FillProgress::Staged {}
    snapshot.publish()
}

/// What the boot inject pulled from a snapshot: model + anim record counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Loaded {
    /// `models.bin` records unpacked into the process-wide model store.
    pub models: usize,
    /// `anims.bin` records unpacked into the process-wide anim store (each
    /// record may hold one or more frames).
    pub anim_records: usize,
}

/// Load the snapshot written by [`unpack_cache`] into the process-wide
/// model/animation stores so every model/anim is available before the scene
/// places its locs. `cache_dir` supplies the versionlist content used to
/// recompute the version (the same file `unpack_cache` hashed); `out_dir` is
/// the snapshot root (`~/.274bot/unpack`). A missing or empty snapshot dir,
/// a snapshot that is not complete for the selected version, or a truncated
/// record, is `Err`.
pub fn load_snapshot(cache_dir: &str, out_dir: &str) -> Result<Loaded, UnpackError> {
    let versionlist = read_versionlist(cache_dir)?;
    let version = version_hash(&versionlist);
    match snapshot_state_for_version(out_dir, &version, &versionlist) {
        SnapshotState::Ready(_) => {}
        other => {
            return Err(UnpackError::new(format!(
                "{}/{}: {}",
                out_dir,
                version,
                other.describe()
            )));
        }
    }
    let dir_path = Path::new(out_dir).join(&version);

    let models_path = dir_path.join("models.bin");
    let models = load_records(&models_path, |_, _| {})?;
    let anims_path = dir_path.join("anims.bin");
    let anim_records = load_records(&anims_path, |_id, raw| {
        crate::dash3d::AnimFrame::unpack_delays_only(raw);
    })?;
    crate::dash3d::Model::register_lazy_snapshot(models_path);
    crate::dash3d::AnimFrame::register_lazy_snapshot(anims_path);

    Ok(Loaded {
        models,
        anim_records,
    })
}

/// Process-wide snapshot inject: the first caller unpacks; later clients
/// (50-head wall) must not re-read `models.bin` / wipe the stores. Concurrent
/// callers for the same cache identity share one attempt, including a failed
/// attempt's outcome. Returns `(loaded, first)` so `maininit` prints once.
pub fn load_snapshot_once(cache_dir: &str, out_dir: &str) -> Result<(Loaded, bool), UnpackError> {
    let key = snapshot_key(cache_dir, out_dir);
    let (outcome, ran) = once_per_key(&SNAPSHOT_INJECT, &key, || {
        PREPARE_INJECTS.fetch_add(1, Ordering::Relaxed);
        match load_snapshot(cache_dir, out_dir) {
            Ok(loaded) => Outcome::Success(Ok(loaded)),
            Err(e) => Outcome::Failure(Err(e.to_string())),
        }
    });
    match outcome {
        Ok(loaded) => Ok((loaded, ran)),
        Err(message) => Err(UnpackError::from_message(message)),
    }
}

/// Read every `[id][len][raw]` record from `path` and hand each to `apply`.
/// Returns the record count; a truncated header or body, or an empty file, is
/// a hard error (the writer never publishes partial or empty archives).
pub(crate) fn load_records(
    path: &Path,
    mut apply: impl FnMut(u32, &[u8]),
) -> Result<usize, UnpackError> {
    let bytes =
        std::fs::read(path).map_err(|e| UnpackError::io(&format!("read {}", path.display()), e))?;
    let mut count = 0usize;
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some((id, raw)) = decode_record(&bytes, &mut pos) else {
            return Err(UnpackError::new(format!(
                "{}: truncated record at byte {pos}",
                path.display()
            )));
        };
        apply(id, raw);
        count += 1;
    }
    if count == 0 {
        return Err(UnpackError::new(format!(
            "{}: no records (empty snapshot file)",
            path.display()
        )));
    }
    Ok(count)
}

#[cfg(test)]
#[path = "mod/tests.rs"]
mod tests;
