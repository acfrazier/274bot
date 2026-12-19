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

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::client::http_reply::BodyProof;
use crate::client::Client;
use crate::io::jagfile::JagFile;
use crate::io::ondemand::cache_read;
use crate::io::packet::Packet;
use crate::Transport;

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

/// Retain an already completed staged snapshot without fetching or decoding it
/// again. An already-ready destination is returned unchanged; otherwise the
/// source must carry verified integrity metadata and the copied bytes are
/// checked against its original digests before metadata is rewritten.
pub(super) fn retain_completed_snapshot(
    completed: &Path,
    out_root: &Path,
    versionlist: &[u8],
) -> Result<Manifest, UnpackError> {
    let version = version_hash(versionlist);
    // Runtime callers keep the preparation lock for this retained root.
    sweep_retained_staging(out_root, std::process::id(), runtime::process_is_alive);
    if let SnapshotState::Ready(existing) = checked_snapshot_state(out_root, &version, versionlist)
    {
        return Ok(existing);
    }

    let (source_state, integrity) =
        inspect_snapshot_dir(completed, &version, versionlist, true, false);
    let mut manifest = match source_state {
        SnapshotState::Ready(manifest) => manifest,
        other => {
            return Err(UnpackError::new(format!(
                "completed snapshot is not verified: {}",
                other.describe()
            )));
        }
    };
    let integrity = integrity.ok_or_else(|| {
        UnpackError::new("completed snapshot is missing verified integrity metadata")
    })?;

    std::fs::create_dir_all(out_root)
        .map_err(|error| UnpackError::io("create retained snapshot root", error))?;
    let staging = create_staging_dir(out_root, &version)?;
    let target = out_root.join(&version);
    let result = (|| {
        for (index, name) in payload_names().enumerate() {
            let staged = staging.join(name);
            let expected = integrity
                .payload_sha256
                .get(name)
                .ok_or_else(|| UnpackError::new(format!("integrity metadata has no {name}")))?;
            let actual =
                copy_file_hashed_synced(&completed.join(name), &staged, &format!("retain {name}"))?;
            if &actual != expected {
                return Err(UnpackError::new(format!(
                    "completed snapshot {name} changed while being retained"
                )));
            }
            if index == 0 {
                crash_retained_publication_at("before-payload-completion");
            }
        }

        manifest.dir = target.to_string_lossy().into_owned();
        let text = manifest_text(&manifest);
        validate_records(&manifest, &text)?;
        write_synced(
            &staging.join("manifest"),
            text.as_bytes(),
            "write retained manifest",
        )?;
        write_integrity_marker(
            &staging,
            versionlist,
            text.as_bytes(),
            Some(&integrity.payload_sha256),
        )?;
        sync_directory(&staging)
            .map_err(|error| UnpackError::io("sync retained staging directory", error))?;
        publish(&staging, &target, true)?;
        match checked_snapshot_state(out_root, &version, versionlist) {
            SnapshotState::Ready(manifest) => Ok(manifest),
            other => Err(UnpackError::new(format!(
                "retained snapshot failed verification: {}",
                other.describe()
            ))),
        }
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Staged publication from the local store. The network fill
/// ([`fill::NetworkSnapshot`]) shares the staging, manifest and publish steps.
/// Runtime retained callers serialize both publishers with `PreparationLock`;
/// old completion state is invalidated before any published file is replaced.
fn publish_snapshot(
    cache_dir: &str,
    out_dir: &str,
    store_dir: &str,
) -> Result<Manifest, UnpackError> {
    let versionlist = read_versionlist(cache_dir)?;
    let version = version_hash(&versionlist);
    if let SnapshotState::Ready(existing) =
        snapshot_state_for_version(out_dir, &version, &versionlist)
    {
        return Ok(existing);
    }

    // Validate the source inputs before creating any output resources. In
    // particular, an offline bind with absent tables/store must stay read-only.
    let jag = JagFile::new(versionlist.to_vec());
    let tables = read_archive_tables(&jag)?;
    let mut stores = [
        StorePayload::open(store_dir, ARCHIVES[0].2, &tables[0])?,
        StorePayload::open(store_dir, ARCHIVES[1].2, &tables[1])?,
        StorePayload::open(store_dir, ARCHIVES[2].2, &tables[2])?,
        StorePayload::open(store_dir, ARCHIVES[3].2, &tables[3])?,
    ];

    let dir_path = Path::new(out_dir).join(&version);
    std::fs::create_dir_all(out_dir)
        .map_err(|error| UnpackError::io("create snapshot root", error))?;
    let staging = create_staging_dir(Path::new(out_dir), &version)?;
    let dir = dir_path.to_string_lossy().into_owned();

    let result = (|| {
        let jags = stage_jags(cache_dir, &staging)?;
        let mut archives: [ArchiveStats; ARCHIVES.len()] = Default::default();
        for (index, (_, _, store_idx, file_name)) in ARCHIVES.into_iter().enumerate() {
            archives[index] = unpack_archive(
                &staging,
                &tables[index],
                store_idx,
                file_name,
                &mut stores[index],
            )?;
        }
        stage_manifest(
            &staging,
            &dir,
            &version,
            &versionlist,
            jags,
            archives,
            "local-store",
        )?;
        publish_staged(cache_dir, &versionlist, &staging, &dir_path)
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result?;
    verify_published(out_dir, &version, &versionlist)
}

/// The four archives' version and CRC tables from the selected versionlist.
fn read_archive_tables(jag: &JagFile) -> Result<[ArchiveTables; ARCHIVES.len()], UnpackError> {
    Ok([
        ArchiveTables::read(jag, ARCHIVES[0].0, ARCHIVES[0].1)?,
        ArchiveTables::read(jag, ARCHIVES[1].0, ARCHIVES[1].1)?,
        ArchiveTables::read(jag, ARCHIVES[2].0, ARCHIVES[2].1)?,
        ArchiveTables::read(jag, ARCHIVES[3].0, ARCHIVES[3].1)?,
    ])
}

/// Copy the jag packs into `staging` and return their staged sizes.
fn stage_jags(cache_dir: &str, staging: &Path) -> Result<Vec<(String, u64)>, UnpackError> {
    let mut jags = Vec::with_capacity(JAGS.len());
    for name in JAGS {
        let src = Path::new(cache_dir).join(name);
        let dest = staging.join(name);
        if name == "wordenc" && !src.is_file() {
            stage_wordenc_fallback(cache_dir, &src, &dest)?;
        } else {
            copy_file_synced(&src, &dest, &format!("copy jag {name}"))?;
        }
        let size = file_size(&dest).map_err(|e| UnpackError::io("stat staged jag", e))?;
        jags.push((name.to_string(), size));
    }
    Ok(jags)
}

/// Resolve `wordenc` on unmodified engine trees where `data/pack/client/wordenc`
/// does not exist: fall back to `data/raw/wordenc` (sibling to `data/pack/client`)
/// and then `main_file_cache.idx0` slot 7 before failing with the primary path.
fn stage_wordenc_fallback(
    cache_dir: &str,
    primary_src: &Path,
    dest: &Path,
) -> Result<(), UnpackError> {
    let raw_candidate = Path::new(cache_dir).join("../../raw/wordenc");
    if raw_candidate.is_file() {
        return copy_file_synced(&raw_candidate, dest, "copy jag wordenc from raw");
    }
    if let Some(bytes) = cache_read(cache_dir, 0, 7) {
        if !bytes.is_empty() {
            return write_synced(dest, &bytes, "write jag wordenc from idx0");
        }
    }
    copy_file_synced(primary_src, dest, "copy jag wordenc")
}

/// Write the manifest and integrity metadata for staged payloads. `origin`
/// names where the record payloads came from.
fn stage_manifest(
    staging: &Path,
    dir: &str,
    version: &str,
    versionlist: &[u8],
    jags: Vec<(String, u64)>,
    archives: [ArchiveStats; ARCHIVES.len()],
    origin: &str,
) -> Result<Manifest, UnpackError> {
    let [models, anims, midi, maps] = archives;
    let manifest = Manifest {
        version: version.to_string(),
        dir: dir.to_string(),
        jags,
        source: origin.to_string(),
        complete: true,
        models,
        anims,
        midi,
        maps,
    };
    let text = manifest_text(&manifest);
    validate_records(&manifest, &text)?;
    write_synced(&staging.join("manifest"), text.as_bytes(), "write manifest")?;
    write_integrity_marker(staging, versionlist, text.as_bytes(), None)?;
    sync_directory(staging).map_err(|e| UnpackError::io("sync staged snapshot directory", e))?;
    Ok(manifest)
}

/// Publish a staged snapshot of `cache_dir`'s selected version. The selected
/// version is the cache identity: if the cache changed while it was being
/// read, the staged payload is a mix and must not be published.
fn publish_staged(
    cache_dir: &str,
    versionlist: &[u8],
    staging: &Path,
    dir_path: &Path,
) -> Result<(), UnpackError> {
    if read_versionlist(cache_dir)? != versionlist {
        return Err(UnpackError::new(
            "cache versionlist changed during preparation; retry",
        ));
    }
    publish(staging, dir_path, false)
}

fn verify_published(
    out_dir: &str,
    version: &str,
    versionlist: &[u8],
) -> Result<Manifest, UnpackError> {
    match snapshot_state_for_version(out_dir, version, versionlist) {
        SnapshotState::Ready(manifest) => Ok(manifest),
        other => Err(UnpackError::new(format!(
            "published snapshot failed verification: {}",
            other.describe()
        ))),
    }
}

/// Publish a complete staged snapshot. Runtime-retained callers hold the
/// revision/key lock across source refresh, readiness checks and this publish.
/// The old completion manifest is invalidated before target payloads change;
/// payloads and integrity metadata land before the manifest, which is synced
/// last. Crash hooks are restricted to retained publication attempts.
fn publish(staging: &Path, dir: &Path, retained: bool) -> Result<(), UnpackError> {
    std::fs::create_dir_all(dir).map_err(|e| UnpackError::io("create snapshot dir", e))?;
    invalidate_completion_marker(staging, dir)?;
    sync_directory(dir).map_err(|e| UnpackError::io("sync invalidated snapshot directory", e))?;

    for (index, name) in payload_names().enumerate() {
        publish_file(staging, &staging.join(name), &dir.join(name))?;
        if retained && index == 0 {
            crash_retained_publication_at("during-replacement");
        }
    }
    publish_file(
        staging,
        &staging.join(INTEGRITY_FILE),
        &dir.join(INTEGRITY_FILE),
    )?;
    sync_directory(dir).map_err(|e| UnpackError::io("sync snapshot payload directory", e))?;

    if retained {
        crash_retained_publication_at("before-marker");
    }

    publish_file(staging, &staging.join("manifest"), &dir.join("manifest"))?;
    sync_directory(dir).map_err(|e| UnpackError::io("sync completed snapshot directory", e))
}

fn invalidate_completion_marker(staging: &Path, dir: &Path) -> Result<(), UnpackError> {
    let target = dir.join("manifest");
    #[cfg(windows)]
    {
        move_existing_to_staging(staging, &target)?;
    }
    #[cfg(not(windows))]
    match std::fs::remove_file(&target) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(UnpackError::io(
                &format!("remove completion marker {}", target.display()),
                error,
            ));
        }
    }
    let _ = staging;
    Ok(())
}

fn publish_file(staging: &Path, staged: &Path, target: &Path) -> Result<(), UnpackError> {
    #[cfg(windows)]
    {
        move_existing_to_staging(staging, target)?;
        move_file_write_through(staged, target)
            .map_err(|error| UnpackError::io(&format!("publish {}", target.display()), error))
    }
    #[cfg(not(windows))]
    {
        let _ = staging;
        std::fs::rename(staged, target)
            .map_err(|error| UnpackError::io(&format!("publish {}", target.display()), error))
    }
}

#[cfg(windows)]
fn move_existing_to_staging(staging: &Path, target: &Path) -> Result<(), UnpackError> {
    match std::fs::symlink_metadata(target) {
        Ok(metadata) if metadata.file_type().is_dir() => Err(UnpackError::new(format!(
            "refusing to replace snapshot directory {}",
            target.display()
        ))),
        Ok(_) => {
            let name = target
                .file_name()
                .ok_or_else(|| UnpackError::new("snapshot target has no filename"))?;
            let displaced = staging.join(format!(".superseded-{}", name.to_string_lossy()));
            move_file_write_through(target, &displaced).map_err(|error| {
                UnpackError::io(&format!("invalidate {}", target.display()), error)
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(UnpackError::io(
            &format!("inspect snapshot target {}", target.display()),
            error,
        )),
    }
}

#[cfg(windows)]
fn move_file_write_through(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};

    // Rust's Windows canonicalize returns normalized verbatim paths (including
    // UNC paths). Raw Win32 moves do not get std::fs's long-path conversion.
    // The destination file need not exist yet, but its parent does.
    let from = std::fs::canonicalize(from)?;
    let parent = to
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = to.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "move target has no filename")
    })?;
    let to = std::fs::canonicalize(parent)?.join(name);
    let existing: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let new: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both vectors are NUL-terminated UTF-16 paths alive for the call.
    // MoveFileExW does not retain either pointer; WRITE_THROUGH completes the
    // namespace move before returning and the destination is never a directory.
    let moved = unsafe { MoveFileExW(existing.as_ptr(), new.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if moved == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(windows)]
fn sync_directory(_path: &Path) -> io::Result<()> {
    // Windows has no documented, unprivileged directory-fsync equivalent:
    // FlushFileBuffers is specified for writable file handles, not directories.
    // Payload files are individually sync_all()'d before publication and every
    // namespace move uses MoveFileExW(MOVEFILE_WRITE_THROUGH). That supports
    // process-crash-safe marker ordering; directory creation itself is not
    // claimed power-loss durable on Windows.
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "snapshot publication requires Unix directory sync or Windows write-through rename",
    ))
}

/// Every payload file a complete snapshot must contain, in publish order.
fn payload_names() -> impl Iterator<Item = &'static str> {
    JAGS.into_iter().chain(BINS)
}

/// Existing `.version.staging-PID-counter` naming, acquired with create_dir so
/// collisions never remove or clean a directory owned by another attempt.
fn staging_dir(out_dir: &Path, version: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    out_dir.join(format!(
        ".{version}.staging-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn create_staging_dir(out_dir: &Path, version: &str) -> Result<PathBuf, UnpackError> {
    loop {
        let path = staging_dir(out_dir, version);
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(UnpackError::io("create snapshot staging dir", error));
            }
        }
    }
}
/// Parse the exact `.<version>.staging-<pid>-<n>` retained-publisher name.
fn parse_retained_staging_owner(name: &str) -> Option<u32> {
    let rest = name.strip_prefix('.')?;
    let (version, owner) = rest.split_once(".staging-")?;
    if version.len() != 16
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let (pid, sequence) = owner.split_once('-')?;
    if pid.is_empty()
        || sequence.is_empty()
        || !pid.bytes().all(|byte| byte.is_ascii_digit())
        || !sequence.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let pid: u32 = pid.parse().ok()?;
    let _: u64 = sequence.parse().ok()?;
    runtime::is_valid_foreign_pid(pid).then_some(pid)
}

/// Remove only dead-owner retained staging directories directly under `root`.
/// The injected liveness probe keeps the owner boundary deterministic in tests.
fn sweep_retained_staging(root: &Path, self_pid: u32, is_alive: impl Fn(u32) -> bool) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(pid) = parse_retained_staging_owner(name) else {
            continue;
        };
        if pid == self_pid || is_alive(pid) {
            continue;
        }
        let _ = std::fs::remove_dir_all(entry.path());
    }
}

/// First 8 bytes of the SHA-256 of the versionlist content, hex-encoded.
/// Re-running is idempotent; any cache change yields a new version. Public
/// so tests can lay out a fake snapshot at the same path the loader reads.
pub fn version_hash(versionlist: &[u8]) -> String {
    let digest = Sha256::digest(versionlist);
    hex(&digest[..8])
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let byte = *byte;
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn write_synced(path: &Path, bytes: &[u8], context: &str) -> Result<(), UnpackError> {
    let mut file = File::create(path).map_err(|error| UnpackError::io(context, error))?;
    file.write_all(bytes)
        .map_err(|error| UnpackError::io(context, error))?;
    file.sync_all()
        .map_err(|error| UnpackError::io(context, error))
}

fn copy_file_synced(source: &Path, destination: &Path, context: &str) -> Result<(), UnpackError> {
    let mut source = File::open(source)
        .map_err(|error| UnpackError::io(&format!("{context}: open source"), error))?;
    let mut destination = File::create(destination)
        .map_err(|error| UnpackError::io(&format!("{context}: create destination"), error))?;
    io::copy(&mut source, &mut destination)
        .map_err(|error| UnpackError::io(&format!("{context}: copy"), error))?;
    destination
        .sync_all()
        .map_err(|error| UnpackError::io(&format!("{context}: sync destination"), error))
}

fn copy_file_hashed_synced(
    source: &Path,
    destination: &Path,
    context: &str,
) -> Result<String, UnpackError> {
    let mut source = File::open(source)
        .map_err(|error| UnpackError::io(&format!("{context}: open source"), error))?;
    let mut destination = File::create(destination)
        .map_err(|error| UnpackError::io(&format!("{context}: create destination"), error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|error| UnpackError::io(&format!("{context}: read source"), error))?;
        if read == 0 {
            break;
        }
        destination
            .write_all(&buffer[..read])
            .map_err(|error| UnpackError::io(&format!("{context}: write destination"), error))?;
        hasher.update(&buffer[..read]);
    }
    destination
        .sync_all()
        .map_err(|error| UnpackError::io(&format!("{context}: sync destination"), error))?;
    Ok(hex(&hasher.finalize()))
}

fn write_integrity_marker(
    staging: &Path,
    versionlist: &[u8],
    manifest: &[u8],
    payload_digests: Option<&HashMap<String, String>>,
) -> Result<(), UnpackError> {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(1024);
    writeln!(&mut text, "schema={INTEGRITY_SCHEMA}").expect("String writes are infallible");
    writeln!(
        &mut text,
        "versionlist.sha256={}",
        sha256_bytes(versionlist)
    )
    .expect("String writes are infallible");
    for name in payload_names() {
        let digest = match payload_digests {
            Some(digests) => digests.get(name).ok_or_else(|| {
                UnpackError::new(format!("verified source has no digest for {name}"))
            })?,
            None => {
                let digest = sha256_file(&staging.join(name))
                    .map_err(|error| UnpackError::io(&format!("hash staged {name}"), error))?;
                // Keep only one reusable formatted value for the generated line.
                writeln!(&mut text, "payload.{name}.sha256={digest}")
                    .expect("String writes are infallible");
                continue;
            }
        };
        writeln!(&mut text, "payload.{name}.sha256={digest}")
            .expect("String writes are infallible");
    }
    writeln!(&mut text, "manifest.sha256={}", sha256_bytes(manifest))
        .expect("String writes are infallible");
    write_synced(
        &staging.join(INTEGRITY_FILE),
        text.as_bytes(),
        "write integrity marker",
    )
}

#[cfg(feature = "snapshot-test-hooks")]
fn crash_retained_publication_at(stage: &str) {
    if std::env::var("CLIENT_TEST_SNAPSHOT_FAILPOINT").is_ok_and(|value| value == stage) {
        std::process::exit(86);
    }
}

#[cfg(not(feature = "snapshot-test-hooks"))]
fn crash_retained_publication_at(_stage: &str) {}

/// The selected cache's version: the versionlist content hash every snapshot
/// path, manifest and later validation is bound to.
pub fn selected_version(cache_dir: &str) -> Result<String, UnpackError> {
    Ok(version_hash(&read_versionlist(cache_dir)?))
}

fn read_versionlist(cache_dir: &str) -> Result<Vec<u8>, UnpackError> {
    let path = Path::new(cache_dir).join("versionlist");
    std::fs::read(&path).map_err(|e| UnpackError::io(&format!("read {}", path.display()), e))
}

/// Readiness of the snapshot for the selected cache version under `out_dir`.
pub fn snapshot_state(cache_dir: &str, out_dir: &str) -> Result<SnapshotState, UnpackError> {
    let versionlist = read_versionlist(cache_dir)?;
    Ok(snapshot_state_for_version(
        out_dir,
        &version_hash(&versionlist),
        &versionlist,
    ))
}

/// Readiness of the snapshot for an explicit version. `cache_versionlist` is
/// the selected cache's versionlist content; legacy snapshots retain their
/// size-only compatibility check, while any snapshot with integrity metadata
/// must verify its stored stream hashes as well.
pub fn snapshot_state_for_version(
    out_dir: &str,
    version: &str,
    cache_versionlist: &[u8],
) -> SnapshotState {
    let dir = Path::new(out_dir).join(version);
    inspect_snapshot_dir(&dir, version, cache_versionlist, false, true).0
}

/// Check a retained runtime snapshot. Unlike the legacy public readiness API,
/// this requires the schema'd integrity marker and validates it against actual
/// file streams, exact versionlist bytes, and the exact manifest bytes.
pub(super) fn checked_snapshot_state(
    out_root: &Path,
    version: &str,
    versionlist: &[u8],
) -> SnapshotState {
    if version_hash(versionlist) != version {
        return SnapshotState::Incomplete(
            "selected version does not match the supplied versionlist".to_string(),
        );
    }
    let dir = out_root.join(version);
    inspect_snapshot_dir(&dir, version, versionlist, true, true).0
}

#[derive(Debug, Clone)]
struct IntegrityMetadata {
    versionlist_sha256: String,
    payload_sha256: HashMap<String, String>,
    manifest_sha256: String,
}
fn parse_integrity_metadata(text: &str) -> Option<IntegrityMetadata> {
    let mut seen = HashSet::with_capacity(15);
    let mut schema = false;
    let mut versionlist_sha256 = None;
    let mut payload_sha256 = HashMap::with_capacity(12);
    let mut manifest_sha256 = None;
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        if !seen.insert(key) {
            return None;
        }
        match key {
            "schema" if value == INTEGRITY_SCHEMA => schema = true,
            "versionlist.sha256" if is_sha256(value) => {
                versionlist_sha256 = Some(value.to_string());
            }
            "manifest.sha256" if is_sha256(value) => {
                manifest_sha256 = Some(value.to_string());
            }
            _ => {
                let name = key.strip_prefix("payload.")?.strip_suffix(".sha256")?;
                if !payload_names().any(|expected| expected == name) || !is_sha256(value) {
                    return None;
                }
                payload_sha256.insert(name.to_string(), value.to_string());
            }
        }
    }
    if !schema || payload_sha256.len() != 12 {
        return None;
    }
    Some(IntegrityMetadata {
        versionlist_sha256: versionlist_sha256?,
        payload_sha256,
        manifest_sha256: manifest_sha256?,
    })
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn inspect_snapshot_dir(
    dir: &Path,
    version: &str,
    cache_versionlist: &[u8],
    require_integrity: bool,
    verify_payloads: bool,
) -> (SnapshotState, Option<IntegrityMetadata>) {
    if !dir.is_dir() {
        return (SnapshotState::Missing, None);
    }
    let manifest_path = dir.join("manifest");
    let text = match std::fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(error) => {
            return (
                SnapshotState::Incomplete(format!("{}: {error}", manifest_path.display())),
                None,
            );
        }
    };
    let Some(manifest) = manifest_from_text(&text) else {
        return (
            SnapshotState::Incomplete(format!("{}: unreadable manifest", manifest_path.display())),
            None,
        );
    };
    if manifest.version != version {
        return (
            SnapshotState::Incomplete(format!(
                "manifest version {} does not match selected version {version}",
                manifest.version
            )),
            None,
        );
    }
    if !manifest.complete {
        return (
            SnapshotState::Incomplete(
                "completion marker missing (interrupted or pre-marker snapshot)".to_string(),
            ),
            None,
        );
    }
    match std::fs::read(dir.join("versionlist")) {
        Ok(bytes) if version_hash(&bytes) == version_hash(cache_versionlist) => {}
        Ok(_) => {
            return (
                SnapshotState::Incomplete(
                    "versionlist copy does not match the selected cache version".to_string(),
                ),
                None,
            );
        }
        Err(error) => {
            return (
                SnapshotState::Incomplete(format!("versionlist copy: {error}")),
                None,
            );
        }
    }
    for (index, name) in JAGS.iter().enumerate() {
        match manifest.jags.get(index) {
            Some((declared, size)) if declared == name => match file_size(&dir.join(name)) {
                Ok(actual) if actual == *size => {}
                Ok(actual) => {
                    return (
                        SnapshotState::Incomplete(format!(
                            "{name}: {actual} bytes on disk, manifest records {size}"
                        )),
                        None,
                    );
                }
                Err(error) => {
                    return (SnapshotState::Incomplete(format!("{name}: {error}")), None);
                }
            },
            _ => {
                return (
                    SnapshotState::Incomplete(format!("manifest has no size for jag {name}")),
                    None,
                );
            }
        }
    }
    for (name, stats) in [
        ("models.bin", &manifest.models),
        ("anims.bin", &manifest.anims),
        ("midi.bin", &manifest.midi),
        ("maps.bin", &manifest.maps),
    ] {
        match file_size(&dir.join(name)) {
            Ok(actual) if actual == stats.bytes => {}
            Ok(actual) => {
                return (
                    SnapshotState::Incomplete(format!(
                        "{name}: {actual} bytes on disk, manifest records {}",
                        stats.bytes
                    )),
                    None,
                );
            }
            Err(error) => {
                return (SnapshotState::Incomplete(format!("{name}: {error}")), None);
            }
        }
        if stats.total != stats.unpacked + stats.skipped {
            return (
                SnapshotState::Incomplete(format!(
                    "{name}: {} total != {} unpacked + {} skipped",
                    stats.total, stats.unpacked, stats.skipped
                )),
                None,
            );
        }
        if stats.unpacked == 0 || stats.bytes == 0 {
            return (
                SnapshotState::Incomplete(format!("{name}: no records in the snapshot")),
                None,
            );
        }
    }

    let integrity_path = dir.join(INTEGRITY_FILE);
    let integrity_text = match std::fs::read_to_string(&integrity_path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !require_integrity => {
            return (SnapshotState::Ready(manifest), None);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return (
                SnapshotState::Incomplete(format!(
                    "{}: integrity marker missing",
                    integrity_path.display()
                )),
                None,
            );
        }
        Err(error) => {
            return (
                SnapshotState::Incomplete(format!("{}: {error}", integrity_path.display())),
                None,
            );
        }
    };
    let Some(integrity) = parse_integrity_metadata(&integrity_text) else {
        return (
            SnapshotState::Incomplete(format!(
                "{}: malformed or unsupported integrity metadata",
                integrity_path.display()
            )),
            None,
        );
    };
    if let Err(reason) = verify_integrity(
        dir,
        cache_versionlist,
        text.as_bytes(),
        &integrity,
        verify_payloads,
    ) {
        return (SnapshotState::Incomplete(reason), None);
    }
    (SnapshotState::Ready(manifest), Some(integrity))
}

fn verify_integrity(
    dir: &Path,
    cache_versionlist: &[u8],
    manifest: &[u8],
    integrity: &IntegrityMetadata,
    verify_payloads: bool,
) -> Result<(), String> {
    if integrity.versionlist_sha256 != sha256_bytes(cache_versionlist) {
        return Err("integrity versionlist SHA-256 does not match selected bytes".to_string());
    }
    if integrity.manifest_sha256 != sha256_bytes(manifest) {
        return Err("integrity manifest SHA-256 does not match manifest bytes".to_string());
    }
    if !verify_payloads {
        return Ok(());
    }
    for name in payload_names() {
        let expected = integrity
            .payload_sha256
            .get(name)
            .ok_or_else(|| format!("integrity metadata has no digest for {name}"))?;
        let actual = sha256_file(&dir.join(name))
            .map_err(|error| format!("{name}: cannot compute SHA-256: {error}"))?;
        if &actual != expected {
            return Err(format!("{name}: SHA-256 does not match integrity metadata"));
        }
    }
    Ok(())
}

fn file_size(path: &Path) -> io::Result<u64> {
    Ok(std::fs::metadata(path)?.len())
}

/// Cross-check a manifest against its own record stream before it is
/// published: each archive's declared counts must describe the bytes written.
/// This is the writer-side half of "success implies completeness".
fn validate_records(manifest: &Manifest, _text: &str) -> Result<(), UnpackError> {
    for (name, stats) in [
        ("models.bin", &manifest.models),
        ("anims.bin", &manifest.anims),
        ("midi.bin", &manifest.midi),
        ("maps.bin", &manifest.maps),
    ] {
        if stats.total != stats.unpacked + stats.skipped {
            return Err(UnpackError::new(format!(
                "{name}: {} total != {} unpacked + {} skipped",
                stats.total, stats.unpacked, stats.skipped
            )));
        }
    }
    if manifest.jags.len() != JAGS.len() {
        return Err(UnpackError::new("manifest jag list is incomplete"));
    }
    Ok(())
}

/// Version and CRC tables for one archive, read from the versionlist jag.
/// `version == 0` means the entry is intentionally absent from this cache
/// revision (Java `OnDemand.validFile` / `versions[archive][file] != 0`);
/// any entry with a nonzero version is *required* and must be readable and
/// validate against its CRC.
struct ArchiveTables {
    version_table: &'static str,
    crc_table: &'static str,
    versions: Vec<i32>,
    crcs: Vec<i32>,
}

impl ArchiveTables {
    fn read(
        jag: &JagFile,
        version_table: &'static str,
        crc_table: &'static str,
    ) -> Result<Self, UnpackError> {
        let versions_raw = jag.read(version_table).ok_or_else(|| {
            UnpackError::new(format!("versionlist missing `{version_table}` table"))
        })?;
        let crcs_raw = jag
            .read(crc_table)
            .ok_or_else(|| UnpackError::new(format!("versionlist missing `{crc_table}` table")))?;
        let mut versions = Vec::with_capacity(versions_raw.len() / 2);
        let mut packet = Packet::new(versions_raw);
        while packet.pos + 2 <= packet.data().len() {
            versions.push(packet.g2());
        }
        let mut crcs = Vec::with_capacity(crcs_raw.len() / 4);
        let mut packet = Packet::new(crcs_raw);
        while packet.pos + 4 <= packet.data().len() {
            crcs.push(packet.g4());
        }
        if crcs.len() < versions.len() {
            return Err(UnpackError::new(format!(
                "versionlist `{crc_table}` covers {} of {} `{version_table}` entries",
                crcs.len(),
                versions.len()
            )));
        }
        Ok(Self {
            version_table,
            crc_table,
            versions,
            crcs,
        })
    }

    fn total(&self) -> u32 {
        self.versions.len() as u32
    }

    /// Selected version of one entry; 0 (absent) when the table does not
    /// cover the index.
    fn version(&self, file: i32) -> i32 {
        self.versions.get(file as usize).copied().unwrap_or(0)
    }

    fn crc(&self, file: i32) -> i32 {
        self.crcs.get(file as usize).copied().unwrap_or(0)
    }

    /// `(file, version)` for every required entry, in index order.
    fn required(&self) -> impl Iterator<Item = i32> + '_ {
        (0..self.versions.len() as i32).filter(move |file| self.version(*file) != 0)
    }
}

/// Local `main_file_cache` store reader: the normal source when the cache was
/// unpacked by the engine (or a previous run) and is complete.
struct StorePayload<'a> {
    cache_dir: &'a str,
    idx: i32,
    tables: &'a ArchiveTables,
    idx_file: File,
    idx_entries: i32,
}

impl<'a> StorePayload<'a> {
    fn open(cache_dir: &'a str, idx: i32, tables: &'a ArchiveTables) -> Result<Self, UnpackError> {
        let store_dir = file_store_dir(cache_dir)
            .ok_or_else(|| UnpackError::new("main_file_cache.dat not found"))?;
        let path = format!("{store_dir}/main_file_cache.idx{idx}");
        let idx_file = File::open(&path).map_err(|e| UnpackError::io("open idx", e))?;
        let idx_entries = (idx_file
            .metadata()
            .map_err(|e| UnpackError::io("stat idx", e))?
            .len()
            / 6) as i32;
        Ok(Self {
            cache_dir,
            idx,
            tables,
            idx_file,
            idx_entries,
        })
    }
}

impl StorePayload<'_> {
    /// **Validated, gunzipped** payloads for `files` — the same bytes
    /// `unpack_archive` writes as records. A required entry the store cannot
    /// produce is an error.
    fn payloads(&mut self, archive: i32, files: &[i32]) -> Result<Vec<Vec<u8>>, UnpackError> {
        let mut out = Vec::with_capacity(files.len());
        for &file in files {
            let version = self.tables.version(file);
            if file >= self.idx_entries {
                return Err(UnpackError::new(format!(
                    "archive {archive} file {file}: index {} requires version {version} but has no store record",
                    self.tables.version_table
                )));
            }
            let size =
                idx_size(&mut self.idx_file, file).map_err(|e| UnpackError::io("read idx", e))?;
            if size <= 0 {
                return Err(UnpackError::new(format!(
                    "archive {archive} file {file}: index {} requires version {version} but the store entry is empty",
                    self.tables.version_table
                )));
            }
            let data = cache_read(self.cache_dir, self.idx, file).ok_or_else(|| {
                UnpackError::new(format!(
                    "archive {archive} file {file}: idx size {size} but read failed (corrupt sector chain)"
                ))
            })?;
            if !crate::io::ondemand::validate(self.tables.crc(file), version, Some(&data)) {
                return Err(UnpackError::new(format!(
                    "archive {archive} file {file}: index {} version {version} but the store payload failed the versionlist version/CRC check ({})",
                    self.tables.version_table, self.tables.crc_table
                )));
            }
            let body = if data.len() >= 2 {
                &data[..data.len() - 2]
            } else {
                &data
            };
            let raw = gunzip(body).ok_or_else(|| {
                UnpackError::new(format!(
                    "archive {archive} file {file}: corrupt gzip stream"
                ))
            })?;
            out.push(raw);
        }
        Ok(out)
    }
}

/// Local-store entries read before each write; bounds the payloads held.
const PAYLOAD_BATCH: usize = 16;

/// Write one archive's record stream from the local store: every required
/// entry is read and written in index order, `version == 0` entries are
/// counted as intentionally absent, and any required entry the store cannot
/// produce is a hard error — an incomplete store never yields a snapshot.
/// The network fill writes the same records through [`fill::NetworkSnapshot`].
fn unpack_archive(
    out_dir: &Path,
    tables: &ArchiveTables,
    idx: i32,
    file_name: &str,
    source: &mut StorePayload<'_>,
) -> Result<ArchiveStats, UnpackError> {
    let out_path = out_dir.join(file_name);
    let mut out = File::create(&out_path).map_err(|e| UnpackError::io("create archive file", e))?;
    let mut stats = ArchiveStats {
        total: tables.total(),
        unpacked: 0,
        skipped: 0,
        bytes: 0,
    };
    // Count the intentionally absent entries first so `total == unpacked +
    // skipped` holds even when a required entry fails.
    stats.skipped = (0..tables.versions.len() as i32)
        .filter(|file| tables.version(*file) == 0)
        .count() as u32;

    let mut pending: Vec<i32> = Vec::with_capacity(PAYLOAD_BATCH);
    for file in tables.required() {
        pending.push(file);
        if pending.len() >= PAYLOAD_BATCH {
            write_records(&mut out, &mut stats, &mut pending, &mut *source, idx)?;
        }
    }
    if !pending.is_empty() {
        write_records(&mut out, &mut stats, &mut pending, &mut *source, idx)?;
    }

    out.flush()
        .map_err(|e| UnpackError::io("flush archive file", e))?;
    out.sync_all()
        .map_err(|e| UnpackError::io("sync archive file", e))?;
    drop(out);
    stats.bytes = file_size(&out_path).map_err(|e| UnpackError::io("stat archive file", e))?;
    Ok(stats)
}

fn write_records(
    out: &mut File,
    stats: &mut ArchiveStats,
    pending: &mut Vec<i32>,
    source: &mut StorePayload<'_>,
    idx: i32,
) -> Result<(), UnpackError> {
    let payloads = source.payloads(idx, pending)?;
    debug_assert_eq!(payloads.len(), pending.len());
    for (file, raw) in pending.iter().zip(payloads.iter()) {
        encode_record(out, *file as u32, raw).map_err(|e| UnpackError::io("write record", e))?;
        stats.unpacked += 1;
    }
    pending.clear();
    Ok(())
}

/// Directory that actually holds `main_file_cache.dat`: `cache_dir` itself,
/// or (the engine layout) its parent — one level above the jag pack.
pub(crate) fn file_store_dir(cache_dir: &str) -> Option<String> {
    let here = Path::new(cache_dir);
    if here.join("main_file_cache.dat").is_file() {
        return Some(cache_dir.to_string());
    }
    let parent = here.parent()?;
    if parent.join("main_file_cache.dat").is_file() {
        return Some(parent.to_str()?.to_string());
    }
    None
}

fn idx_size(idx_file: &mut File, file: i32) -> io::Result<i32> {
    idx_file.seek(SeekFrom::Start(file as u64 * 6))?;
    let mut rec = [0u8; 6];
    idx_file.read_exact(&mut rec)?;
    Ok(((rec[0] as i32) << 16) + ((rec[1] as i32) << 8) + rec[2] as i32)
}

/// `gunzipSync(subarray(0, length - 2))` from TS `loop`/`OnDemand::loop_request`.
/// Unlike the network path (which keeps the raw bytes so a failure surfaces
/// downstream), the one-shot tool has no downstream: a corrupt stream must be
/// a hard error, so failure is signalled as `None`.
fn gunzip(src: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    GzDecoder::new(src).read_to_end(&mut out).ok()?;
    Some(out)
}

/// Length-prefixed record: `[id: u32 LE][len: u32 LE][len bytes]`.
fn encode_record<W: Write>(out: &mut W, id: u32, data: &[u8]) -> io::Result<()> {
    out.write_all(&id.to_le_bytes())?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)
}

/// Inverse of `encode_record`; `None` on a truncated header or body.
fn decode_record<'a>(data: &'a [u8], pos: &mut usize) -> Option<(u32, &'a [u8])> {
    if *pos + 8 > data.len() {
        return None;
    }
    let id = u32::from_le_bytes(data[*pos..*pos + 4].try_into().ok()?);
    let len = u32::from_le_bytes(data[*pos + 4..*pos + 8].try_into().ok()?) as usize;
    *pos += 8;
    if *pos + len > data.len() {
        return None;
    }
    let bytes = &data[*pos..*pos + len];
    *pos += len;
    Some((id, bytes))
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

    let models = load_records(&dir_path.join("models.bin"), |id, raw| {
        crate::dash3d::Model::unpack(id as i32, Some(raw));
    })?;
    let anim_records = load_records(&dir_path.join("anims.bin"), |_id, raw| {
        crate::dash3d::AnimFrame::unpack(raw);
    })?;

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

fn attempt_prepare(
    cache_dir: &str,
    out_dir: &str,
    endpoint: Option<FetchEndpoint<'_>>,
    source: Option<&mut dyn EntrySource>,
) -> SnapshotPreparation {
    PREPARE_ATTEMPTS.fetch_add(1, Ordering::Relaxed);

    // Fetch genuinely missing pack files first, through the update server's
    // real `/crc` + `getJagFile` machinery: `versionlist` is one of the pack
    // files, so a genuinely empty cache directory has no version to read at
    // all until this fetch has run. A present file is validated by the
    // profile's cache identity check, not re-downloaded.
    let missing: Vec<&str> = JAGS
        .into_iter()
        .filter(|name| !Path::new(cache_dir).join(name).is_file())
        .collect();
    let fetched = if missing.is_empty() {
        Vec::new()
    } else {
        let Some(endpoint) = endpoint else {
            return SnapshotPreparation::Unavailable {
                reason: format!(
                    "cache pack files missing ({}); no update-server endpoint for the fetch",
                    missing.join(", ")
                ),
            };
        };
        match fetch_jags(cache_dir, endpoint, &missing) {
            Ok(fetched) => fetched,
            Err(e) => {
                return SnapshotPreparation::Unavailable {
                    reason: format!("cache fetch failed: {e}"),
                };
            }
        }
    };

    let versionlist = match read_versionlist(cache_dir) {
        Ok(bytes) => bytes,
        Err(e) => {
            return SnapshotPreparation::Unavailable {
                reason: format!("selected cache versionlist unreadable after fetch: {e}"),
            };
        }
    };
    let version = version_hash(&versionlist);

    if let SnapshotState::Ready(manifest) =
        snapshot_state_for_version(out_dir, &version, &versionlist)
    {
        PREPARE_REUSED.fetch_add(1, Ordering::Relaxed);
        return SnapshotPreparation::Ready {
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
        };
    }

    // Source order: the local file store first (no network, engine-authored
    // data), then the update-server entry protocol for a cache whose store is
    // absent or incomplete. A failed attempt reports both reasons.
    let mut reasons = Vec::new();
    match unpack_cache(cache_dir, out_dir) {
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
        Err(e) => reasons.push(format!("local store: {e}")),
    }

    match source {
        Some(source) => match fetch_snapshot(cache_dir, out_dir, source) {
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
            Err(e) => {
                reasons.push(format!("update-server fill: {e}"));
                SnapshotPreparation::Unavailable {
                    reason: reasons.join("; "),
                }
            }
        },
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
fn fetch_jags(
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
        Client::get_jag_file_for(
            endpoint.transport,
            cache_dir,
            endpoint.host,
            endpoint.port,
            name,
            index,
            &checksums,
        )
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

fn refresh_jags_with_checksums(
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
fn prepare_jag_dest(sources: &[&Path], dest: &Path) -> Result<(), UnpackError> {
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
fn refresh_jag(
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
fn reuse_jag(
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
fn download_jag(
    dest: &Path,
    endpoint: FetchEndpoint<'_>,
    slot: usize,
    refresh: &mut JagRefresh,
) -> Result<(), UnpackError> {
    let (name, index) = JAG_INDEX[slot];
    Client::get_jag_file_checked(
        endpoint.transport,
        jag_dest_str(dest)?,
        endpoint.host,
        endpoint.port,
        name,
        index,
        &refresh.checksums,
    )
    .map_err(|e| jag_fetch_error(slot, e))?;
    confirm_jag_download(dest, slot, refresh)
}

/// Start the download part of [`refresh_jag`] as a stepped fetch to
/// `addrs`, the endpoint host's looked-up addresses; finish it with
/// [`accept_jag_download`].
fn start_jag_download(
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
fn accept_jag_download(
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

fn jag_fetch_error(slot: usize, error: crate::client::client::AssetFetchError) -> UnpackError {
    let (name, _) = JAG_INDEX[slot];
    UnpackError::asset(format!("{name}: fetch or CRC check failed"), error)
}

fn jag_dest_str(dest: &Path) -> Result<&str, UnpackError> {
    dest.to_str().ok_or_else(|| {
        UnpackError::new(format!("cache dest {} must be valid UTF-8", dest.display()))
    })
}

fn confirm_jag_download(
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

fn file_crc_matches(path: &Path, crc: i32) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => Packet::getcrc(&bytes, 0, bytes.len()) == crc,
        Err(_) => false,
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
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
fn claim_boot_report(cache_dir: &str, out_dir: &str) -> bool {
    static REPORTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let reported = REPORTED.get_or_init(|| Mutex::new(HashSet::new()));
    let mut reported = reported.lock().unwrap_or_else(|p| p.into_inner());
    reported.insert(snapshot_key(cache_dir, out_dir))
}

/// Identity of one prepared snapshot: the cache directory it was unpacked
/// from and the snapshot root it was published to.
fn snapshot_key(cache_dir: &str, out_dir: &str) -> String {
    format!("{cache_dir}\u{1}{out_dir}")
}

/// The outcome of one once-per-key attempt. A `Failure` is shared with the
/// callers that waited for the attempt, but is not reused by later callers:
/// they run a fresh attempt.
#[derive(Debug, Clone)]
enum Outcome<T> {
    Success(T),
    Failure(T),
}

#[derive(Debug)]
struct OnceTable<T> {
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

type OnceCell<T> = OnceLock<(Mutex<OnceTable<T>>, Condvar)>;

/// Run `work` at most once at a time per `key` in this process. Concurrent
/// callers wait for the running attempt and share its outcome, success or
/// failure. A recorded success is returned to every later caller; a recorded
/// failure is only shared with callers that actually waited for it, so a
/// later request retries instead of inheriting a stale failure. The returned
/// bool is true for the caller that ran the work.
fn once_per_key<T: Clone>(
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

fn outcome_value<T>(outcome: Outcome<T>) -> T {
    match outcome {
        Outcome::Success(value) | Outcome::Failure(value) => value,
    }
}

static SNAPSHOT_INJECT: OnceCell<Result<Loaded, String>> = OnceLock::new();
static SNAPSHOT_PREPARE: OnceCell<Arc<SnapshotPreparation>> = OnceLock::new();

static PREPARE_ATTEMPTS: AtomicU64 = AtomicU64::new(0);
static PREPARE_FETCHED: AtomicU64 = AtomicU64::new(0);
static PREPARE_PUBLISHED: AtomicU64 = AtomicU64::new(0);
static PREPARE_REUSED: AtomicU64 = AtomicU64::new(0);
static PREPARE_NETWORK: AtomicU64 = AtomicU64::new(0);
static PREPARE_INJECTS: AtomicU64 = AtomicU64::new(0);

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

/// Read every `[id][len][raw]` record from `path` and hand each to `apply`.
/// Returns the record count; a truncated header or body, or an empty file, is
/// a hard error (the writer never publishes partial or empty archives).
fn load_records(path: &Path, mut apply: impl FnMut(u32, &[u8])) -> Result<usize, UnpackError> {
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

fn manifest_text(m: &Manifest) -> String {
    let mut s = String::new();
    s.push_str(&format!("version={}\n", m.version));
    s.push_str(&format!("dir={}\n", m.dir));
    s.push_str(&format!("source={}\n", m.source));
    s.push_str(&format!("complete={}\n", u8::from(m.complete)));
    for (name, size) in &m.jags {
        s.push_str(&format!("jag.{name}.bytes={size}\n"));
    }
    for (name, a) in [
        ("models", &m.models),
        ("anims", &m.anims),
        ("midi", &m.midi),
        ("maps", &m.maps),
    ] {
        s.push_str(&format!("{name}.total={}\n", a.total));
        s.push_str(&format!("{name}.unpacked={}\n", a.unpacked));
        s.push_str(&format!("{name}.skipped={}\n", a.skipped));
        s.push_str(&format!("{name}.bytes={}\n", a.bytes));
    }
    s
}

/// Inverse of [`manifest_text`]. `None` when a required key is missing, a
/// value does not parse, or the jag list is not exactly the [`JAGS`] set.
fn manifest_from_text(text: &str) -> Option<Manifest> {
    let mut version = None;
    let mut dir = None;
    let mut source = None;
    let mut complete = false;
    let mut jags: HashMap<String, u64> = HashMap::new();
    let mut stats: HashMap<String, ArchiveStats> = HashMap::new();
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        match key {
            "version" => version = Some(value.to_string()),
            "dir" => dir = Some(value.to_string()),
            "source" => source = Some(value.to_string()),
            "complete" => complete = value == "1",
            _ => {
                if let Some(name) = key
                    .strip_prefix("jag.")
                    .and_then(|k| k.strip_suffix(".bytes"))
                {
                    jags.insert(name.to_string(), value.parse().ok()?);
                } else if let Some((archive, field)) = key.split_once('.') {
                    let entry = stats.entry(archive.to_string()).or_default();
                    let value: u64 = value.parse().ok()?;
                    match field {
                        "total" => entry.total = value as u32,
                        "unpacked" => entry.unpacked = value as u32,
                        "skipped" => entry.skipped = value as u32,
                        "bytes" => entry.bytes = value,
                        _ => return None,
                    }
                } else {
                    return None;
                }
            }
        }
    }
    let mut ordered = Vec::with_capacity(JAGS.len());
    for name in JAGS {
        ordered.push((name.to_string(), *jags.get(name)?));
    }
    let take = |name: &str| -> Option<ArchiveStats> {
        let entry = stats.get(name).cloned()?;
        Some(entry)
    };
    Some(Manifest {
        version: version?,
        dir: dir?,
        jags: ordered,
        source: source?,
        complete,
        models: take("models")?,
        anims: take("anims")?,
        midi: take("midi")?,
        maps: take("maps")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::io::jagfile::JagFile;

    /// Write every file a complete snapshot must contain for `versionlist`,
    /// with `models`/`anims` as the record streams the loader reads.
    fn plant_snapshot(out_dir: &Path, versionlist: &[u8], models: &[u8], anims: &[u8]) -> Manifest {
        let version = version_hash(versionlist);
        let dir = out_dir.join(&version);
        std::fs::create_dir_all(&dir).unwrap();
        let mut jags = Vec::new();
        for name in JAGS {
            let bytes: &[u8] = if name == "versionlist" {
                versionlist
            } else {
                b"\0\0\x06\0\0\x06\0\0"
            };
            std::fs::write(dir.join(name), bytes).unwrap();
            jags.push((name.to_string(), bytes.len() as u64));
        }
        std::fs::write(dir.join("models.bin"), models).unwrap();
        std::fs::write(dir.join("anims.bin"), anims).unwrap();
        let manifest = Manifest {
            version,
            dir: dir.to_string_lossy().into_owned(),
            jags,
            source: "test-fixture".to_string(),
            complete: true,
            models: ArchiveStats {
                total: 1,
                unpacked: 1,
                skipped: 0,
                bytes: models.len() as u64,
            },
            anims: ArchiveStats {
                total: 1,
                unpacked: 1,
                skipped: 0,
                bytes: anims.len() as u64,
            },
            midi: ArchiveStats {
                total: 1,
                unpacked: 1,
                skipped: 0,
                bytes: 1,
            },
            maps: ArchiveStats {
                total: 1,
                unpacked: 1,
                skipped: 0,
                bytes: 1,
            },
        };
        std::fs::write(dir.join("midi.bin"), [0u8]).unwrap();
        std::fs::write(dir.join("maps.bin"), [0u8]).unwrap();
        std::fs::write(dir.join("manifest"), manifest_text(&manifest)).unwrap();
        manifest
    }

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("274bot-unpack-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn retained_staging_sweep_removes_only_dead_foreign_staging_directories() {
        let root = tmp("retained-staging-sweep");
        let self_pid = std::process::id();
        let mut foreign_pids = (1..=4).filter(|pid| *pid != self_pid);
        let dead_pid = foreign_pids.next().unwrap();
        let live_pid = foreign_pids.next().unwrap();
        let unknown_pid = foreign_pids.next().unwrap();

        let dead = root.join(format!(".0123456789abcdef.staging-{dead_pid}-0"));
        let current = root.join(format!(".0123456789abcdef.staging-{self_pid}-1"));
        let live = root.join(format!(".0123456789abcdef.staging-{live_pid}-2"));
        let unknown = root.join(format!(".0123456789abcdef.staging-{unknown_pid}-3"));
        let malformed = [
            ".not-a-version.staging-1-0",
            ".0123456789abcdef.staging-0-0",
            ".0123456789abcdef.staging-1-18446744073709551616",
            ".0123456789abcdef.staging-1-0-extra",
            ".0123456789abcdef.not-staging-1-0",
        ]
        .map(|name| root.join(name));
        let non_directory = root.join(format!(".0123456789abcdef.staging-{dead_pid}-1"));
        for path in [&dead, &current, &live, &unknown]
            .into_iter()
            .chain(malformed.iter())
        {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::write(&non_directory, b"not a directory").unwrap();

        sweep_retained_staging(&root, self_pid, |pid| pid != dead_pid);

        assert!(!dead.exists(), "dead foreign staging is swept");
        assert!(
            current.is_dir(),
            "the current process's staging is retained"
        );
        assert!(live.is_dir(), "live-owner staging is retained");
        assert!(unknown.is_dir(), "unknown-owner staging is retained");
        assert!(
            malformed.iter().all(|path| path.is_dir()),
            "malformed and nonstaging paths are untouched"
        );
        assert!(non_directory.is_file(), "matching files are untouched");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// One gzipped `main_file_cache` record per archive plus the versionlist
    /// jag the unpacker reads its archive tables from: version 1 for every
    /// entry (required) and the CRC of the stored gzip payload, exactly the
    /// pairs `OnDemand.validate` compares.
    fn synthetic_cache(dir: &Path) -> Vec<u8> {
        let entries: [(i32, &str, &[u8]); 4] = [
            (MODELS, "model", &[0u8; 18]),
            (
                ANIMS,
                "anim",
                &[
                    0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
                ],
            ),
            (MIDI, "midi", &[1u8, 2, 3]),
            (MAPS, "map", &[4u8, 5, 6, 7]),
        ];
        let mut jag_files: Vec<(String, Vec<u8>)> = Vec::new();
        let mut dat = vec![0u8; 520 * (entries.len() + 1)];
        for (index, (archive, name, raw)) in entries.iter().enumerate() {
            let sector = index + 1;
            let mut payload = gzip(raw);
            let crc = Packet::getcrc(&payload, 0, payload.len());
            payload.extend_from_slice(&[0x00, 0x01]);
            let block = sector * 520;
            dat[block..block + 2].copy_from_slice(&0u16.to_be_bytes());
            dat[block + 2..block + 4].copy_from_slice(&0u16.to_be_bytes());
            dat[block + 4..block + 7].copy_from_slice(&[0, 0, 0]);
            dat[block + 7] = (archive + 1) as u8;
            dat[block + 8..block + 8 + payload.len()].copy_from_slice(&payload);
            let size = payload.len() as u32;
            let mut idx = [0u8; 6];
            idx[0] = ((size >> 16) & 0xff) as u8;
            idx[1] = ((size >> 8) & 0xff) as u8;
            idx[2] = (size & 0xff) as u8;
            idx[3] = ((sector as u32 >> 16) & 0xff) as u8;
            idx[4] = ((sector as u32 >> 8) & 0xff) as u8;
            idx[5] = (sector as u32 & 0xff) as u8;
            std::fs::write(dir.join(format!("main_file_cache.idx{archive}")), idx).unwrap();
            jag_files.push((format!("{name}_version"), vec![0x00, 0x01]));
            jag_files.push((format!("{name}_crc"), crc.to_be_bytes().to_vec()));
        }
        std::fs::write(dir.join("main_file_cache.dat"), dat).unwrap();
        let refs: Vec<(&str, &[u8])> = jag_files
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
            .collect();
        let versionlist = jag(&refs);
        std::fs::write(dir.join("versionlist"), &versionlist).unwrap();
        for name in JAGS {
            if name != "versionlist" {
                std::fs::write(dir.join(name), b"\0\0\x06\0\0\x06\0\0").unwrap();
            }
        }
        versionlist
    }

    fn gzip(raw: &[u8]) -> Vec<u8> {
        use flate2::write::GzEncoder;
        let mut enc = GzEncoder::new(Vec::new(), flate2::Compression::best());
        enc.write_all(raw).unwrap();
        enc.finish().unwrap()
    }

    /// One `[id][len][raw]` record as a standalone byte stream.
    fn record(id: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_record(&mut out, id, data).unwrap();
        out
    }

    #[test]
    fn load_snapshot_once_injects_only_the_first_call() {
        reset_snapshot_inject_for_tests();
        let pid = std::process::id();
        let cache = std::env::temp_dir().join(format!("274bot-once-cache-{pid}"));
        let out = std::env::temp_dir().join(format!("274bot-once-out-{pid}"));
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&cache).unwrap();
        let versionlist = b"once-inject versionlist";
        std::fs::write(cache.join("versionlist"), versionlist).unwrap();
        let mut models = Vec::new();
        encode_record(&mut models, 1, &[0u8; 18]).unwrap();
        // One empty-ish anim record is still a truncated error; write a
        // minimal valid frame stream (same layout as tests/inject.rs).
        let anim_data: [u8; 15] = [
            0x00, 0x01, 0x75, 0x31, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x01,
        ];
        let mut anims = Vec::new();
        encode_record(&mut anims, 0, &anim_data).unwrap();
        plant_snapshot(&out, versionlist, &models, &anims);
        crate::dash3d::AnimFrame::init(16);

        let (a, first) =
            load_snapshot_once(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        assert!(first);
        assert_eq!(a.models, 1);
        let (b, first) =
            load_snapshot_once(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        assert!(!first);
        assert_eq!(a, b);
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn snapshot_state_requires_a_complete_version_bound_snapshot() {
        let cache = tmp("state-cache");
        let out = tmp("state-out");
        let versionlist = synthetic_cache(&cache);
        let version = version_hash(&versionlist);

        assert_eq!(
            snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            SnapshotState::Missing
        );

        let models = record(1, &[0u8; 18]);
        let anims = record(0, &[0x00, 0x01, 0x75, 0x31]);
        let manifest = plant_snapshot(&out, &versionlist, &models, &anims);
        assert!(matches!(
            snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            SnapshotState::Ready(_)
        ));

        // An interrupted publication (payload present, marker gone) is never
        // ready, even though the directory is nonempty.
        let dir = out.join(&version);
        std::fs::remove_file(dir.join("manifest")).unwrap();
        let state = snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        assert!(
            matches!(&state, SnapshotState::Incomplete(reason) if reason.contains("manifest")),
            "missing marker must be incomplete, got {state:?}"
        );

        // A pre-marker (legacy) manifest is not complete either.
        let mut legacy = manifest.clone();
        legacy.complete = false;
        std::fs::write(dir.join("manifest"), manifest_text(&legacy)).unwrap();
        let state = snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        assert!(
            matches!(&state, SnapshotState::Incomplete(reason) if reason.contains("completion marker")),
            "legacy manifest must be incomplete, got {state:?}"
        );

        std::fs::write(dir.join("manifest"), manifest_text(&manifest)).unwrap();
        std::fs::write(dir.join("models.bin"), &models[..models.len() - 1]).unwrap();
        let state = snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        assert!(
            matches!(&state, SnapshotState::Incomplete(reason) if reason.contains("models.bin")),
            "a truncated archive must be incomplete, got {state:?}"
        );
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn unpack_cache_publishes_completely_then_reuses_without_rewriting() {
        let cache = tmp("publish-cache");
        let out = tmp("publish-out");
        synthetic_cache(&cache);

        let first = unpack_cache(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        assert!(first.complete);
        assert_eq!(first.models.unpacked, 1);
        assert_eq!(first.models.bytes, 26); // [id u32][len u32][18 bytes]
        assert_eq!(first.source, "local-store");
        assert!(matches!(
            snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            SnapshotState::Ready(_)
        ));
        let models = Path::new(&first.dir).join("models.bin");
        let published = std::fs::metadata(&models).unwrap().modified().unwrap();

        // Warm: an already verified snapshot is returned as-is, not rewritten.
        let second = unpack_cache(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            std::fs::metadata(&models).unwrap().modified().unwrap(),
            published,
            "a complete snapshot must not be rewritten"
        );
        assert!(
            !std::fs::read_dir(&out)
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().contains(".staging-")),
            "staging directories must be cleaned up"
        );
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn prepare_snapshot_repairs_an_interrupted_snapshot_and_shares_one_attempt() {
        reset_preparation_for_tests();
        let cache = tmp("prepare-cache");
        let out = tmp("prepare-out");
        let versionlist = synthetic_cache(&cache);
        let version = version_hash(&versionlist);

        // A published snapshot whose completion marker was lost (interrupted
        // publish) must be repaired, not accepted.
        let models = record(1, &[0u8; 18]);
        let anims = record(0, &[0x00, 0x01, 0x75, 0x31]);
        plant_snapshot(&out, &versionlist, &models, &anims);
        std::fs::remove_file(out.join(&version).join("manifest")).unwrap();

        let prepared = prepare_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), None, None);
        match &*prepared {
            SnapshotPreparation::Ready {
                version: prepared_version,
                published,
                models: unpacked_models,
                ..
            } => {
                assert_eq!(prepared_version, &version);
                assert!(published, "an interrupted snapshot must be republished");
                assert_eq!(*unpacked_models, 1);
            }
            other => panic!("expected a repaired snapshot, got {other:?}"),
        }
        assert!(matches!(
            snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            SnapshotState::Ready(_)
        ));

        // Concurrent callers share one attempt: every thread observes the same
        // outcome, and only the first reports having published it. All eight
        // start before the first join, so their preparations overlap.
        let mut threads = Vec::with_capacity(8);
        for _ in 0..8 {
            let cache = cache.clone();
            let out = out.clone();
            threads.push(std::thread::spawn(move || {
                prepare_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), None, None)
            }));
        }
        let outcomes: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        let first = outcomes[0].clone();
        assert!(
            outcomes.iter().all(|outcome| Arc::ptr_eq(outcome, &first)),
            "concurrent preparations must share one attempt"
        );
        match &*first {
            SnapshotPreparation::Ready { published, .. } => {
                assert!(published, "the shared attempt is the repair that ran");
            }
            other => panic!("expected Ready, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn failed_preparation_is_shared_but_not_reused() {
        reset_preparation_for_tests();
        let cache = tmp("failed-cache");
        let out = tmp("failed-out");
        let versionlist = synthetic_cache(&cache);
        // Remove the local file store: nothing can be unpacked from here, and
        // no HTTP fetch can supply it.
        std::fs::remove_file(cache.join("main_file_cache.dat")).unwrap();

        let prepared = prepare_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), None, None);
        match &*prepared {
            SnapshotPreparation::Unavailable { reason } => {
                assert!(
                    reason.contains("main_file_cache.dat"),
                    "the reason must name the missing store, got {reason}"
                );
            }
            other => panic!("unpacking without a file store must be unavailable, got {other:?}"),
        }
        assert!(
            !out.join(version_hash(&versionlist)).exists(),
            "a failed preparation must not publish anything"
        );

        // A later request retries instead of inheriting the stale failure.
        synthetic_cache(&cache);
        let retried = prepare_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), None, None);
        assert!(
            retried.is_ready(),
            "a repaired cache must prepare on a later request: {retried:?}"
        );
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
    }

    /// The real local caches must satisfy the same rule the writer enforces:
    /// every entry with a nonzero versionlist version is present in the store
    /// and validates against its CRC/version pairing, while version-0 entries
    /// are the only ones skipped. This is the no-mirror check on real data:
    /// it fails the moment a store and its versionlist disagree.
    #[test]
    fn real_store_required_entries_validate() {
        for (label, cache) in [
            (
                "274",
                std::env::var("HOME")
                    .ok()
                    .map(|h| format!("{h}/experiments/Server/engine/data/pack/client")),
            ),
            (
                "289",
                std::env::var("HOME")
                    .ok()
                    .map(|h| format!("{h}/experiments/lostcity-289/engine/data/pack/client")),
            ),
        ] {
            let Some(cache) = cache else { continue };
            let Ok(versionlist) = std::fs::read(format!("{cache}/versionlist")) else {
                continue;
            };
            let jag = JagFile::new(versionlist);
            for (table, crc_table, idx) in [
                ("model_version", "model_crc", MODELS),
                ("anim_version", "anim_crc", ANIMS),
                ("midi_version", "midi_crc", MIDI),
                ("map_version", "map_crc", MAPS),
            ] {
                let versions_raw = jag.read(table).unwrap_or_default();
                let crcs_raw = jag.read(crc_table).unwrap_or_default();
                let total = versions_raw.len() / 2;
                let store = match file_store_dir(&cache) {
                    Some(store) => store,
                    None => continue,
                };
                let mut idx_file = File::open(format!("{store}/main_file_cache.idx{idx}")).unwrap();
                let idx_entries = (idx_file.metadata().unwrap().len() / 6) as i32;
                let (mut zero, mut nonzero, mut missing_idx, mut zero_size, mut read_fail) =
                    (0, 0, 0, 0, 0);
                let mut bad_validate = 0;
                let mut bad_examples: Vec<(i32, i32, i32, usize)> = Vec::new();
                for file in 0..total as i32 {
                    let version = ((versions_raw[file as usize * 2] as i32) << 8)
                        | versions_raw[file as usize * 2 + 1] as i32;
                    let crc = if (file as usize) * 4 + 4 <= crcs_raw.len() {
                        i32::from_be_bytes([
                            crcs_raw[file as usize * 4],
                            crcs_raw[file as usize * 4 + 1],
                            crcs_raw[file as usize * 4 + 2],
                            crcs_raw[file as usize * 4 + 3],
                        ])
                    } else {
                        0
                    };
                    if version == 0 {
                        zero += 1;
                        continue;
                    }
                    nonzero += 1;
                    if file >= idx_entries {
                        missing_idx += 1;
                        continue;
                    }
                    let size = idx_size(&mut idx_file, file).unwrap();
                    if size <= 0 {
                        zero_size += 1;
                        continue;
                    }
                    let Some(data) = cache_read(&cache, idx, file) else {
                        read_fail += 1;
                        continue;
                    };
                    if !crate::io::ondemand::validate(crc, version, Some(&data)) {
                        bad_validate += 1;
                        if bad_examples.len() < 3 {
                            bad_examples.push((file, version, crc, data.len()));
                        }
                    }
                }
                assert_eq!(
                    (missing_idx, zero_size, read_fail, bad_validate),
                    (0, 0, 0, 0),
                    "{label} {table}: required entries must all be present and validate \
                     (zero={zero} nonzero={nonzero} examples={bad_examples:?})"
                );
                assert_eq!(
                    zero + nonzero,
                    total,
                    "{label} {table}: every versionlist entry is either absent (version 0) or required"
                );
            }
        }
    }

    /// A fake update-server entry source: serves payloads per
    /// `(on-demand archive, file)` and can report entries the engine rejects.
    struct FakeSource {
        payloads: HashMap<(i32, i32), Vec<u8>>,
        absent: Vec<(i32, i32)>,
        requested: Vec<(i32, i32)>,
        calls: usize,
    }

    impl EntrySource for FakeSource {
        fn request_entry(&mut self, archive: i32, file: i32) -> Result<(), String> {
            self.requested.push((archive, file));
            Ok(())
        }

        fn take_entries(
            &mut self,
            _until: std::time::Instant,
            out: &mut Vec<FetchedEntry>,
        ) -> Result<(), String> {
            self.calls += 1;
            for (archive, file) in self.requested.drain(..) {
                if self.absent.contains(&(archive, file)) {
                    return Err(format!(
                        "archive {archive} file {file}: the engine reports the entry absent"
                    ));
                }
                let payload = self
                    .payloads
                    .get(&(archive, file))
                    .cloned()
                    .ok_or_else(|| {
                        format!("archive {archive} file {file}: the engine returned no payload")
                    })?;
                out.push(FetchedEntry {
                    archive,
                    file,
                    payload,
                });
            }
            Ok(())
        }
    }

    fn cold_fill_source() -> FakeSource {
        let mut source = FakeSource {
            payloads: HashMap::new(),
            absent: Vec::new(),
            requested: Vec::new(),
            calls: 0,
        };
        source.payloads.insert((0, 0), vec![0u8; 18]);
        source.payloads.insert(
            (1, 0),
            vec![
                0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        );
        source.payloads.insert((2, 0), vec![1, 2, 3]);
        source.payloads.insert((3, 0), vec![4, 5, 6, 7]);
        source
    }

    #[test]
    fn cold_fill_uses_the_update_server_source_and_requires_every_entry() {
        let cache = tmp("cold-fill-cache");
        let out = tmp("cold-fill-out");
        synthetic_cache(&cache);
        // No local file store at all: the only source left is the update
        // server, which is exactly the genuinely cold case.
        for idx in 1..=4 {
            let _ = std::fs::remove_file(cache.join(format!("main_file_cache.idx{idx}")));
        }
        std::fs::remove_file(cache.join("main_file_cache.dat")).unwrap();

        let mut source = cold_fill_source();
        let manifest =
            fetch_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), &mut source).unwrap();
        assert_eq!(manifest.source, "update-server");
        assert!(manifest.complete);
        assert_eq!(manifest.models.unpacked, 1);
        assert_eq!(manifest.anims.unpacked, 1);
        assert!(source.calls >= 1, "the fill must go through the source");
        assert!(matches!(
            snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            SnapshotState::Ready(_)
        ));

        // A required entry the engine cannot produce fails the fill and
        // publishes nothing, even after the earlier archives were staged.
        let out = tmp("cold-fill-failed-out");
        let mut source = cold_fill_source();
        source.absent.push((3, 0));
        let err = fetch_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), &mut source)
            .unwrap_err();
        assert!(
            err.to_string().contains("absent"),
            "an absent required entry must fail the fill, got: {err}"
        );
        assert!(
            matches!(
                snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
                SnapshotState::Missing
            ),
            "a failed cold fill must not leave a snapshot behind"
        );
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn record_round_trip() {
        let mut buf = Vec::new();
        let payload = b"gunzipped model bytes";
        encode_record(&mut buf, 7, payload).unwrap();
        encode_record(&mut buf, 42, b"").unwrap();

        let mut pos = 0;
        let (id0, data0) = decode_record(&buf, &mut pos).unwrap();
        assert_eq!(id0, 7);
        assert_eq!(data0, payload);

        let (id1, data1) = decode_record(&buf, &mut pos).unwrap();
        assert_eq!(id1, 42);
        assert!(data1.is_empty());
        assert_eq!(pos, buf.len());
    }

    #[test]
    fn decode_rejects_truncated_header() {
        let mut pos = 0;
        assert!(decode_record(&[1, 2, 3], &mut pos).is_none());
    }

    #[test]
    fn decode_rejects_truncated_body() {
        let mut buf = Vec::new();
        encode_record(&mut buf, 1, b"abcdef").unwrap();
        // Header (8 bytes) declares 6 bytes, but the slice ends after 9.
        let mut pos = 0;
        assert!(decode_record(&buf[..9], &mut pos).is_none());
    }

    #[test]
    fn manifest_text_round_trips() {
        let cache = tmp("manifest-cache");
        let out = tmp("manifest-out");
        let versionlist = synthetic_cache(&cache);
        let models = record(1, &[0u8; 18]);
        let anims = record(0, &[0x00, 0x01, 0x75, 0x31]);
        let manifest = plant_snapshot(&out, &versionlist, &models, &anims);
        let parsed = manifest_from_text(&manifest_text(&manifest)).unwrap();
        assert_eq!(parsed, manifest);
        assert!(manifest_from_text("version=x\n").is_none());
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn empty_record_stream_is_an_error() {
        let path =
            std::env::temp_dir().join(format!("274bot-empty-records-{}", std::process::id()));
        std::fs::write(&path, b"").unwrap();
        let err = load_records(&path, |_, _| {}).unwrap_err();
        assert!(err.to_string().contains("empty"), "got: {err}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn version_hash_is_stable_and_short() {
        assert_eq!(version_hash(b"same"), version_hash(b"same"));
        assert_ne!(version_hash(b"same"), version_hash(b"diff"));
        assert_eq!(version_hash(b"x").len(), 16);
    }

    #[test]
    fn gunzip_rejects_truncated_stream() {
        // Valid gzip magic but a truncated header/stream must not decode.
        let bytes = [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert!(gunzip(&bytes).is_none());
    }

    #[test]
    fn corrupt_gzip_payload_is_an_error() {
        let version = [0x00u8, 0x01];
        let crc = [0x00u8, 0x00, 0x00, 0x00];
        let versionlist = JagFile::new(jag(&[
            ("model_version", &version[..]),
            ("model_crc", &crc[..]),
        ]));

        let tmp =
            std::env::temp_dir().join(format!("274bot-unpack-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        // idx1: one entry, size=10, sector=1.
        std::fs::write(tmp.join("main_file_cache.idx1"), [0, 0, 10, 0, 0, 1]).unwrap();

        // dat: one 520-byte block at sector 1 (block offset 520).
        let mut dat = vec![0u8; 520 * 2];
        let b = 520;
        dat[b + 7] = 2; // archive_id = idx + 1
        dat[b + 8..b + 16].copy_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00]);
        dat[b + 16] = 0x00; // 2-byte version trailer
        dat[b + 17] = 0x01;
        std::fs::write(tmp.join("main_file_cache.dat"), dat).unwrap();

        let tables = ArchiveTables::read(&versionlist, "model_version", "model_crc").unwrap();
        let mut source = StorePayload::open(tmp.to_str().unwrap(), MODELS, &tables).unwrap();
        let err = unpack_archive(&tmp, &tables, MODELS, "models.bin", &mut source).unwrap_err();
        assert!(
            err.to_string().contains("gzip") || err.to_string().contains("version/CRC check"),
            "a payload whose trailer/CRC do not match must be a hard error, got: {err}"
        );
    }

    /// A required (`version != 0`) entry the store cannot produce is an error,
    /// while `version == 0` entries are counted as intentionally absent. This
    /// is the gate that separates "engine never had it" from "preparation is
    /// incomplete".
    #[test]
    fn required_entries_must_be_present_and_validate() {
        let cache = tmp("required-cache");
        let out = tmp("required-out");
        let versionlist = synthetic_cache(&cache);
        let jagfile = JagFile::new(versionlist);

        // One required model entry, present and valid: unpacks.
        let tables = ArchiveTables::read(&jagfile, "model_version", "model_crc").unwrap();
        assert_eq!(tables.total(), 1);
        assert_eq!(tables.required().count(), 1);
        let mut source = StorePayload::open(cache.to_str().unwrap(), MODELS, &tables).unwrap();
        let stats = unpack_archive(&out, &tables, MODELS, "models.bin", &mut source).unwrap();
        assert_eq!(stats.unpacked, 1);
        assert_eq!(stats.skipped, 0);

        // A version-0 entry is intentionally absent, not an error.
        let absent_version = [0x00u8, 0x00];
        let absent_crc = [0x00u8, 0x00, 0x00, 0x00];
        let absent = JagFile::new(jag(&[
            ("model_version", &absent_version[..]),
            ("model_crc", &absent_crc[..]),
        ]));
        let tables = ArchiveTables::read(&absent, "model_version", "model_crc").unwrap();
        assert_eq!(tables.required().count(), 0);
        let mut source = StorePayload::open(cache.to_str().unwrap(), MODELS, &tables).unwrap();
        let stats = unpack_archive(&out, &tables, MODELS, "models.bin", &mut source).unwrap();
        assert_eq!(stats.unpacked, 0);
        assert_eq!(stats.skipped, 1);

        // The same required entry with no store record is a hard error.
        std::fs::write(cache.join("main_file_cache.idx1"), [0, 0, 0, 0, 0, 0]).unwrap();
        let tables = ArchiveTables::read(&jagfile, "model_version", "model_crc").unwrap();
        let mut source = StorePayload::open(cache.to_str().unwrap(), MODELS, &tables).unwrap();
        let err = unpack_archive(&out, &tables, MODELS, "models.bin", &mut source).unwrap_err();
        assert!(
            err.to_string().contains("store entry is empty"),
            "a required entry with no store record must fail, got: {err}"
        );

        // And a required entry whose payload does not validate is an error.
        synthetic_cache(&cache);
        let mut dat = std::fs::read(cache.join("main_file_cache.dat")).unwrap();
        dat[520 + 8] ^= 0xff; // corrupt the gzip payload, leaving the trailer
        std::fs::write(cache.join("main_file_cache.dat"), dat).unwrap();
        let tables = ArchiveTables::read(&jagfile, "model_version", "model_crc").unwrap();
        let mut source = StorePayload::open(cache.to_str().unwrap(), MODELS, &tables).unwrap();
        let err = unpack_archive(&out, &tables, MODELS, "models.bin", &mut source).unwrap_err();
        assert!(
            err.to_string().contains("version/CRC check"),
            "a required entry that does not validate must fail, got: {err}"
        );
        let _ = std::fs::remove_dir_all(&cache);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn stage_jags_falls_back_to_raw_wordenc_and_idx0_slot_7() {
        let root =
            std::env::temp_dir().join(format!("client-stage-jags-wordenc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = root.join("data/pack/client");
        let raw = root.join("data/raw");
        let staging = root.join("staging");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&raw).unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        for name in [
            "title",
            "config",
            "interface",
            "media",
            "versionlist",
            "textures",
            "sounds",
        ] {
            std::fs::write(cache.join(name), jag(&[(name, b"ok")])).unwrap();
        }
        let raw_wordenc = jag(&[("badenc.txt", b"from-raw")]);
        std::fs::write(raw.join("wordenc"), &raw_wordenc).unwrap();
        let staged = stage_jags(cache.to_str().unwrap(), &staging).unwrap();
        assert_eq!(staged.len(), JAGS.len());
        assert_eq!(std::fs::read(staging.join("wordenc")).unwrap(), raw_wordenc);

        // Remove data/raw/wordenc and populate main_file_cache.idx0 slot 7.
        std::fs::remove_file(raw.join("wordenc")).unwrap();
        std::fs::remove_file(staging.join("wordenc")).unwrap();
        let idx0_wordenc = jag(&[("badenc.txt", b"from-idx0")]);
        let mut dat = vec![0u8; 520];
        let mut sector = vec![0u8; 520];
        sector[0] = 0;
        sector[1] = 7;
        sector[2] = 0;
        sector[3] = 0;
        sector[4] = 0;
        sector[5] = 0;
        sector[6] = 0;
        sector[7] = 1; // archive id = 0 + 1
        sector[8..8 + idx0_wordenc.len()].copy_from_slice(&idx0_wordenc);
        dat.extend_from_slice(&sector);
        std::fs::write(cache.join("main_file_cache.dat"), &dat).unwrap();
        let mut idx0 = vec![0u8; 8 * 6];
        let off = 7 * 6;
        let len = idx0_wordenc.len();
        idx0[off] = ((len >> 16) & 0xff) as u8;
        idx0[off + 1] = ((len >> 8) & 0xff) as u8;
        idx0[off + 2] = (len & 0xff) as u8;
        idx0[off + 3] = 0;
        idx0[off + 4] = 0;
        idx0[off + 5] = 1; // first sector = 1
        std::fs::write(cache.join("main_file_cache.idx0"), &idx0).unwrap();

        let staged2 = stage_jags(cache.to_str().unwrap(), &staging).unwrap();
        assert_eq!(staged2.len(), JAGS.len());
        assert_eq!(
            std::fs::read(staging.join("wordenc")).unwrap(),
            idx0_wordenc
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn jag(files: &[(&str, &[u8])]) -> Vec<u8> {
        let packed: Vec<Vec<u8>> = files.iter().map(|(_, d)| bz2(d)).collect();
        let data_len: usize = packed.iter().map(|d| d.len()).sum();
        let total = (8 + 10 * files.len() + data_len) as i32;
        let mut out = Vec::new();
        g3(&mut out, total);
        g3(&mut out, total);
        out.push((files.len() >> 8) as u8);
        out.push(files.len() as u8);
        for ((name, data), packed_data) in files.iter().zip(packed.iter()) {
            out.extend_from_slice(&JagFile::gen_hash(name).to_be_bytes());
            g3(&mut out, data.len() as i32);
            g3(&mut out, packed_data.len() as i32);
        }
        for d in &packed {
            out.extend_from_slice(d);
        }
        out
    }

    fn bz2(data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        enc.write_all(data).unwrap();
        let out = enc.finish().unwrap();
        assert!(out.starts_with(b"BZh"));
        out[4..].to_vec()
    }

    fn g3(out: &mut Vec<u8>, value: i32) {
        out.push((value >> 16) as u8);
        out.push((value >> 8) as u8);
        out.push(value as u8);
    }
}
