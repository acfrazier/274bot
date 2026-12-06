#[cfg(any(feature = "js", feature = "luau"))]
use std::path::PathBuf;

use serde_json::Value;

use crate::command::Subject;

use super::{
    ControlActivation, PaintAction, PaintInput, ParameterEditKey, ScriptChoice, Scripts,
    SettingView, StagedParameterValidation, StagedSetting,
};

use api::identity::RequestId;

#[derive(Debug, Clone)]
pub(super) struct PendingStartCommand {
    pub(super) request: RequestId,
    pub(super) subject: Subject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingApplicationWait {
    #[cfg(feature = "js")]
    CatalogFill,
    #[cfg(feature = "js")]
    CatalogImport,
    #[cfg(feature = "js")]
    Reload,
    RestartSettings,
}

#[derive(Debug)]
pub(super) struct PendingApplicationCommand {
    pub(super) request: RequestId,
    pub(super) wait: PendingApplicationWait,
}

impl Scripts {
    /// The shared Browse selection.
    pub fn browse_selection(&self) -> Option<&ScriptChoice> {
        self.browse_selection.as_ref()
    }

    /// Stage the Start-cancellation tally reason for the next command row.
    pub fn stage_cancel_queued(&mut self, reason: &'static str) {
        self.staged_cancel_reason = Some(reason);
    }

    pub(crate) fn take_staged_cancel_reason(&mut self) -> Option<&'static str> {
        self.staged_cancel_reason.take()
    }

    /// Stage a Browse card for the next `PickBrowseCard` command.
    pub fn stage_browse_pick(&mut self, selection: ScriptChoice) {
        self.staged_browse_pick = Some(Some(selection));
    }

    /// Stage clearing the shared Browse card for the next `PickBrowseCard` command.
    pub fn stage_browse_pick_clear(&mut self) {
        self.staged_browse_pick = Some(None);
    }

    pub(crate) fn take_staged_browse_pick(&mut self) -> Option<Option<ScriptChoice>> {
        self.staged_browse_pick.take()
    }

    pub(crate) fn pick_browse_card(&mut self, selection: Option<ScriptChoice>) {
        self.browse_selection = selection;
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// Stage a local script path for `LoadScriptFile`.
    pub fn stage_load_file(&mut self, path: PathBuf) {
        self.staged_file_path = Some(path);
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn take_staged_file_path(&mut self) -> Option<PathBuf> {
        self.staged_file_path.take()
    }

    /// Stage one script paint answer.
    pub fn stage_paint_input(&mut self, input: PaintInput) {
        self.staged_paint_input = Some(input);
    }

    pub(crate) fn take_staged_paint_input(&mut self) -> Option<PaintInput> {
        self.staged_paint_input.take()
    }

    /// The staged host-control activation, if the staged paint input is one.
    pub(crate) fn staged_paint_control(&self) -> Option<ControlActivation> {
        match self.staged_paint_input {
            Some(PaintInput(PaintAction::Control(activation))) => Some(activation),
            _ => None,
        }
    }

    /// Replace the staged host-control activation with its refusal, which
    /// the `ScriptPaintInput` row then reports.
    pub(crate) fn refuse_staged_paint_control(&mut self, reason: &'static str) {
        self.staged_paint_input = Some(PaintInput(PaintAction::Refused(reason)));
    }

    /// Stage one typed parameter value for a profile or legacy settings save.
    pub fn stage_setting(
        &mut self,
        profile: Option<&str>,
        selection: &ScriptChoice,
        field: &str,
        value: Value,
    ) {
        self.staged_setting = Some(StagedSetting {
            profile: profile.map(str::to_owned),
            selection: selection.duplicate(),
            field: field.to_owned(),
            value,
        });
    }

    pub(crate) fn take_staged_setting(&mut self) -> Option<StagedSetting> {
        self.staged_setting.take()
    }

    /// Stage the schema needed to validate the parameter editor's current
    /// text when `EditParameterText` is submitted.
    pub fn stage_parameter_validation(
        &mut self,
        key: ParameterEditKey,
        selection: &ScriptChoice,
        baseline_text: &str,
        baseline_value: Option<Value>,
        definition: SettingView<'_>,
        options: &[String],
    ) {
        self.staged_parameter_validation = Some(StagedParameterValidation {
            key,
            selection: selection.duplicate(),
            field: definition.id().to_owned(),
            baseline_text: baseline_text.to_owned(),
            baseline_value,
            definition: definition.def().clone(),
            options: options.to_vec(),
        });
    }

    pub(crate) fn take_staged_parameter_validation(&mut self) -> Option<StagedParameterValidation> {
        self.staged_parameter_validation.take()
    }
}
