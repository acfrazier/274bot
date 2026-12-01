//! One startup probe and move-aside decision for saved files with a known
//! shape older than the 0.2.8 format. The probe deliberately recognizes
//! shapes, not writer releases or values that merely resemble an older
//! default. A shape 0.2.8 read without asking the user is in the 0.2.8
//! format, whichever release wrote it, and is never refused here.

use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use vault::{check_private_path, read_regular_file, PrivateKind, VaultError};

pub use crate::local_state::StateRoot;
use crate::local_state::{hint_has_pre_0_2_8_shape, RootUse, ServerRosterError, MAX_HINT_BYTES};

/// Which response the frontend got to its single saved-data question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedDataChoice {
    /// Move every recognized old-shape file aside before starting normally.
    Rename,
    /// Leave every file untouched and stop startup.
    Keep,
}

/// One complete set of files refused as older saved-data formats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDataRefusal {
    paths: Vec<PathBuf>,
}

impl SavedDataRefusal {
    /// A one-file refusal from a vault's post-decryption format check.
    pub fn from_vault_error(error: &VaultError) -> Option<Self> {
        match error {
            VaultError::UnsupportedSavedFormat { path } => Some(Self {
                paths: vec![path.clone()],
            }),
            _ => None,
        }
    }

    /// Every refused file, in stable path order.
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Resolve this refusal after the frontend's one explicit choice.
    pub fn resolve(self, choice: SavedDataChoice) -> Result<(), SavedDataResolveError> {
        match choice {
            SavedDataChoice::Keep => Err(SavedDataResolveError::Declined(self)),
            SavedDataChoice::Rename => {
                for path in &self.paths {
                    if let Err(source) = move_aside(path) {
                        let path = path.clone();
                        return Err(SavedDataResolveError::Move {
                            refusal: self,
                            path,
                            source,
                        });
                    }
                }
                Ok(())
            }
        }
    }
}

impl fmt::Display for SavedDataRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = api::local_state::FailureReason::UnsupportedSavedFormat;
        for (index, path) in self.paths.iter().enumerate() {
            if index != 0 {
                f.write_str("\n")?;
            }
            write!(f, "{}: {reason}", path.display())?;
        }
        Ok(())
    }
}

/// A shallow startup snapshot. It contains only paths that must be resolved;
/// current store contents continue through their existing readers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedDataStartup {
    refusal: Option<SavedDataRefusal>,
}

impl SavedDataStartup {
    /// Check the resolved state root for legacy formats that need one
    /// startup refusal decision.
    ///
    /// Script settings use the root-wide local-state service. Its importer
    /// owns their readiness and errors. Loadouts are checked early for
    /// ordinary read failures. Bank hints have older shapes that this step
    /// can identify. With no database or server source, it can also refuse
    /// retired worlds before starting any importer. Otherwise the roster
    /// importer checks whether a committed SQL roster supersedes them.
    ///
    /// Preferences are not probed. They live in the state database, and the
    /// legacy `panel-ui.json` is only an import source that its writer reads.
    /// After the upgrade copy, an unreadable source refuses preferences on
    /// their own error surface. Startup and every other store continue.
    pub fn check(root: &StateRoot) -> Result<Self, SavedDataCheckError> {
        let mut refusal_paths = Vec::new();
        let mut first_error = None;

        if matches!(root.database_file().try_exists(), Ok(false))
            && matches!(root.path().join("servers.json").try_exists(), Ok(false))
        {
            let worlds = root.path().join("worlds.json");
            match probe_readable_file(&worlds) {
                Ok(true) => refusal_paths.push(worlds),
                Ok(false) => {}
                Err(error) => remember_error(&mut first_error, error),
            }
        }

        if let Err(error) = probe_readable_file(&root.loadouts_file()) {
            remember_error(&mut first_error, error);
        }
        scan_hints(root.path(), &mut refusal_paths, &mut first_error);

        if let Some(error) = first_error {
            return Err(error);
        }

        refusal_paths.sort();
        refusal_paths.dedup();
        Ok(Self {
            refusal: (!refusal_paths.is_empty()).then_some(SavedDataRefusal {
                paths: refusal_paths,
            }),
        })
    }

    /// Add the legacy world file refused by the roster importer, if any.
    pub fn include_server_roster_error(&mut self, error: &ServerRosterError) {
        let ServerRosterError::UnsupportedSavedFormat { path } = error else {
            return;
        };
        let paths = self
            .refusal
            .take()
            .map_or_else(Vec::new, |refusal| refusal.paths);
        let mut paths = paths;
        paths.push(path.clone());
        paths.sort();
        paths.dedup();
        self.refusal = Some(SavedDataRefusal { paths });
    }

    /// The complete old-shape refusal, if the probe found one.
    pub fn refusal(&self) -> Option<&SavedDataRefusal> {
        self.refusal.as_ref()
    }

    /// Decline to move refused files. If none were refused, continue.
    pub fn keep(self) -> Result<(), SavedDataResolveError> {
        self.refusal
            .map_or(Ok(()), |refusal| refusal.resolve(SavedDataChoice::Keep))
    }

    /// Make the upgrade copy before moving any refused file aside.
    pub fn rename(self, root: &StateRoot, lease: &RootUse) -> Result<(), SavedDataResolveError> {
        let Some(refusal) = self.refusal else {
            return Ok(());
        };
        if let Err(source) = lease.ensure_pre_030_backup(root) {
            return Err(SavedDataResolveError::Backup { refusal, source });
        }
        refusal.resolve(SavedDataChoice::Rename)
    }
}

/// An I/O failure while probing saved data; it is not an old-format refusal.
#[derive(Debug, thiserror::Error)]
pub enum SavedDataCheckError {
    #[error("{path}: {source}", path = .path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path}: not a regular file", path = .path.display())]
    NotRegularFile { path: PathBuf },
    #[error("{path}: could not enumerate saved bank hints: {source}", path = .path.display())]
    ReadDir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

fn remember_error(first: &mut Option<SavedDataCheckError>, error: SavedDataCheckError) {
    if first.is_none() {
        *first = Some(error);
    }
}

fn probe_readable_file(path: &Path) -> Result<bool, SavedDataCheckError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(SavedDataCheckError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    if !file
        .metadata()
        .map_err(|source| SavedDataCheckError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .is_file()
    {
        return Err(SavedDataCheckError::NotRegularFile {
            path: path.to_path_buf(),
        });
    }
    Ok(true)
}

fn scan_hints(
    root: &Path,
    refusal_paths: &mut Vec<PathBuf>,
    first_error: &mut Option<SavedDataCheckError>,
) {
    let hints_root = root.join("bank-hints");
    let profiles = match fs::read_dir(&hints_root) {
        Ok(profiles) => profiles,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(source) => {
            remember_error(
                first_error,
                SavedDataCheckError::ReadDir {
                    path: hints_root,
                    source,
                },
            );
            return;
        }
    };

    for profile in profiles {
        let profile = match profile {
            Ok(profile) => profile,
            Err(source) => {
                remember_error(
                    first_error,
                    SavedDataCheckError::ReadDir {
                        path: hints_root.clone(),
                        source,
                    },
                );
                continue;
            }
        };
        let profile_path = profile.path();
        match profile.file_type() {
            Ok(kind) if kind.is_dir() => {}
            Ok(_) => continue,
            Err(source) => {
                remember_error(
                    first_error,
                    SavedDataCheckError::Io {
                        path: profile_path,
                        source,
                    },
                );
                continue;
            }
        }

        let accounts = match fs::read_dir(&profile_path) {
            Ok(accounts) => accounts,
            Err(source) => {
                remember_error(
                    first_error,
                    SavedDataCheckError::ReadDir {
                        path: profile_path,
                        source,
                    },
                );
                continue;
            }
        };
        for account in accounts {
            let account = match account {
                Ok(account) => account,
                Err(source) => {
                    remember_error(
                        first_error,
                        SavedDataCheckError::ReadDir {
                            path: profile_path.clone(),
                            source,
                        },
                    );
                    continue;
                }
            };
            let path = account.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            match account.file_type() {
                Ok(kind) if kind.is_file() => {}
                Ok(_) => continue,
                Err(source) => {
                    remember_error(first_error, SavedDataCheckError::Io { path, source });
                    continue;
                }
            }
            // This preflight can run before the upgrade copy. Do not use
            // read_private_file here: it can tighten legacy permissions.
            let bytes = check_private_path(&path, PrivateKind::File)
                .and_then(|()| read_regular_file(&path, MAX_HINT_BYTES));
            match bytes {
                Ok(bytes) => {
                    if hint_has_pre_0_2_8_shape(&bytes) {
                        refusal_paths.push(path);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(source) => {
                    remember_error(first_error, SavedDataCheckError::Io { path, source })
                }
            }
        }
    }
}

/// The frontend kept the old files, or backup or Rename failed.
#[derive(Debug, thiserror::Error)]
pub enum SavedDataResolveError {
    #[error("{0}")]
    Declined(SavedDataRefusal),
    #[error("{source}")]
    Backup {
        refusal: SavedDataRefusal,
        #[source]
        source: io::Error,
    },
    #[error("could not move {path} aside: {source}", path = .path.display())]
    Move {
        refusal: SavedDataRefusal,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl SavedDataResolveError {
    /// The complete refusal set associated with this result.
    pub fn refusal(&self) -> &SavedDataRefusal {
        match self {
            Self::Declined(refusal) => refusal,
            Self::Backup { refusal, .. } | Self::Move { refusal, .. } => refusal,
        }
    }
}

fn move_aside(path: &Path) -> io::Result<PathBuf> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "saved-data path has no file name",
        )
    })?;
    let mut base_name = file_name.to_os_string();
    base_name.push(".pre-0.2.8");
    let mut candidate = parent.join(&base_name);
    let mut suffix = 1_u64;

    loop {
        match fs::hard_link(path, &candidate) {
            Ok(()) => {
                if let Err(error) = fs::remove_file(path) {
                    let _ = fs::remove_file(&candidate);
                    return Err(error);
                }
                api::host_log!(
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Info,
                    "saved data moved aside from {} to {}",
                    path.display(),
                    candidate.display()
                );
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let mut name = base_name.clone();
                name.push(format!(".{suffix}"));
                candidate = parent.join(name);
                suffix = suffix.checked_add(1).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "no saved-data backup name remains",
                    )
                })?;
            }
            Err(error) => return Err(error),
        }
    }
}
