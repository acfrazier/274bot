//! Script rows of the command seam: Start, the script coordinator's
//! catalogue, parameter, reload and settings rows, and paint input.

use crate::command::{CatalogCommand, ParametersCommand, RunCommand, ScriptsCommand};
use std::path::PathBuf;

use api::identity::RequestId;

use super::commands::{Applied, Submitted, Targets};
#[cfg(feature = "js")]
use crate::command::FailureKind;
use crate::command::{CardKind, OperatorCommand, Rejection, SkipReason, Subject, SubjectKind};
#[cfg(feature = "js")]
use crate::scripts::CatalogActionKind;
use crate::scripts::{
    AssignmentCommandResult, PaintAction, ParameterCommit, ParameterEditKey,
    PendingApplicationWait, ScriptChoice, Scripts, StagedSetting, SyncCommandInput,
};
use crate::selection::MarkedSelection;
use crate::surface::SlotSurface;
use crate::OperatorSession;

/// One script row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptRow {
    Start,
    CancelQueuedStart,
    PickBrowseCard,
    SelectScriptCard,
    PrepareScriptCard,
    Assign,
    AssignAndRestart,
    SaveSettings(CardKind),
    SaveOperatorSettings,
    EditParameterText,
    DiscardParameterText,
    ApplySettingsToMarked(CardKind),
    CancelSettingsSync,
    RestartForSettings,
    DeferSettingsRestart,
    LoadScriptFile,
    Reload,
    ConfirmReload,
    CancelReload,
    ImportCatalog,
    TranspileAll,
    DeferCatalogImport,
    PaintInput,
}

impl ScriptRow {
    /// The command this row dispatches as, by the domain that owns it.
    fn command(self) -> OperatorCommand {
        match self {
            Self::PickBrowseCard
            | Self::PrepareScriptCard
            | Self::LoadScriptFile
            | Self::ImportCatalog
            | Self::TranspileAll
            | Self::DeferCatalogImport => self.catalog_command(),
            Self::SaveOperatorSettings
            | Self::EditParameterText
            | Self::DiscardParameterText
            | Self::CancelSettingsSync
            | Self::RestartForSettings
            | Self::DeferSettingsRestart
            | Self::Reload
            | Self::ConfirmReload
            | Self::CancelReload => self.settings_command(),
            Self::Start
            | Self::CancelQueuedStart
            | Self::SelectScriptCard
            | Self::Assign
            | Self::AssignAndRestart
            | Self::SaveSettings(_)
            | Self::ApplySettingsToMarked(_)
            | Self::PaintInput => self.member_command(),
        }
    }

    /// The command a catalogue row dispatches as.
    fn catalog_command(self) -> OperatorCommand {
        match self {
            Self::PickBrowseCard => {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PickBrowseCard))
            }
            Self::PrepareScriptCard => {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PrepareScriptCard))
            }
            Self::LoadScriptFile => {
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::LoadScriptFile))
            }
            Self::ImportCatalog => {
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ImportCatalog))
            }
            Self::TranspileAll => {
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::TranspileAll))
            }
            Self::DeferCatalogImport => OperatorCommand::Scripts(ScriptsCommand::Catalog(
                CatalogCommand::DeferCatalogImport,
            )),
            _ => unreachable!("a catalogue row maps to a catalogue command"),
        }
    }

    /// The command a settings, parameter or reload row dispatches as.
    fn settings_command(self) -> OperatorCommand {
        match self {
            Self::SaveOperatorSettings => OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::SaveOperatorScriptSettings,
            )),
            Self::EditParameterText => OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::EditParameterText,
            )),
            Self::DiscardParameterText => OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::DiscardParameterText,
            )),
            Self::CancelSettingsSync => OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::CancelSettingsSync,
            )),
            Self::RestartForSettings => OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::RestartForSettings,
            )),
            Self::DeferSettingsRestart => OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::DeferSettingsRestart,
            )),
            Self::Reload => {
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ReloadScripts))
            }
            Self::ConfirmReload => {
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ConfirmReload))
            }
            Self::CancelReload => {
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::CancelReload))
            }
            _ => unreachable!("a settings row maps to a settings command"),
        }
    }

    /// The command a member's own row dispatches as.
    fn member_command(self) -> OperatorCommand {
        match self {
            Self::Start => OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StartScript)),
            Self::CancelQueuedStart => {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::CancelQueuedStart))
            }
            Self::SelectScriptCard => {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::SelectScriptCard))
            }
            Self::Assign => OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::AssignScript)),
            Self::AssignAndRestart => {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::AssignAndRestart))
            }
            Self::SaveSettings(kind) => OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::SaveScriptSettings(kind),
            )),
            Self::ApplySettingsToMarked(kind) => OperatorCommand::Scripts(
                ScriptsCommand::Parameters(ParametersCommand::ApplySettingsToMarked(kind)),
            ),
            Self::PaintInput => {
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ScriptPaintInput))
            }
            _ => unreachable!("a member row maps to a member command"),
        }
    }
}

mod application;
mod bulk;
mod rows;
mod settings_sync;
mod start_group;

pub(super) use bulk::skip_label;

impl<Io> OperatorSession<Io> {
    pub(super) fn script_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: ScriptRow,
        targets: Targets<'_>,
        request: RequestId,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let command = row.command();
        if command.subject() == SubjectKind::Application {
            self.script_application_row(row, request, command, surface, submitted);
            return;
        }
        self.script_member_row(row, targets, request, command, surface, submitted);
    }
}
