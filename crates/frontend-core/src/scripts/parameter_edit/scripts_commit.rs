#[cfg(any(feature = "js", feature = "luau"))]
use crate::command::{CommandFailure, Completion, FailureKind, Subject};
use crate::operations::OperationId;
#[cfg(any(feature = "js", feature = "luau"))]
use crate::scripts::CardRuntime;
#[cfg(any(feature = "js", feature = "luau"))]
use crate::scripts::CardSource;
#[cfg(any(feature = "js", feature = "luau"))]
use crate::scripts::SettingRef;
use crate::scripts::{CompiledCardId, ScriptChoice, Scripts};
use crate::session::OperatorSession;
#[cfg(any(feature = "js", feature = "luau"))]
use api::identity::{RequestId, Settlement};
use serde_json::Value;

#[cfg(any(feature = "js", feature = "luau"))]
use super::edit::OperatorSave;
use super::edit::{setting_labels_for_selection, ParameterCommit, ParameterEdit};
use super::key::{edit_mut_or_insert, ParameterEditKey};

enum ParameterSave {
    Profile(OperationId),
    #[cfg(any(feature = "js", feature = "luau"))]
    Operator(host_play::local_state::OperatorScriptSettingsEdit),
}

impl Scripts {
    pub(crate) fn commit_parameter_value<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        key: &ParameterEditKey,
        selection: &ScriptChoice,
        field: &str,
        value: Value,
        current: Option<Value>,
    ) -> Result<ParameterCommit, String> {
        let selection = selection.as_script();
        if let Some(result) = self.early_commit_result(key, &value, &current) {
            return result;
        }
        let raw = script::format_setting_value(&value);
        let baseline_text = current
            .as_ref()
            .map(script::format_setting_value)
            .unwrap_or_default();
        let labels = self.resolve_labels(key, selection, field);
        self.record_parameter_edit(key, &baseline_text, &current, &raw, labels.as_ref());

        let save = self.attempt_parameter_save(core, key, selection, field, &value);
        self.finalize_parameter_save(key, save, value, raw)
    }

    fn early_commit_result(
        &mut self,
        key: &ParameterEditKey,
        value: &Value,
        current: &Option<Value>,
    ) -> Option<Result<ParameterCommit, String>> {
        let existing = self.parameter_edits.get(key);
        if let Some((op, pending_value, _)) = existing.and_then(|edit| edit.pending.as_ref()) {
            if pending_value == value {
                return Some(Ok(ParameterCommit::Pending(*op)));
            }
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        if let Some((pending_value, _)) = existing.and_then(|edit| edit.operator_pending.as_ref()) {
            if pending_value == value {
                return Some(Ok(ParameterCommit::PendingOperator));
            }
            return Some(Err("operator setting save is still in progress".into()));
        }
        if current.as_ref() == Some(value) && existing.is_none_or(|edit| !edit.is_pending()) {
            self.parameter_edits.remove(key);
            return Some(Ok(ParameterCommit::Unchanged));
        }
        None
    }

    fn resolve_labels(
        &self,
        key: &ParameterEditKey,
        selection: &script::ScriptSel,
        field: &str,
    ) -> Option<(String, String)> {
        let labels_missing = self
            .parameter_edits
            .get(key)
            .is_none_or(|edit| edit.card_label.is_empty() || edit.field_label.is_empty());
        if labels_missing {
            setting_labels_for_selection(
                #[cfg(feature = "js")]
                &self.js,
                #[cfg(feature = "luau")]
                &self.luau,
                selection,
                field,
            )
        } else {
            None
        }
    }

    fn record_parameter_edit(
        &mut self,
        key: &ParameterEditKey,
        baseline_text: &String,
        current: &Option<Value>,
        raw: &String,
        labels: Option<&(String, String)>,
    ) {
        let edit = edit_mut_or_insert(&mut self.parameter_edits, key, baseline_text, current);
        if edit.card_label.is_empty() || edit.field_label.is_empty() {
            if let Some((card_label, field_label)) = labels {
                edit.remember_labels(card_label, field_label);
            } else {
                edit.remember_labels("Script settings", "setting");
            }
        }
        edit.baseline_text.clone_from(baseline_text);
        edit.baseline_value.clone_from(current);
        if edit.text != *raw {
            edit.text.clone_from(raw);
            edit.validated_text.clone_from(raw);
        }
        edit.pending = None;
        edit.operator_pending = None;
        edit.error = None;
        edit.dirty = true;
        edit.discard_after_pending = false;
    }

    fn attempt_parameter_save<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        key: &ParameterEditKey,
        selection: &script::ScriptSel,
        field: &str,
        value: &Value,
    ) -> Result<ParameterSave, String> {
        match (key.profile.as_deref(), selection) {
            (Some(profile), script::ScriptSel::Compiled(id)) => self
                .set_compiled_setting(
                    core,
                    profile,
                    CompiledCardId::from_script(*id),
                    field,
                    value.clone(),
                )
                .map(ParameterSave::Profile),
            #[cfg(any(feature = "js", feature = "luau"))]
            (Some(_), sel @ script::ScriptSel::Loaded(..)) => {
                self.save_loaded_profile(core, key, sel, field, value)
            }
            #[cfg(any(feature = "js", feature = "luau"))]
            (None, sel @ script::ScriptSel::Loaded(..)) => {
                self.save_loaded_operator(key, sel, field, value)
            }
            #[cfg(not(any(feature = "js", feature = "luau")))]
            (_, script::ScriptSel::Loaded(..)) => self.parameter_save_failed(
                key,
                &script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            ),
            (None, script::ScriptSel::Compiled(_)) => {
                self.parameter_save_failed(key, "parameters: select a profile first")
            }
        }
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn save_loaded_profile<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        key: &ParameterEditKey,
        selection: &script::ScriptSel,
        field: &str,
        value: &Value,
    ) -> Result<ParameterSave, String> {
        let Some(profile) = key.profile.as_deref() else {
            return self.parameter_save_failed(key, "parameters: select a profile first");
        };
        let (source, lookup) = Self::loaded_parts(selection);
        let choice = ScriptChoice::from_script(script::ScriptSel::Loaded(*source, lookup.clone()));
        let Some(card) = self.browse_card(&choice) else {
            return self.parameter_save_failed(key, "parameters unavailable");
        };
        let name = if card.kind() == CardRuntime::Luau {
            lookup.as_str()
        } else {
            card.name()
        }
        .to_owned();
        let Some(path) = card.settings_path().map(|path| path.to_path_buf()) else {
            return self.parameter_save_failed(key, "parameters unavailable");
        };
        self.set_profile_setting(
            core,
            profile,
            CardSource::from_script(*source),
            SettingRef {
                name: &name,
                path: &path,
                id: field,
            },
            value.clone(),
        )
        .map(ParameterSave::Profile)
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn save_loaded_operator(
        &mut self,
        key: &ParameterEditKey,
        selection: &script::ScriptSel,
        field: &str,
        value: &Value,
    ) -> Result<ParameterSave, String> {
        let (source, lookup) = Self::loaded_parts(selection);
        let choice = ScriptChoice::from_script(script::ScriptSel::Loaded(*source, lookup.clone()));
        let Some(card) = self.browse_card(&choice) else {
            return self.parameter_save_failed(key, "parameters unavailable");
        };
        if let Err(error) = self.operator_settings_ready() {
            return self.parameter_save_failed(key, &error);
        }
        let Some(settings) = self.operator_settings.as_ref() else {
            return self.parameter_save_failed(key, "operator script settings are unavailable");
        };
        let name = if card.kind() == CardRuntime::Luau {
            lookup.as_str()
        } else {
            card.name()
        };
        settings
            .set_value(*source, name, field, value.clone())
            .map(ParameterSave::Operator)
            .map_err(|error| error.to_string())
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn loaded_parts(selection: &script::ScriptSel) -> (&script::ScriptSource, &String) {
        match selection {
            script::ScriptSel::Loaded(source, lookup) => (source, lookup),
            _ => unreachable!("caller matched a Loaded selection"),
        }
    }

    fn finalize_parameter_save(
        &mut self,
        key: &ParameterEditKey,
        save: Result<ParameterSave, String>,
        value: Value,
        raw: String,
    ) -> Result<ParameterCommit, String> {
        match save {
            Ok(ParameterSave::Profile(op)) => {
                if let Some(edit) = self.parameter_edits.get_mut(key) {
                    edit.pending = Some((op, value, raw));
                }
                Ok(ParameterCommit::Submitted(op))
            }
            #[cfg(any(feature = "js", feature = "luau"))]
            Ok(ParameterSave::Operator(pending)) => {
                self.operator_setting_saves.insert(
                    key.duplicate(),
                    OperatorSave {
                        receipt: pending,
                        commands: Vec::new(),
                    },
                );
                if let Some(edit) = self.parameter_edits.get_mut(key) {
                    edit.operator_pending = Some((value, raw));
                }
                Ok(ParameterCommit::PendingOperator)
            }
            Err(error) => self.parameter_save_failed(key, &error),
        }
    }

    fn parameter_save_failed<T>(
        &mut self,
        key: &ParameterEditKey,
        error: &str,
    ) -> Result<T, String> {
        if let Some(edit) = self.parameter_edits.get_mut(key) {
            edit.error = Some(error.to_owned());
            edit.text.clone_from(&edit.baseline_text);
            edit.validated_text.clone_from(&edit.baseline_text);
            edit.dirty = false;
            edit.pending = None;
        }
        Err(error.to_owned())
    }

    /// A text buffer was cancelled. An already accepted write keeps Start
    /// blocked until it settles, then the deliberate discard is honored.
    pub(crate) fn discard_parameter_text(&mut self, key: &ParameterEditKey) {
        if let Some(edit) = self.parameter_edits.get_mut(key) {
            if edit.is_pending() {
                edit.discard_after_pending = true;
            } else {
                self.parameter_edits.remove(key);
            }
        }
    }

    /// Whether this profile has an uncommitted draft, including a hidden card.
    pub fn has_parameter_draft(&self, profile: &str) -> bool {
        self.parameter_edits.iter().any(|(key, edit)| {
            key.profile.as_deref() == Some(profile) && edit.dirty && !edit.is_pending()
        })
    }
    /// Describe every unsaved field without allocating on the draw path.
    pub fn parameter_draft_details<'a>(
        &'a self,
        profile: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> + 'a {
        self.parameter_edits.iter().filter_map(move |(key, edit)| {
            if key.profile.as_deref() != Some(profile) || !edit.dirty || edit.is_pending() {
                return None;
            }
            Some((
                if edit.card_label.is_empty() {
                    "Script settings"
                } else {
                    &edit.card_label
                },
                if edit.field_label.is_empty() {
                    "Setting"
                } else {
                    &edit.field_label
                },
                edit.error.as_deref().unwrap_or("valid unsaved value"),
            ))
        })
    }

    pub(crate) fn discard_profile_parameter_text(&mut self, profile: &str) {
        self.parameter_edits.retain(|key, edit| {
            if key.profile.as_deref() != Some(profile) {
                return true;
            }
            if edit.is_pending() {
                edit.discard_after_pending = true;
                true
            } else {
                false
            }
        });
    }

    pub(crate) fn parameter_edit_blocks_start(&self, profile: &str) -> bool {
        self.parameter_edits.iter().any(|(key, edit)| {
            key.profile.as_deref() == Some(profile) && (edit.dirty || edit.is_pending())
        })
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn await_operator_setting_save(
        &mut self,
        key: &ParameterEditKey,
        request: RequestId,
    ) {
        self.operator_setting_saves
            .get_mut(key)
            .expect("an accepted operator save has a receipt")
            .commands
            .push(request);
    }

    pub(crate) fn settle_parameter_edits<Io>(&mut self, core: &mut OperatorSession<Io>) {
        #[cfg(any(feature = "js", feature = "luau"))]
        {
            let edits = &mut self.parameter_edits;
            self.operator_setting_saves
                .retain(|key, save| settle_operator_save(core, edits, key, save));
        }
        self.parameter_edits
            .retain(|key, edit| settle_pending_edit(core, key, edit));
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn settle_operator_save<Io>(
    core: &mut OperatorSession<Io>,
    edits: &mut std::collections::HashMap<ParameterEditKey, ParameterEdit>,
    key: &ParameterEditKey,
    save: &mut OperatorSave,
) -> bool {
    let Some(result) = save.receipt.poll() else {
        return true;
    };
    let (terminal, detail) = match result {
        Ok(()) => (Settlement::Completed(Completion::Done), None),
        Err(error) => (
            Settlement::Failed(CommandFailure::Failed(FailureKind::WriteFailed)),
            Some(error.to_string()),
        ),
    };
    for request in save.commands.drain(..) {
        core.settle_later(
            request,
            Subject::Application,
            terminal.clone(),
            detail.as_deref(),
        );
    }
    let Some(edit) = edits.get_mut(key) else {
        return false;
    };
    let Some((value, submitted_text)) = edit.operator_pending.take() else {
        return false;
    };
    let discard = edit.discard_after_pending;
    let remove = if let Some(error) = detail {
        edit.error = Some(error);
        edit.text.clone_from(&edit.baseline_text);
        edit.validated_text.clone_from(&edit.baseline_text);
        edit.dirty = false;
        discard
    } else {
        edit.baseline_value = Some(value);
        edit.baseline_text = submitted_text;
        edit.error = None;
        edit.dirty = edit.text != edit.baseline_text;
        discard || !edit.dirty
    };
    edit.discard_after_pending = false;
    if remove {
        edits.remove(key);
    }
    false
}

fn settle_pending_edit<Io>(
    core: &mut OperatorSession<Io>,
    key: &ParameterEditKey,
    edit: &mut ParameterEdit,
) -> bool {
    let Some((op, value, submitted_text)) = edit.pending.as_ref() else {
        return true;
    };
    let Some(profile) = key.profile.as_deref() else {
        return true;
    };
    let Some(outcome) = core
        .operation(*op)
        .and_then(|report| report.outcome(profile))
    else {
        return true;
    };
    if outcome.is_pending() {
        return true;
    }
    let completed = outcome.is_completed();
    let failed = outcome.is_failed() || outcome.is_skipped();
    let cancelled = outcome.is_cancelled();
    let failed_reason = failed.then(|| outcome.reason().unwrap_or_default().to_owned());
    let value = value.clone();
    let submitted_text = submitted_text.clone();
    edit.pending = None;
    let discard = edit.discard_after_pending;
    let remove = if completed {
        apply_completed_edit(edit, value, submitted_text, discard)
    } else if failed {
        reset_failed_edit(edit, failed_reason.unwrap_or_default(), discard)
    } else if cancelled {
        reset_failed_edit(edit, "settings save was cancelled".into(), discard)
    } else {
        false
    };
    edit.discard_after_pending = false;
    !remove
}

fn apply_completed_edit(
    edit: &mut ParameterEdit,
    value: Value,
    submitted_text: String,
    discard: bool,
) -> bool {
    edit.baseline_value = Some(value);
    edit.baseline_text.clone_from(&submitted_text);
    edit.error = None;
    if discard || edit.text == submitted_text {
        return true;
    }
    edit.dirty = edit.text != edit.baseline_text;
    false
}

fn reset_failed_edit(edit: &mut ParameterEdit, error: String, discard: bool) -> bool {
    edit.error = Some(error);
    edit.text.clone_from(&edit.baseline_text);
    edit.validated_text.clone_from(&edit.baseline_text);
    edit.dirty = false;
    discard
}
