#[cfg(feature = "luau")]
use crate::scripts::is_luau_identity;
#[cfg(feature = "js")]
use crate::scripts::LoadedCard;
use crate::scripts::{ScriptChoice, Scripts, SettingView, StagedParameterValidation};
use crate::session::OperatorSession;
#[cfg(any(feature = "js", feature = "luau"))]
use serde_json::Map;
use serde_json::Value;

use super::edit::{setting_labels_for_selection, ParameterEdit};
use super::key::{cached_parameter_key, edit_mut_or_insert, ParameterEditKey};
#[cfg(feature = "luau")]
use super::manifest::validate_manifest_setting_value_for_schema;
use super::parse::parse_parameter_text;

impl Scripts {
    fn card_label_for_key(&self, key: &ParameterEditKey) -> Option<String> {
        if let Some(name) = key.card.strip_prefix("compiled:") {
            return script::compiled_id(name)
                .and_then(script::compiled_card)
                .map(|card| card.name.to_owned());
        }
        let (source, lookup) = key.card.split_once(':')?;
        let source = script::parse_source_kind(source)?;
        #[cfg(feature = "luau")]
        if is_luau_identity(source, lookup) {
            return self
                .luau
                .card(lookup)
                .map(|card| card.display_name().to_owned());
        }
        #[cfg(feature = "js")]
        {
            self.js
                .get(source, lookup)
                .map(|card| LoadedCard::new(card).display_name().to_owned())
        }
        #[cfg(not(feature = "js"))]
        {
            let _ = (source, lookup);
            None
        }
    }

    /// Persistent ImGui input buffer; the caller supplies the saved value on
    /// first use and reads/writes the same buffer across frames.
    pub fn parameter_text_mut(
        &mut self,
        key: &ParameterEditKey,
        initial_text: &str,
        baseline_value: Option<Value>,
    ) -> &mut String {
        let card_label = if self
            .parameter_edits
            .get(key)
            .is_none_or(|edit| edit.card_label.is_empty())
        {
            self.card_label_for_key(key)
        } else {
            None
        };
        let edit = edit_mut_or_insert(
            &mut self.parameter_edits,
            key,
            initial_text,
            &baseline_value,
        );
        if edit.card_label.is_empty() {
            if let Some(card_label) = card_label {
                edit.card_label = card_label;
            }
        }
        if !edit.is_pending() && !edit.dirty && edit.baseline_text != initial_text {
            edit.text.clear();
            edit.text.push_str(initial_text);
            edit.baseline_text.clear();
            edit.baseline_text.push_str(initial_text);
            edit.baseline_value = baseline_value;
            edit.error = None;
        }
        &mut edit.text
    }

    /// Reuse the editor's field identity across frames, allocating it only
    /// when the selected profile, card, or field changes.
    pub fn parameter_text_mut_for(
        &mut self,
        profile: Option<&str>,
        selection: &ScriptChoice,
        field: &str,
        initial_text: &str,
        baseline_value: Option<Value>,
    ) -> &mut String {
        let selection = selection.as_script();
        #[cfg(feature = "js")]
        let js = &self.js;
        #[cfg(feature = "luau")]
        let luau = &self.luau;
        let (cache, scope, edits) = (
            &mut self.parameter_key_cache,
            &mut self.parameter_key_scope,
            &mut self.parameter_edits,
        );
        let key = cached_parameter_key(cache, scope, profile, selection, field);
        let edit = edit_mut_or_insert(edits, key, initial_text, &baseline_value);
        if edit.card_label.is_empty() || edit.field_label.is_empty() {
            if let Some((card_label, field_label)) = setting_labels_for_selection(
                #[cfg(feature = "js")]
                js,
                #[cfg(feature = "luau")]
                luau,
                selection,
                field,
            ) {
                edit.remember_labels(&card_label, &field_label);
            }
        }
        if !edit.is_pending() && !edit.dirty && edit.baseline_text != initial_text {
            edit.text.clear();
            edit.text.push_str(initial_text);
            edit.baseline_text.clear();
            edit.baseline_text.push_str(initial_text);
            edit.baseline_value = baseline_value;
            edit.error = None;
        }
        &mut edit.text
    }

    /// Validate a persistent UI buffer without copying its text back through
    /// the coordinator.
    pub fn validate_parameter_buffer(
        &mut self,
        key: &ParameterEditKey,
        baseline_text: &str,
        baseline_value: Option<Value>,
        def: SettingView<'_>,
        options: &[String],
    ) -> Result<Value, String> {
        let def = def.def();
        let field_label = SettingView::new(def).display_label();
        let card_label = if self
            .parameter_edits
            .get(key)
            .is_none_or(|edit| edit.card_label.is_empty())
        {
            self.card_label_for_key(key)
        } else {
            None
        };
        let edit = edit_mut_or_insert(
            &mut self.parameter_edits,
            key,
            baseline_text,
            &baseline_value,
        );
        if edit.card_label.is_empty() {
            edit.remember_labels(
                card_label.as_deref().unwrap_or("Script settings"),
                field_label,
            );
        } else if edit.field_label.is_empty() {
            edit.field_label.push_str(field_label);
        }
        validate_edit(edit, def, options)
    }

    pub fn validate_parameter_buffer_for(
        &mut self,
        profile: Option<&str>,
        selection: &ScriptChoice,
        field: &str,
        def: SettingView<'_>,
        baseline: (&str, Option<Value>),
        options: &[String],
    ) -> Result<Value, String> {
        let def = def.def();
        let field_label = SettingView::new(def).display_label();
        let strict_manifest = self
            .browse_card(selection)
            .is_some_and(|card| card.has_manifest());
        let selection = selection.as_script();
        let options = if strict_manifest && field == "loadout" {
            &[][..]
        } else {
            options
        };
        #[cfg(feature = "js")]
        let js = &self.js;
        #[cfg(feature = "luau")]
        let luau = &self.luau;
        let (baseline_text, baseline_value) = baseline;
        let (cache, scope, edits) = (
            &mut self.parameter_key_cache,
            &mut self.parameter_key_scope,
            &mut self.parameter_edits,
        );
        let key = cached_parameter_key(cache, scope, profile, selection, field);
        let edit = edit_mut_or_insert(edits, key, baseline_text, &baseline_value);
        if edit.card_label.is_empty() || edit.field_label.is_empty() {
            if let Some((card_label, _)) = setting_labels_for_selection(
                #[cfg(feature = "js")]
                js,
                #[cfg(feature = "luau")]
                luau,
                selection,
                field,
            ) {
                edit.remember_labels(&card_label, field_label);
            } else {
                edit.remember_labels("Script settings", field_label);
            }
        }
        validate_edit(edit, def, options)
    }

    pub(crate) fn validate_staged_parameter_validation<Io>(
        &mut self,
        _core: &OperatorSession<Io>,
        staged: StagedParameterValidation,
    ) -> Result<(ParameterEditKey, ScriptChoice, String, Value, Option<Value>), String> {
        if !staged
            .key
            .matches_selection(&staged.selection, &staged.field)
        {
            return Err("parameter edit identity changed".to_string());
        }
        let field_label = SettingView::new(&staged.definition).display_label();
        let strict_manifest = match staged.selection.as_script() {
            script::ScriptSel::Loaded(..) => self
                .browse_card(&staged.selection)
                .is_some_and(|card| card.has_manifest()),
            script::ScriptSel::Compiled(_) => false,
        };
        let value = self.stage_validated_value(&staged, field_label, strict_manifest)?;
        #[cfg(any(feature = "js", feature = "luau"))]
        self.validate_strict_manifest_value(_core, &staged, &value, strict_manifest)?;
        Ok((
            staged.key,
            staged.selection,
            staged.field,
            value,
            staged.baseline_value,
        ))
    }

    fn stage_validated_value(
        &mut self,
        staged: &StagedParameterValidation,
        field_label: &str,
        strict_manifest: bool,
    ) -> Result<Value, String> {
        let edit = edit_mut_or_insert(
            &mut self.parameter_edits,
            &staged.key,
            &staged.baseline_text,
            &staged.baseline_value,
        );
        if edit.card_label.is_empty() || edit.field_label.is_empty() {
            if let Some((card_label, _)) = setting_labels_for_selection(
                #[cfg(feature = "js")]
                &self.js,
                #[cfg(feature = "luau")]
                &self.luau,
                staged.selection.as_script(),
                &staged.field,
            ) {
                edit.remember_labels(&card_label, field_label);
            } else {
                edit.remember_labels("Script settings", field_label);
            }
        }
        let options = if strict_manifest {
            &[][..]
        } else {
            staged.options.as_slice()
        };
        validate_edit(edit, &staged.definition, options)
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn validate_strict_manifest_value<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        staged: &StagedParameterValidation,
        value: &Value,
        strict_manifest: bool,
    ) -> Result<(), String> {
        if !strict_manifest {
            return Ok(());
        }
        let script::ScriptSel::Loaded(source, lookup) = staged.selection.as_script() else {
            return Ok(());
        };
        if let Err(error) =
            self.validate_manifest_setting_value(core, *source, lookup, &staged.field, value)
        {
            if let Some(edit) = self.parameter_edits.get_mut(&staged.key) {
                edit.error = Some(error.clone());
                edit.dirty = edit.is_pending() || edit.text != edit.baseline_text;
            }
            return Err(error);
        }
        if let Some(edit) = self.parameter_edits.get_mut(&staged.key) {
            edit.error = None;
        }
        Ok(())
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// The keyed error the shared saved-value rules give the effective value
    /// of `field` in `bag` for a strict manifest card, or `None` when the
    /// value is valid or the card is not a manifest card.
    pub fn manifest_value_issue<Io>(
        &self,
        core: &OperatorSession<Io>,
        selection: &ScriptChoice,
        bag: &Map<String, Value>,
        field: &str,
    ) -> Option<String> {
        let card = self.browse_card(selection)?;
        if !card.has_manifest() {
            return None;
        }
        let default;
        let value = match bag.get(field) {
            Some(value) => value,
            None => {
                default = script::setting_default_value(card.schema().get(field)?.def())?;
                &default
            }
        };
        self.validate_manifest_setting_value_for_selection(
            core,
            selection.as_script(),
            field,
            value,
        )
        .err()
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn validate_manifest_setting_value<Io>(
        &self,
        core: &OperatorSession<Io>,
        source: script::ScriptSource,
        lookup: &str,
        field: &str,
        value: &Value,
    ) -> Result<(), String> {
        let selection = script::ScriptSel::Loaded(source, lookup.to_owned());
        self.validate_manifest_setting_value_for_selection(core, &selection, field, value)
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn validate_manifest_setting_value_for_selection<Io>(
        &self,
        core: &OperatorSession<Io>,
        selection: &script::ScriptSel,
        field: &str,
        value: &Value,
    ) -> Result<(), String> {
        #[cfg(feature = "luau")]
        if let script::ScriptSel::Loaded(source, lookup) = selection {
            if is_luau_identity(*source, lookup) {
                let (schema, _, _) = self
                    .loaded_settings_context(*source, lookup)
                    .ok_or_else(|| "parameters unavailable".to_string())?;
                return validate_manifest_setting_value_for_schema(core, schema, field, value);
            }
        }
        #[cfg(not(feature = "luau"))]
        let _ = (core, field, value);
        #[cfg(feature = "js")]
        if let script::ScriptSel::Loaded(source, lookup) = selection {
            self.js
                .get(*source, lookup)
                .ok_or_else(|| "parameters unavailable".to_string())?;
            return Ok(());
        }
        Err("parameters unavailable".to_string())
    }

    pub fn parameter_text_error(&self, key: &ParameterEditKey) -> Option<&str> {
        self.parameter_edits
            .get(key)
            .and_then(|edit| edit.error.as_deref())
    }

    pub fn parameter_text_error_for(
        &self,
        profile: Option<&str>,
        selection: &ScriptChoice,
        field: &str,
    ) -> Option<&str> {
        let selection = selection.as_script();
        self.parameter_edits
            .iter()
            .find(|(key, _)| key.matches(profile, selection, field))
            .and_then(|(_, edit)| edit.error.as_deref())
    }
    /// Whether `error` belongs to a dirty, non-pending parameter draft.
    pub fn has_parameter_draft_error(&self, error: &str) -> bool {
        self.parameter_edits
            .values()
            .any(|edit| edit.dirty && !edit.is_pending() && edit.error.as_deref() == Some(error))
    }
}

fn validate_edit(
    edit: &mut ParameterEdit,
    def: &script::SettingDef,
    options: &[String],
) -> Result<Value, String> {
    if edit.validated_text != edit.text {
        edit.validated_text.clone_from(&edit.text);
        edit.error = None;
    }
    let result = parse_parameter_text(SettingView::new(def), &edit.text, options);
    match &result {
        Ok(value) => {
            edit.dirty = edit.is_pending() || edit.baseline_value.as_ref() != Some(value);
            if !edit.dirty {
                edit.error = None;
            }
        }
        Err(error) => {
            edit.error = Some(error.clone());
            edit.dirty = edit.is_pending() || edit.text != edit.baseline_text;
        }
    }
    result
}
