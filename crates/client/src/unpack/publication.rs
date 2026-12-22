#[cfg(unix)]
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::io::jagfile::JagFile;
use crate::io::ondemand::cache_read;

use super::snapshot::*;
use super::store::{read_archive_tables, unpack_stores};
use super::*;

pub(super) fn copy_retained_payloads(
    completed: &Path,
    staging: &Path,
    integrity: &IntegrityMetadata,
) -> Result<(), UnpackError> {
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
    Ok(())
}

pub(super) struct RetainedPublication<'a> {
    completed: &'a Path,
    out_root: &'a Path,
    versionlist: &'a [u8],
    staging: &'a Path,
    target: &'a Path,
    manifest: Manifest,
    integrity: &'a IntegrityMetadata,
    version: &'a str,
}

pub(super) fn publish_retained_snapshot(
    input: RetainedPublication<'_>,
) -> Result<Manifest, UnpackError> {
    let RetainedPublication {
        completed,
        out_root,
        versionlist,
        staging,
        target,
        mut manifest,
        integrity,
        version,
    } = input;
    copy_retained_payloads(completed, staging, integrity)?;
    manifest.dir = target.to_string_lossy().into_owned();
    let text = manifest_text(&manifest);
    validate_records(&manifest, &text)?;
    write_synced(
        &staging.join("manifest"),
        text.as_bytes(),
        "write retained manifest",
    )?;
    write_integrity_marker(
        staging,
        versionlist,
        text.as_bytes(),
        Some(&integrity.payload_sha256),
    )?;
    sync_directory(staging)
        .map_err(|error| UnpackError::io("sync retained staging directory", error))?;
    publish(staging, target, true)?;
    match checked_snapshot_state(out_root, version, versionlist) {
        SnapshotState::Ready(manifest) => Ok(manifest),
        other => Err(UnpackError::new(format!(
            "retained snapshot failed verification: {}",
            other.describe()
        ))),
    }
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

    let (source_state, integrity) = inspect_snapshot_dir(
        completed,
        &version,
        versionlist,
        InspectionOptions {
            require_integrity: true,
            verify_payloads: false,
        },
    );
    let manifest = match source_state {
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
    let result = publish_retained_snapshot(RetainedPublication {
        completed,
        out_root,
        versionlist,
        staging: &staging,
        target: &target,
        manifest,
        integrity: &integrity,
        version: &version,
    });
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Staged publication from the local store. The network fill
/// ([`fill::NetworkSnapshot`]) shares the staging, manifest and publish steps.
/// Runtime retained callers serialize both publishers with `PreparationLock`;
/// old completion state is invalidated before any published file is replaced.
pub(super) fn publish_snapshot(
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
    let mut stores = store::open_store_payloads(store_dir, &tables)?;

    let dir_path = Path::new(out_dir).join(&version);
    std::fs::create_dir_all(out_dir)
        .map_err(|error| UnpackError::io("create snapshot root", error))?;
    let staging = create_staging_dir(Path::new(out_dir), &version)?;
    let dir = dir_path.to_string_lossy().into_owned();

    let result = (|| {
        let jags = stage_jags(cache_dir, &staging)?;
        let archives = unpack_stores(&staging, &tables, &mut stores)?;
        stage_manifest(
            &staging,
            ManifestInput {
                dir: &dir,
                version: &version,
                versionlist: &versionlist,
                jags,
                archives,
                origin: "local-store",
            },
        )?;
        publish_staged(cache_dir, &versionlist, &staging, &dir_path)
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result?;
    verify_published(out_dir, &version, &versionlist)
}

/// Copy the jag packs into `staging` and return their staged sizes.
pub(super) fn stage_jags(
    cache_dir: &str,
    staging: &Path,
) -> Result<Vec<(String, u64)>, UnpackError> {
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
pub(super) fn stage_wordenc_fallback(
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

pub(super) struct ManifestInput<'a> {
    pub(super) dir: &'a str,
    pub(super) version: &'a str,
    pub(super) versionlist: &'a [u8],
    pub(super) jags: Vec<(String, u64)>,
    pub(super) archives: [ArchiveStats; ARCHIVES.len()],
    pub(super) origin: &'a str,
}

/// Write the manifest and integrity metadata for staged payloads. `origin`
/// names where the record payloads came from.
pub(super) fn stage_manifest(
    staging: &Path,
    input: ManifestInput<'_>,
) -> Result<Manifest, UnpackError> {
    let ManifestInput {
        dir,
        version,
        versionlist,
        jags,
        archives,
        origin,
    } = input;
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
pub(super) fn publish_staged(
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

pub(super) fn verify_published(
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
pub(super) fn publish(staging: &Path, dir: &Path, retained: bool) -> Result<(), UnpackError> {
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

pub(super) fn invalidate_completion_marker(staging: &Path, dir: &Path) -> Result<(), UnpackError> {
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

pub(super) fn publish_file(
    staging: &Path,
    staged: &Path,
    target: &Path,
) -> Result<(), UnpackError> {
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
pub(super) fn move_existing_to_staging(staging: &Path, target: &Path) -> Result<(), UnpackError> {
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
pub(super) fn move_file_write_through(from: &Path, to: &Path) -> io::Result<()> {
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
pub(super) fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(windows)]
pub(super) fn sync_directory(_path: &Path) -> io::Result<()> {
    // Windows has no documented, unprivileged directory-fsync equivalent:
    // FlushFileBuffers is specified for writable file handles, not directories.
    // Payload files are individually sync_all()'d before publication and every
    // namespace move uses MoveFileExW(MOVEFILE_WRITE_THROUGH). That supports
    // process-crash-safe marker ordering; directory creation itself is not
    // claimed power-loss durable on Windows.
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub(super) fn sync_directory(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "snapshot publication requires Unix directory sync or Windows write-through rename",
    ))
}

/// Existing `.version.staging-PID-counter` naming, acquired with create_dir so
/// collisions never remove or clean a directory owned by another attempt.
pub(super) fn staging_dir(out_dir: &Path, version: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    out_dir.join(format!(
        ".{version}.staging-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

pub(super) fn create_staging_dir(out_dir: &Path, version: &str) -> Result<PathBuf, UnpackError> {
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
pub(super) fn parse_retained_staging_owner(name: &str) -> Option<u32> {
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
pub(super) fn sweep_retained_staging(root: &Path, self_pid: u32, is_alive: impl Fn(u32) -> bool) {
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
