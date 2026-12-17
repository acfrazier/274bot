//! The shared front-end flow, part two: confirmation, the report, and the
//! optional deletion of the export file.

use crate::command::{AccountCommand, ProfileCommand};
use std::path::Path;

use api::host_log;
use api::hostlog::{Category, Level};

use crate::command::OperatorCommand;
use crate::operations::OperationId;
use crate::scripts::Scripts;
use crate::session::OperatorSession;
use crate::session::{ArmMirror, StagedProfileWrite};

use super::flow::ProfileImport;
use super::parse::{ImportError, ImportFailure};
use super::preview::{plan_import, AccountStatus, ImportPlan};
use super::run::{change_summary, delete_export_file, ImportRun, ImportWrite, RunEntry};
use super::skipped::Skipped;
use super::{StagedImportAccount, LABEL, PLAINTEXT_WARNING};

impl ProfileImport {
    /// Replan against the current vault and stage the report and account
    /// writes. The front end submits one CreateProfile or SaveProfile row
    /// for each item from [`Self::planned_writes`].
    pub fn prepare_confirmation<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        scripts: &Scripts,
    ) -> Result<(), ImportError> {
        if self.run.is_some() || self.staged_account.is_some() {
            let error: ImportError = ImportFailure::NoPreview.into();
            self.refuse(error.to_string());
            return Err(error);
        }
        let Some(vault) = core.vault() else {
            let error: ImportError = ImportFailure::VaultLocked.into();
            self.refuse(error.to_string());
            return Err(error);
        };
        let Some((path, file)) = self.file.take() else {
            let error: ImportError = ImportFailure::NoPreview.into();
            self.refuse(error.to_string());
            return Err(error);
        };
        let plan = plan_import(
            &file,
            vault,
            core.fresh_uid(),
            scripts.library(),
            self.choices,
        );
        drop(file);

        self.start_run(path, plan);
        Ok(())
    }

    pub(crate) fn start_run(&mut self, path: std::path::PathBuf, plan: ImportPlan) {
        let mut entries = Vec::with_capacity(plan.accounts.len());
        let mut skipped: Vec<(String, Skipped)> = Vec::new();
        let mut writes = Vec::new();
        for (index, account) in plan.accounts.into_iter().enumerate() {
            let details = account.detail_lines();
            let username = account.username;
            let status = account.status;
            let profile = account.row;
            for skip in account.skipped {
                skipped.push((username.clone(), skip));
            }
            let entry = RunEntry {
                username: username.clone(),
                status,
                op: None,
                refused: None,
                details,
            };
            if let Some(profile) = profile {
                let summary = change_summary(account.old.as_ref(), &profile);
                let command = if status == AccountStatus::New {
                    OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::CreateProfile))
                } else {
                    OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SaveProfile))
                };
                writes.push(ImportWrite {
                    index,
                    username,
                    command,
                    profile: Some(profile),
                    summary,
                });
            }
            entries.push(entry);
        }
        skipped.extend(
            plan.file_skipped
                .into_iter()
                .map(|skip| ("file".to_owned(), skip)),
        );
        self.plan = None;
        self.writes = writes;
        self.staged_account = None;
        self.run = Some((
            path,
            ImportRun {
                seen: (0..entries.len())
                    .map(|_| std::cell::OnceCell::new())
                    .collect(),
                entries,
                skipped,
            },
        ));
    }

    /// Planned account writes in file order: account index, profile name,
    /// and the matching writer command.
    pub fn planned_writes(&self) -> impl Iterator<Item = (usize, &str, OperatorCommand)> + '_ {
        self.writes
            .iter()
            .filter(|write| write.profile.is_some())
            .map(|write| (write.index, write.username.as_str(), write.command))
    }

    /// Stage a planned new account for `CreateProfile`.
    pub fn stage_create_account(&mut self, index: usize) -> Result<(), ImportError> {
        self.stage_account_for(
            index,
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::CreateProfile)),
        )
    }

    /// Stage a planned existing account for `SaveProfile`.
    pub fn stage_save_account(&mut self, index: usize) -> Result<(), ImportError> {
        self.stage_account_for(
            index,
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SaveProfile)),
        )
    }

    pub(crate) fn stage_account_for(
        &mut self,
        index: usize,
        command: OperatorCommand,
    ) -> Result<(), ImportError> {
        if self.staged_account.is_some() {
            return Err(ImportFailure::AccountAlreadyStaged.into());
        }
        let Some(expected) = self
            .writes
            .iter()
            .find(|write| write.index == index && write.profile.is_some())
            .map(|write| write.command)
        else {
            return Err(ImportFailure::AccountNotPending { index }.into());
        };
        if expected != command {
            return Err(ImportFailure::WrongWriter {
                index,
                expected,
                actual: command,
            }
            .into());
        }
        self.staged_account = Some(index);
        Ok(())
    }

    /// Clear a staged input after its submit did not dispatch it.
    pub fn cancel_staged_account(&mut self, index: usize) {
        if self.staged_account == Some(index) {
            self.staged_account = None;
            self.record_write_result(
                index,
                Err(&ImportFailure::AccountNotSubmitted { index }.to_string()),
            );
        }
    }

    /// Take the staged imported account for its writer row.
    pub(crate) fn take_staged_account(
        &mut self,
        command: OperatorCommand,
    ) -> Result<Option<StagedImportAccount>, ImportError> {
        let Some(index) = self.staged_account.take() else {
            return Ok(None);
        };
        let Some(write) = self.writes.iter_mut().find(|write| write.index == index) else {
            return Err(ImportFailure::AccountNotPending { index }.into());
        };
        if write.command != command {
            let error = ImportFailure::WrongWriter {
                index,
                expected: write.command,
                actual: command,
            };
            self.record_write_result(index, Err(&error.to_string()));
            return Err(error.into());
        }
        let Some(profile) = write.profile.take() else {
            return Err(ImportFailure::AccountNotPending { index }.into());
        };
        Ok(Some(StagedImportAccount {
            index,
            username: write.username.clone(),
            write: StagedProfileWrite::new(
                profile,
                None,
                command
                    == OperatorCommand::Profile(ProfileCommand::Account(
                        AccountCommand::CreateProfile,
                    )),
                ArmMirror::remember(None),
                LABEL,
            ),
        }))
    }

    /// Save this writer's result in the import report.
    pub(crate) fn record_write_result(&mut self, index: usize, result: Result<OperationId, &str>) {
        let Some((_, run)) = self.run.as_mut() else {
            return;
        };
        let Some(entry) = run.entries.get_mut(index) else {
            return;
        };
        match result {
            Ok(op) => {
                entry.op = Some(op);
                if let Some(write) = self.writes.iter().find(|write| write.index == index) {
                    let action = if write.command
                        == OperatorCommand::Profile(ProfileCommand::Account(
                            AccountCommand::CreateProfile,
                        )) {
                        "create"
                    } else {
                        "overwrite"
                    };
                    host_log!(
                        Category::Lifecycle,
                        Level::Info,
                        slot = &write.username,
                        "{LABEL}: {action} profile {} op#{}: {}",
                        write.username,
                        op.0,
                        write.summary
                    );
                }
            }
            Err(reason) => entry.refused = Some(reason.to_owned()),
        }
    }

    /// Back to the path field, dropping the parsed file and its passwords.
    pub(crate) fn back(&mut self) {
        self.file = None;
        self.plan = None;
        self.error = None;
    }

    /// The report text (while writes settle and after).
    pub fn report_lines<Io>(&self, core: &OperatorSession<Io>) -> Vec<String> {
        let Some((path, run)) = self.run.as_ref() else {
            return Vec::new();
        };
        let mut out = run.lines(core);
        match &self.deleted {
            Some(deleted) => out.push(format!("Deleted {}.", deleted.display())),
            None => {
                out.push(PLAINTEXT_WARNING.into());
                if run.succeeded(core) && path.exists() {
                    out.push(format!("You can delete {} now.", path.display()));
                }
            }
        }
        out
    }

    /// Whether a confirmed import's writes have all settled.
    pub fn settled<Io>(&self, core: &OperatorSession<Io>) -> bool {
        self.run.as_ref().is_some_and(|(_, run)| run.settled(core))
    }

    /// Whether a confirmed import's writes are still being saved.
    pub fn writing<Io>(&self, core: &OperatorSession<Io>) -> bool {
        self.run.as_ref().is_some_and(|(_, run)| !run.settled(core))
    }

    /// Whether the flow holds nothing: no run, no parsed file (so no
    /// password) and no refusal. A front end resets a flow it stopped
    /// showing.
    pub fn is_fresh(&self) -> bool {
        self.run.is_none() && self.file.is_none() && self.error.is_none()
    }

    /// Whether the report may offer to delete the export file: every
    /// account the import chose to write is confirmed durable with the
    /// import's own data, and the file is still there.
    pub fn can_delete<Io>(&self, core: &OperatorSession<Io>) -> bool {
        self.deleted.is_none()
            && self
                .run
                .as_ref()
                .is_some_and(|(path, run)| run.succeeded(core) && path.is_file())
    }

    /// Ask to delete the export file; [`Self::confirm_delete`] deletes it.
    pub(crate) fn ask_delete(&mut self) {
        self.delete_asked = true;
    }

    pub fn delete_asked(&self) -> bool {
        self.delete_asked
    }

    pub(crate) fn cancel_delete(&mut self) {
        self.delete_asked = false;
    }

    /// The export file the report offers to delete.
    pub fn export_path(&self) -> Option<&Path> {
        self.run.as_ref().map(|(path, _)| path.as_path())
    }

    /// Delete the export file after the operator confirmed.
    pub(crate) fn confirm_delete<Io>(
        &mut self,
        core: &OperatorSession<Io>,
    ) -> Result<(), ImportError> {
        if !std::mem::take(&mut self.delete_asked) {
            let error: ImportError = ImportFailure::DeleteNotConfirmed.into();
            self.refuse(error.to_string());
            return Err(error);
        }
        if !self.can_delete(core) {
            let error: ImportError = ImportFailure::DeleteUnavailable.into();
            self.refuse(error.to_string());
            return Err(error);
        }
        let Some((path, _)) = self.run.as_ref() else {
            let error: ImportError = ImportFailure::DeleteUnavailable.into();
            self.refuse(error.to_string());
            return Err(error);
        };
        if let Err(error) = delete_export_file(path) {
            self.refuse(error.to_string());
            return Err(error);
        }
        self.deleted = Some(path.clone());
        Ok(())
    }
}
