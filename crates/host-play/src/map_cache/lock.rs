//! Cross-process publish and capacity lock guards.

use crate::map_cache::error::MapCacheError;
use crate::map_cache::CAPACITY_GENERATION_BYTES;
use nav_planner::map::MapError;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Cross-process advisory lock guard. The OS releases this lock when the
/// owning process exits, so there is no PID marker or stale-lock takeover.
#[derive(Debug)]
pub(super) struct PublishLock {
    pub(in crate::map_cache) file: File,
}

impl PublishLock {
    pub(in crate::map_cache) fn open_control(path: &Path) -> Result<File, MapCacheError> {
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => Ok(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                Ok(OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(path)?)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub(in crate::map_cache) fn try_acquire(path: &Path) -> Result<Option<Self>, MapCacheError> {
        let file = Self::open_control(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    /// Probe an existing control file without changing the census namespace.
    /// A missing control file cannot have an admitted publication owner.
    pub(in crate::map_cache) fn is_busy(path: &Path) -> Result<bool, MapCacheError> {
        let file = match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        match file.try_lock() {
            Ok(()) => {
                let _probe = Self { file };
                Ok(false)
            }
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub(in crate::map_cache) fn try_acquire_shared(
        path: &Path,
    ) -> Result<Option<Self>, MapCacheError> {
        let file = Self::open_control(path)?;
        match file.try_lock_shared() {
            Ok(()) => Ok(Some(Self { file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

impl Drop for PublishLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// The existing capacity lock file carries a checked generation so a bounded
/// directory census can detect product mutations between cooperative units.
/// This is a live, lock-ordered change counter, not crash-durable artifact
/// metadata. New processes census the filesystem before using it.
pub(super) struct CapacityLock {
    pub(in crate::map_cache) guard: PublishLock,
    pub(in crate::map_cache) generation: u64,
}

impl CapacityLock {
    pub(in crate::map_cache) fn try_acquire(path: &Path) -> Result<Option<Self>, MapCacheError> {
        let Some(guard) = PublishLock::try_acquire(path)? else {
            return Ok(None);
        };
        let mut file = &guard.file;
        let length = file.metadata()?.len();
        let generation = match length {
            0 => {
                file.seek(SeekFrom::Start(0))?;
                file.write_all(&0u64.to_le_bytes())?;
                0
            }
            CAPACITY_GENERATION_BYTES => {
                let mut bytes = [0; std::mem::size_of::<u64>()];
                file.seek(SeekFrom::Start(0))?;
                file.read_exact(&mut bytes)?;
                u64::from_le_bytes(bytes)
            }
            _ => {
                return Err(MapCacheError::Map(MapError::Invalid(
                    "map-cache capacity generation metadata",
                )))
            }
        };
        Ok(Some(Self { guard, generation }))
    }

    pub(in crate::map_cache) fn generation(&self) -> u64 {
        self.generation
    }

    pub(in crate::map_cache) fn bump(&mut self) -> Result<u64, MapCacheError> {
        let generation =
            self.generation
                .checked_add(1)
                .ok_or(MapCacheError::Map(MapError::Limit(
                    "map-cache capacity generation",
                )))?;
        let mut file = &self.guard.file;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&generation.to_le_bytes())?;
        self.generation = generation;
        Ok(generation)
    }
}
