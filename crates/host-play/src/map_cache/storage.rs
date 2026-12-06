//! Bounded file reads, atomic writes and directory sync for the cache.

use crate::map_cache::error::MapCacheError;
use crate::map_cache::lock::CapacityLock;
use crate::map_cache::ready::run_once;
use crate::map_cache::TEMP_COUNTER;
use nav_planner::map::cache::UnitKey;
use nav_planner::map::formats::{PayloadReceipt, MAX_JSON_BYTES};
use nav_planner::map::identity::Digest;
use nav_planner::map::MapError;
use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering as AtomicOrdering;

pub(super) fn encode_json_bounded<T: Serialize>(value: &T) -> Result<Vec<u8>, MapCacheError> {
    let bytes = serde_json::to_vec(value).map_err(MapError::Schema)?;
    if bytes.len() > MAX_JSON_BYTES {
        return Err(MapCacheError::Map(MapError::Limit("manifest bytes")));
    }
    Ok(bytes)
}

pub(super) fn regular_file_length(path: &Path) -> Result<Option<u64>, MapCacheError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err(MapCacheError::Map(MapError::Path))
        }
        Ok(metadata) => Ok(Some(metadata.len())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, MapCacheError> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(MapCacheError::Map(MapError::Path));
    }
    if metadata.len() > limit as u64 {
        return Err(MapCacheError::Map(MapError::Limit("payload bytes")));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(MapCacheError::Map(MapError::Limit("payload bytes")));
    }
    Ok(bytes)
}

pub(super) fn clear_ready_checkpoint(
    directory: &Path,
    capacity: &mut CapacityLock,
) -> Result<(), MapCacheError> {
    if regular_file_length(&directory.join("checkpoint.json"))?.is_some() {
        capacity.bump()?;
        clear_checkpoint(directory)?;
    }
    Ok(())
}

pub(super) fn clear_checkpoint(directory: &Path) -> Result<(), MapCacheError> {
    match fs::remove_file(directory.join("checkpoint.json")) {
        Ok(()) => sync_directory(directory),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn read_receipt(path: &Path, limit: usize) -> Result<PayloadReceipt, MapCacheError> {
    let bytes = read_bounded(path, limit)?;
    Ok(PayloadReceipt {
        bytes: bytes.len() as u32,
        sha256: Digest::of(&bytes),
    })
}

pub(super) fn unit_relative_path(key: UnitKey) -> Result<PathBuf, MapCacheError> {
    match key {
        UnitKey::ClientPois => Ok(PathBuf::from("client-pois.json")),
        UnitKey::Terrain { tile } => Ok(tile.relative_path()?),
    }
}

pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), MapCacheError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    atomic_write_file(path, bytes, true)
}

// Callers prepare and account for parent directories before writing the file.
pub(super) fn atomic_write_file(
    path: &Path,
    bytes: &[u8],
    sync_parent: bool,
) -> Result<(), MapCacheError> {
    let parent = path
        .parent()
        .ok_or_else(|| MapCacheError::Message("map artifact has no parent".into()))?;
    let counter = TEMP_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    let name = path
        .file_name()
        .ok_or_else(|| MapCacheError::Message("map artifact has no filename".into()))?
        .to_string_lossy();
    let temp = parent.join(format!(".{name}.tmp-{}-{counter}", std::process::id()));
    let result = write_temp_then_rename(&temp, path, bytes);
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    if sync_parent {
        sync_directory(parent)?;
    }
    Ok(())
}

fn write_temp_then_rename(temp: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .truncate(false)
        .open(temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    run_once(|| fs::rename(temp, path))?;
    Ok(())
}

#[cfg(all(test, not(windows)))]
thread_local! {
    static TEST_DIRECTORY_SYNCS: std::cell::RefCell<Option<Vec<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(not(windows))]
pub(super) fn sync_directory(path: &Path) -> Result<(), MapCacheError> {
    #[cfg(test)]
    TEST_DIRECTORY_SYNCS.with(|trace| {
        if let Some(paths) = trace.borrow_mut().as_mut() {
            paths.push(path.to_path_buf());
        }
    });
    match File::open(path).and_then(|file| file.sync_all()) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(windows)]
pub(super) fn sync_directory(_path: &Path) -> Result<(), MapCacheError> {
    // Rust's std directory open lacks FILE_FLAG_BACKUP_SEMANTICS; the file
    // writes are synced individually, so there is no portable directory sync.
    Ok(())
}
