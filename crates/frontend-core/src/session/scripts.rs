//! Script rows of the command seam: Start, the script coordinator's
//! catalogue, parameter, reload and settings rows, and paint input.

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
            // The coordinator's catalogue rows.
            Self::PickBrowseCard
            | Self::PrepareScriptCard
            | Self::LoadScriptFile
            | Self::ImportCatalog
            | Self::TranspileAll
            | Self::DeferCatalogImport => self.catalog_command(),
            // The settings, parameter and reload rows.
            Self::SaveOperatorSettings
            | Self::EditParameterText
            | Self::DiscardParameterText
            | Self::CancelSettingsSync
            | Self::RestartForSettings
            | Self::DeferSettingsRestart
            | Self::Reload
            | Self::ConfirmReload
            | Self::CancelReload => self.settings_command(),
            // A member's own rows: its Start, its card and its paint.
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
            Self::PickBrowseCard => OperatorCommand::PickBrowseCard,
            Self::PrepareScriptCard => OperatorCommand::PrepareScriptCard,
            Self::LoadScriptFile => OperatorCommand::LoadScriptFile,
            Self::ImportCatalog => OperatorCommand::ImportCatalog,
            Self::TranspileAll => OperatorCommand::TranspileAll,
            Self::DeferCatalogImport => OperatorCommand::DeferCatalogImport,
            // `command` only reaches this with a catalogue row.
            _ => unreachable!("a catalogue row maps to a catalogue command"),
        }
    }

    /// The command a settings, parameter or reload row dispatches as.
    fn settings_command(self) -> OperatorCommand {
        match self {
            Self::SaveOperatorSettings => OperatorCommand::SaveOperatorScriptSettings,
            Self::EditParameterText => OperatorCommand::EditParameterText,
            Self::DiscardParameterText => OperatorCommand::DiscardParameterText,
            Self::CancelSettingsSync => OperatorCommand::CancelSettingsSync,
            Self::RestartForSettings => OperatorCommand::RestartForSettings,
            Self::DeferSettingsRestart => OperatorCommand::DeferSettingsRestart,
            Self::Reload => OperatorCommand::ReloadScripts,
            Self::ConfirmReload => OperatorCommand::ConfirmReload,
            Self::CancelReload => OperatorCommand::CancelReload,
            // `command` only reaches this with a settings row.
            _ => unreachable!("a settings row maps to a settings command"),
        }
    }

    /// The command a member's own row dispatches as.
    fn member_command(self) -> OperatorCommand {
        match self {
            Self::Start => OperatorCommand::StartScript,
            Self::CancelQueuedStart => OperatorCommand::CancelQueuedStart,
            Self::SelectScriptCard => OperatorCommand::SelectScriptCard,
            Self::Assign => OperatorCommand::AssignScript,
            Self::AssignAndRestart => OperatorCommand::AssignAndRestart,
            Self::SaveSettings(kind) => OperatorCommand::SaveScriptSettings(kind),
            Self::ApplySettingsToMarked(kind) => OperatorCommand::ApplySettingsToMarked(kind),
            Self::PaintInput => OperatorCommand::ScriptPaintInput,
            // `command` only reaches this with a member row.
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
