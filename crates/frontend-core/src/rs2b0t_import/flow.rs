//! The shared front-end flow, part one: the file path and the preview.

use std::path::PathBuf;

use crate::scripts::Scripts;
use crate::session::OperatorSession;

use super::parse::{ImportError, ImportFailure};
use super::preview::{plan_import, ConflictPolicy, ImportChoices, ImportPlan};
use super::read::read_profile_file;
use super::redact::shown;

#[cfg(feature = "js")]
/// Where the import flow is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Waiting for a file path.
    Path,
    /// A preview is shown; nothing is written until Confirm.
    Preview,
    /// Confirmed: the writes are being saved, then the report shows.
    Report,
}

#[cfg(feature = "js")]
/// The import flow the panel window and the TUI overlay render: a file path,
/// then a preview with the existing-profile choice, then Confirm, then the
/// report with the offer to delete the export file.
pub struct ProfileImport {
    pub(crate) path: String,
    pub(crate) error: Option<String>,
    pub(crate) file: Option<(PathBuf, super::parse::ExportFile)>,
    pub(crate) choices: ImportChoices,
    pub(crate) plan: Option<ImportPlan>,
    pub(crate) run: Option<(PathBuf, super::run::ImportRun)>,
    pub(crate) writes: Vec<super::run::ImportWrite>,
    pub(crate) staged_account: Option<usize>,
    pub(crate) delete_asked: bool,
    pub(crate) deleted: Option<PathBuf>,
}

#[cfg(feature = "js")]
impl Default for ProfileImport {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "js")]
impl ProfileImport {
    pub fn new() -> Self {
        Self {
            path: String::new(),
            error: None,
            file: None,
            choices: ImportChoices::default(),
            plan: None,
            run: None,
            writes: Vec::new(),
            staged_account: None,
            delete_asked: false,
            deleted: None,
        }
    }

    pub fn stage(&self) -> Stage {
        if self.run.is_some() {
            Stage::Report
        } else if self.plan.is_some() {
            Stage::Preview
        } else {
            Stage::Path
        }
    }

    /// The file path being typed.
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn path_mut(&mut self) -> &mut String {
        &mut self.path
    }

    /// The last refusal (unreadable file, wrong kind, locked vault, …).
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Keep `message` as the refusal, redacted like every shown line.
    pub(crate) fn refuse(&mut self, message: String) {
        self.error = Some(shown(message));
    }

    pub fn policy(&self) -> ConflictPolicy {
        self.choices.policy
    }

    /// Whether accounts the 289 client cannot log in with are imported too.
    pub fn include_unusable(&self) -> bool {
        self.choices.include_unusable
    }

    pub fn plan(&self) -> Option<&ImportPlan> {
        self.plan.as_ref()
    }

    /// Read and map the file at the typed path. Writes nothing.
    pub(crate) fn preview<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        scripts: &Scripts,
    ) -> Result<(), ImportError> {
        self.error = None;
        self.plan = None;
        self.file = None;
        self.run = None;
        self.writes.clear();
        self.staged_account = None;
        self.deleted = None;
        self.delete_asked = false;
        let path = PathBuf::from(self.path.trim());
        if path.as_os_str().is_empty() {
            let error: ImportError = ImportFailure::EmptyPath.into();
            self.refuse(error.to_string());
            return Err(error);
        }
        let Some(vault) = core.vault() else {
            let error: ImportError = ImportFailure::VaultLocked.into();
            self.refuse(error.to_string());
            return Err(error);
        };
        match read_profile_file(&path) {
            Ok(file) => {
                self.plan = Some(plan_import(
                    &file,
                    vault,
                    core.fresh_uid(),
                    scripts.library(),
                    self.choices,
                ));
                self.file = Some((path, file));
                Ok(())
            }
            Err(error) => {
                self.refuse(error.to_string());
                Err(error)
            }
        }
    }

    /// Choose what happens to existing profiles; the preview follows.
    pub(crate) fn set_policy<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        scripts: &Scripts,
        policy: ConflictPolicy,
    ) {
        self.choices.policy = policy;
        self.replan(core, scripts);
    }

    /// Choose whether accounts the 289 client cannot log in with are
    /// imported anyway; the preview follows.
    pub(crate) fn set_include_unusable<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        scripts: &Scripts,
        include: bool,
    ) {
        self.choices.include_unusable = include;
        self.replan(core, scripts);
    }

    fn replan<Io>(&mut self, core: &OperatorSession<Io>, scripts: &Scripts) {
        if let (Some((_, file)), Some(vault)) = (self.file.as_ref(), core.vault()) {
            self.plan = Some(plan_import(
                file,
                vault,
                core.fresh_uid(),
                scripts.library(),
                self.choices,
            ));
        }
    }

    /// The preview text.
    pub fn preview_lines(&self) -> Vec<String> {
        self.plan
            .as_ref()
            .map(ImportPlan::lines)
            .unwrap_or_default()
    }
}
