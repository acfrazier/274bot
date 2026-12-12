//! Reading a Luau file off disk and submitting its parse as bounded
//! preparation work the library polls.

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use api::identity::Scope;
use script::preparation::{PreparationError, PreparationInput, PreparationKind, PreparedTask};

use super::builtin::BuiltinLuau;
use super::card::LuauCard;
use super::failure::LuauLoadFailure;

pub(in crate::scripts) struct LuauFile {
    path: PathBuf,
    source: Cow<'static, str>,
    manifest: script_luau::LuauManifest,
    builtin: bool,
}

impl LuauFile {
    pub(in crate::scripts) fn read(path: &Path) -> Result<Self, LuauLoadFailure> {
        Self::read_inner(path)
    }

    /// A shipped script, read through the same manifest reader as a file.
    pub(in crate::scripts) fn builtin(
        entry: &'static BuiltinLuau,
    ) -> Result<Self, LuauLoadFailure> {
        let path = Path::new(entry.id);
        let manifest = script_luau::read_manifest(entry.source)
            .map_err(|error| LuauLoadFailure::manifest(path, error))?;
        Ok(Self {
            path: path.to_path_buf(),
            source: Cow::Borrowed(entry.source),
            manifest,
            builtin: true,
        })
    }

    fn read_inner(path: &Path) -> Result<Self, LuauLoadFailure> {
        let canonical = path
            .canonicalize()
            .map_err(|error| LuauLoadFailure::read(path, error))?;
        let metadata =
            fs::metadata(&canonical).map_err(|error| LuauLoadFailure::read(&canonical, error))?;
        if metadata.len() > script_luau::manifest::SOURCE_LIMIT_BYTES as u64 {
            return Err(LuauLoadFailure::too_large(&canonical, metadata.len()));
        }

        let bytes =
            fs::read(&canonical).map_err(|error| LuauLoadFailure::read(&canonical, error))?;
        if bytes.len() > script_luau::manifest::SOURCE_LIMIT_BYTES {
            return Err(LuauLoadFailure::too_large(&canonical, bytes.len() as u64));
        }
        let source =
            String::from_utf8(bytes).map_err(|error| LuauLoadFailure::read(&canonical, error))?;
        let manifest = script_luau::read_manifest(&source)
            .map_err(|error| LuauLoadFailure::manifest(&canonical, error))?;
        Ok(Self {
            path: canonical,
            source: Cow::Owned(source),
            manifest,
            builtin: false,
        })
    }

    pub(in crate::scripts) fn card(&self) -> LuauCard {
        let manifest = self.manifest.manifest().clone();
        if self.builtin {
            return LuauCard::builtin(&self.path.to_string_lossy(), manifest);
        }
        let name = self
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .unwrap_or("Luau script")
            .to_owned();
        LuauCard::file(self.path.to_string_lossy().into_owned(), name, manifest)
    }

    pub(in crate::scripts) fn erased_source(&self) -> String {
        self.manifest.erased_source(&self.source)
    }
}

pub(super) struct PreparedLuauFile {
    pub(super) card: LuauCard,
    pub(super) source: String,
}

/// The exact task owns its result. Dropping it on disable or cancellation
/// prevents an old completion from being consumed by a later enable.
pub(super) struct FilePreparation {
    pub(super) path: Arc<PathBuf>,
    /// The shipped script to prepare instead of reading `path`.
    pub(super) builtin: Option<&'static BuiltinLuau>,
    pub(super) for_start: bool,
    pub(super) task: Option<PreparedTask<Result<PreparedLuauFile, LuauLoadFailure>>>,
}

impl FilePreparation {
    pub(super) fn submit(&mut self) -> Result<(), LuauLoadFailure> {
        if self.task.is_some() {
            return Ok(());
        }
        let input_bytes = self
            .path
            .as_os_str()
            .len()
            .checked_add(128)
            .ok_or_else(|| LuauLoadFailure::read(&self.path, "preparation input is too large"))?;
        let limit = script_luau::manifest::SOURCE_LIMIT_BYTES;
        let input = PreparationInput::new(1, input_bytes, 256 * limit, 64 * limit)
            .map_err(|error| LuauLoadFailure::read(&self.path, error))?;
        let path = Arc::clone(&self.path);
        let builtin = self.builtin;
        let for_start = self.for_start;
        match script::preparation::submit(PreparationKind::Card, Scope::Process, input, move |_| {
            let file = match builtin {
                Some(entry) => LuauFile::builtin(entry)?,
                None => LuauFile::read_inner(&path)?,
            };
            let prepared = PreparedLuauFile {
                card: file.card(),
                source: if for_start {
                    file.erased_source()
                } else {
                    String::new()
                },
            };
            Ok(prepared)
        }) {
            Ok(task) => self.task = Some(task),
            Err(PreparationError::Refused(api::work::SubmissionRefusal::Full)) => {}
            Err(error) => return Err(LuauLoadFailure::read(&self.path, error)),
        }
        Ok(())
    }

    pub(super) fn poll(&mut self) -> Option<Result<PreparedLuauFile, LuauLoadFailure>> {
        if self.task.is_none() {
            return self.submit().err().map(Err);
        }
        if !self.task.as_ref().is_some_and(PreparedTask::is_finished) {
            return None;
        }
        Some(
            self.task
                .take()
                .expect("finished Luau task")
                .join()
                .map_err(|error| LuauLoadFailure::read(&self.path, error))
                .and_then(std::convert::identity),
        )
    }
}
