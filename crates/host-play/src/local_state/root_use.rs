//! A product startup holds `<root>/instance.lock` exclusively before it
//! opens saved state. The OS releases the lock when the process exits.
//! The state service shares the frontend's locked descriptor.
//!
//! Shared leases remain for library compositions and contention tests.
//! Maintenance takes an independent exclusive lock and never waits.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::sync::Arc;

use super::files::StateRoot;

/// A state root cannot be opened by this process.
#[derive(Debug, thiserror::Error)]
pub enum StateRootLockError {
    #[error("Another 274bot process is using state root {}. Close that process before starting 274bot.", root.display())]
    InUse { root: std::path::PathBuf },
    #[error("Cannot lock 274bot state root {}: {source}", root.display())]
    Io {
        root: std::path::PathBuf,
        #[source]
        source: io::Error,
    },
}

/// One holder of a root's `instance.lock`, shared or exclusive. Clones
/// share one locked descriptor; the lock is released when the last holder
/// drops.
#[derive(Clone, Debug)]
pub struct RootUse {
    _lease: Arc<Lease>,
}

#[derive(Debug)]
struct Lease {
    file: File,
}

impl RootUse {
    /// Hold the root exclusively before any startup reads or writes.
    pub fn acquire(root: &StateRoot) -> Result<Self, StateRootLockError> {
        Self::exclusive(root)
            .map_err(|source| StateRootLockError::Io {
                root: root.path().to_path_buf(),
                source,
            })?
            .ok_or_else(|| StateRootLockError::InUse {
                root: root.path().to_path_buf(),
            })
    }

    /// Take `root`'s lease shared, without waiting: `Ok(None)` while an
    /// independent startup or maintenance lock holds it exclusive.
    pub fn shared(root: &StateRoot) -> io::Result<Option<Self>> {
        let file = open(root)?;
        // Without another validated lease, inspect the schema while no
        // product connection can be using the database.
        match file.try_lock() {
            Ok(()) => {
                check_format(root)?;
                file.unlock()?;
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error),
        }
        match file.try_lock_shared() {
            Ok(()) => Ok(Some(Self {
                _lease: Arc::new(Lease { file }),
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Take `root`'s lease exclusive, without waiting: `Ok(None)` while any
    /// other process (or another lease of this one) uses the root.
    pub fn exclusive(root: &StateRoot) -> io::Result<Option<Self>> {
        let file = open(root)?;
        match file.try_lock() {
            Ok(()) => {
                check_format(root)?;
                Ok(Some(Self {
                    _lease: Arc::new(Lease { file }),
                }))
            }
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // The last holder releases the lock explicitly: a child that
        // briefly inherited the descriptor must not keep the root in use.
        let _ = self.file.unlock();
    }
}

fn check_format(root: &StateRoot) -> io::Result<()> {
    super::sql::refuse_unsupported_root(root).map_err(|failure| match failure {
        super::sql::SqlFailure::Refused { detail, .. } => {
            io::Error::new(io::ErrorKind::InvalidData, detail.to_string())
        }
        super::sql::SqlFailure::Wait(_) => {
            io::Error::new(io::ErrorKind::WouldBlock, "the state database is busy")
        }
    })
}

fn open(root: &StateRoot) -> io::Result<File> {
    if !root.instance_lock_file().exists() {
        check_format(root)?;
    }
    vault::create_private_dir(root.path())?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(root.instance_lock_file())
}

#[cfg(test)]
#[path = "root_use_process_tests.rs"]
mod process_tests;
