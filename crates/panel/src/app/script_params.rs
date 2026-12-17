//! Script parameter editors in the side panel.

use super::*;
use frontend_core::command::{ParametersCommand, ScriptsCommand};

mod rows;

use self::rows::script_parameter_rows;

/// parameters: read-only preview of the selected card's merged settings rows.
/// Typed editors live in [`script_prefs_window`]; optional via
/// `PanelUiState.show_parameters_rail`.
pub(super) fn parameters_section(ui: &Ui, session: &mut Session) {
    if !section_open(ui, session, "parameters") {
        return;
    }
    if let Some(placeholder) = parameters_rail_placeholder(session) {
        ui.text_disabled(placeholder);
        return;
    }
    let Some(sel) = &session.script_sel else {
        return;
    };
    if sel.compiled_id().is_none() {
        if let Some(card) = session.scripts.browse_card(sel) {
            match session.scripts.merged_selection_bag(
                &session.core,
                session.focused_name().as_deref(),
                sel,
            ) {
                Ok(bag) => {
                    for (label, value) in card.schema().parameter_rows(&bag) {
                        kv_row(ui, &label, &value);
                    }
                }
                Err(error) => ui.text_disabled(&error),
            }
        }
    }
    if let Some(id) = sel.compiled_id() {
        if let frontend_core::scripts::SchemaView::Ready { fields, .. } = session
            .scripts
            .compiled_schema(&session.core, session.focused_name().as_deref(), id)
        {
            match session.scripts.compiled_edit_bag(
                &session.core,
                session.focused_name().as_deref(),
                id,
            ) {
                Ok(bag) => {
                    for (label, value) in fields.parameter_rows(&bag) {
                        kv_row(ui, &label, &value);
                    }
                }
                Err(error) => ui.text_disabled(error),
            }
        }
    }
}

/// All parameter controls share the same account-scoped persistence path.
pub(super) fn persist_profile_setting(
    session: &mut Session,
    selection: &ScriptChoice,
    id: &str,
    value: serde_json::Value,
) {
    if selection.compiled_id().is_some() {
        let Some(profile) = session.focused_name() else {
            session.refuse_command(
                OperatorCommand::Scripts(ScriptsCommand::Parameters(
                    ParametersCommand::SaveScriptSettings(frontend_core::command::CardKind::Native),
                )),
                &[],
                Some(crate::session::ErrorNeed::FocusedBot),
                "parameters: select a profile first",
            );
            return;
        };
        stage_profile_setting(
            session,
            &profile,
            selection,
            id,
            value,
            frontend_core::command::CardKind::Native,
        );
        #[cfg(any(feature = "js", feature = "luau"))]
        return;
    }
    #[cfg(feature = "luau")]
    if session
        .scripts
        .browse_card(selection)
        .is_some_and(|card| card.kind() == frontend_core::scripts::CardRuntime::Luau)
    {
        if let Some(profile) = session.focused_name() {
            stage_profile_setting(
                session,
                &profile,
                selection,
                id,
                value,
                frontend_core::command::CardKind::Script,
            );
        } else {
            stage_operator_setting(session, selection, id, value);
        }
        #[cfg(feature = "js")]
        return;
    }
    #[cfg(feature = "js")]
    if let Some((source, lookup)) = selection.loaded_card() {
        let Some((name, path)) = session
            .scripts
            .card(source, lookup)
            .map(|card| (card.name().to_owned(), card.path().to_path_buf()))
        else {
            return;
        };
        if let Some(profile) = session.focused_name() {
            session.set_profile_setting(&profile, source, &name, &path, id, value);
        } else {
            stage_operator_setting(session, selection, id, value);
        }
    }
}

fn stage_profile_setting(
    session: &mut Session,
    profile: &str,
    selection: &ScriptChoice,
    id: &str,
    value: serde_json::Value,
    kind: frontend_core::command::CardKind,
) {
    session
        .scripts
        .stage_setting(Some(profile), selection, id, value);
    session.submit_script_command(
        OperatorCommand::Scripts(ScriptsCommand::Parameters(
            ParametersCommand::SaveScriptSettings(kind),
        )),
        Targets::Profile(profile),
    );
}

#[cfg(any(feature = "js", feature = "luau"))]
fn stage_operator_setting(
    session: &mut Session,
    selection: &ScriptChoice,
    id: &str,
    value: serde_json::Value,
) {
    session.scripts.stage_setting(None, selection, id, value);
    session.submit_script_command(
        OperatorCommand::Scripts(ScriptsCommand::Parameters(
            ParametersCommand::SaveOperatorScriptSettings,
        )),
        Targets::Application,
    );
}

pub(super) fn filtered_parameter_indices<'a>(
    options: &'a frontend_core::scripts::ParameterOptions,
    query: &'a str,
) -> impl Iterator<Item = usize> + 'a {
    options
        .selectable()
        .iter()
        .enumerate()
        .filter_map(move |(index, _)| options.matches_query(index, query).then_some(index))
}

pub(super) fn unavailable_parameter_text(
    label: &str,
    def: SettingView<'_>,
    bag: &serde_json::Map<String, serde_json::Value>,
    options: &frontend_core::scripts::ParameterOptions,
) -> String {
    if def.options_from() == Some("loadouts") {
        let stored = bag
            .get(def.id())
            .and_then(serde_json::Value::as_str)
            .or(def.default())
            .unwrap_or("");
        return match def.blank_label().filter(|_| stored.is_empty()) {
            Some(_) => format!("{label} {}", def.no_loadouts_text(stored)),
            None => format!("{label} ({})", def.no_loadouts_text(stored)),
        };
    }
    if def.ty() == "string" && options.preserved() > 0 {
        let current = bag
            .get(def.id())
            .and_then(serde_json::Value::as_str)
            .or(def.default())
            .unwrap_or("");
        return format!(
            "{label} (options unavailable · {})",
            options.label_for(current)
        );
    }
    format!("{label} (options unavailable)")
}

pub(super) fn parameter_array_editor_enabled(
    def: SettingView<'_>,
    bag: &serde_json::Map<String, serde_json::Value>,
    options: &frontend_core::scripts::ParameterOptions,
) -> bool {
    def.ty() == "string[]"
        && options.can_edit_array(
            bag.get(def.id())
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str),
        )
}

/// The shared state one parameter text field edits against: the session,
/// the selection, the focused profile (if any), the field view, its option
/// list and the field's current value.
pub(super) struct ParamTextReq<'a> {
    pub(super) session: &'a mut Session,
    pub(super) selection: &'a ScriptChoice,
    pub(super) profile: Option<&'a str>,
    pub(super) def: SettingView<'a>,
    pub(super) options: &'a [String],
    pub(super) current: Option<serde_json::Value>,
}

pub(super) fn script_parameter_text_input(ui: &Ui, req: ParamTextReq<'_>) {
    script_parameter_label(ui, req.def, &mut req.session.script_parameter_label);
    let initial_text = req
        .current
        .as_ref()
        .map(format_setting_value)
        .or_else(|| req.def.default().map(str::to_owned))
        .unwrap_or_default();
    let changed = {
        let text = req.session.scripts.parameter_text_mut_for(
            req.profile,
            req.selection,
            req.def.id(),
            &initial_text,
            req.current.clone(),
        );
        ui.set_next_item_width(-1.0);
        ui.input_text(format!("##param-{id}", id = req.def.id()), text)
            .build()
    };
    let active = ui.is_item_active();
    let deactivated = ui.is_item_deactivated_after_edit();
    let enter = ui.is_key_pressed(Key::Enter) && (active || deactivated);
    let escape = ui.is_key_pressed(Key::Escape) && (active || deactivated);
    let commit = !escape && (deactivated || enter);
    if escape {
        script_parameter_discard(req);
    } else if changed || commit {
        script_parameter_commit(req, &initial_text, commit);
    }
}

fn script_parameter_discard(req: ParamTextReq<'_>) {
    let key =
        frontend_core::scripts::ParameterEditKey::new(req.profile, req.selection, req.def.id());
    req.session.scripts.stage_parameter_discard(key);
    req.session.submit_script_command(
        OperatorCommand::Scripts(ScriptsCommand::Parameters(
            ParametersCommand::DiscardParameterText,
        )),
        Targets::Application,
    );
}

fn script_parameter_commit(req: ParamTextReq<'_>, initial_text: &str, commit: bool) {
    if commit && req.profile.is_none() && req.selection.compiled_id().is_some() {
        req.session.refuse_command(
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::SaveScriptSettings(frontend_core::command::CardKind::Native),
            )),
            &[],
            Some(crate::session::ErrorNeed::FocusedBot),
            "parameters: select a profile first",
        );
        return;
    }
    let key =
        frontend_core::scripts::ParameterEditKey::new(req.profile, req.selection, req.def.id());
    let current = req.current;
    req.session.scripts.stage_parameter_validation(
        key,
        req.selection,
        initial_text,
        current,
        req.def,
        req.options,
    );
    if !commit {
        req.session.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::EditParameterText,
            )),
            Targets::Application,
        );
    } else if let Some(profile) = req.profile {
        let kind = if req.selection.compiled_id().is_some() {
            frontend_core::command::CardKind::Native
        } else {
            frontend_core::command::CardKind::Script
        };
        req.session.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::SaveScriptSettings(kind),
            )),
            Targets::Profile(profile),
        );
    } else {
        req.session.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::SaveOperatorScriptSettings,
            )),
            Targets::Application,
        );
    }
}

/// Labels and number bounds have their own wrapped rows, never the clipped
/// label area to the right of an ImGui input.
pub(super) fn script_parameter_label(ui: &Ui, def: SettingView<'_>, text: &mut String) {
    use std::fmt::Write as _;
    ui.text_wrapped(def.display_label());
    if def.ty() == "number" {
        text.clear();
        let _ = match def.bounds() {
            (Some(min), Some(max)) => write!(text, "Valid range: {min}–{max}"),
            (Some(min), None) => write!(text, "Minimum: {min}"),
            (None, Some(max)) => write!(text, "Maximum: {max}"),
            (None, None) => return,
        };
        ui.text_wrapped(text);
    }
}

pub(super) fn script_parameter_error(
    ui: &Ui,
    session: &Session,
    profile: Option<&str>,
    selection: &ScriptChoice,
    field: &str,
) {
    if let Some(error) = session
        .scripts
        .parameter_text_error_for(profile, selection, field)
    {
        let _color = ui.push_style_color(dear_imgui_rs::StyleColor::Text, ERROR);
        ui.text_wrapped(error);
    }
}

/// Hidden drafts remain recoverable after closing prefs or changing cards.
pub(super) fn script_parameter_draft_recovery(ui: &Ui, session: &mut Session) {
    use std::fmt::Write as _;
    let Some(profile) = session.focused_name() else {
        return;
    };
    if !session.scripts.has_parameter_draft(&profile) {
        return;
    }
    ui.text_wrapped("Unsaved settings prevent Start. In Script prefs, press Enter to save a field or Escape to discard it.");
    for (card, field, reason) in session.scripts.parameter_draft_details(&profile) {
        session.script_parameter_label.clear();
        let _ = write!(session.script_parameter_label, "{card}: {field}: {reason}");
        ui.text_wrapped(&session.script_parameter_label);
    }
    if ui.button("Discard unsaved settings") {
        session.scripts.stage_profile_parameter_discard(&profile);
        session.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Parameters(
                ParametersCommand::DiscardParameterText,
            )),
            Targets::Application,
        );
    }
}

/// Script prefs window: text buffers and commit state are shared with TUI.
pub(super) fn script_parameter_editors(ui: &Ui, session: &mut Session) {
    session.refresh_walk_permissions();
    let Some(selection) = session.script_sel.as_ref().map(ScriptChoice::duplicate) else {
        ui.text_wrapped("select a script with a parameter schema");
        return;
    };
    let profile = session.focused_name();
    if profile
        .as_deref()
        .is_some_and(|profile| session.scripts.restart_required_for(profile, &selection))
    {
        ui.text_disabled("Restart required to apply saved settings.");
    }
    let mut schema = std::mem::take(&mut session.script_param_schema);
    if let Some(bag) =
        script_parameter_schema(ui, session, &selection, profile.as_deref(), &mut schema)
    {
        script_parameter_rows(ui, session, &selection, profile, schema.as_ref(), bag);
    }
    session.script_param_schema = schema;
    script_parameter_draft_recovery(ui, session);
}

/// Fill `schema` with the selected card's fields and return its bag, or say
/// why the parameters are unavailable.
fn script_parameter_schema(
    ui: &Ui,
    session: &mut Session,
    selection: &ScriptChoice,
    profile: Option<&str>,
    schema: &mut frontend_core::scripts::OwnedSchema,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    if selection.compiled_id().is_none() {
        let Some(card) = session.scripts.browse_card(selection) else {
            #[cfg(feature = "js")]
            if let Some((source, _)) = selection.loaded_card() {
                ui.text_disabled(MissingCard::of(session, source).prefs_hint());
            } else {
                ui.text_disabled("(parameters unavailable)");
            }
            #[cfg(not(feature = "js"))]
            ui.text_disabled("(parameters unavailable)");
            return None;
        };
        schema.copy_from(card.schema());
        return match session
            .scripts
            .merged_selection_bag(&session.core, profile, selection)
        {
            Ok(bag) => Some(bag),
            Err(error) => {
                ui.text_disabled(&error);
                None
            }
        };
    }
    let id = selection.compiled_id()?;
    match session.scripts.compiled_schema(&session.core, profile, id) {
        frontend_core::scripts::SchemaView::Ready { fields, .. } => schema.copy_from(fields),
        frontend_core::scripts::SchemaView::Unavailable(reason) => {
            ui.text_disabled(reason);
            return None;
        }
    }
    match session
        .scripts
        .compiled_edit_bag(&session.core, profile, id)
    {
        Ok(bag) => Some(bag),
        Err(error) => {
            ui.text_disabled(error);
            None
        }
    }
}

/// A saved value the shared saved-value rules refuse, reported with its
/// setting key under the field; the value is never clipped or replaced by a
/// choice.
#[cfg(feature = "js")]
pub(super) fn script_parameter_value_issue(
    ui: &Ui,
    session: &Session,
    selection: &ScriptChoice,
    bag: &serde_json::Map<String, serde_json::Value>,
    field: &str,
) {
    if let Some(issue) = session
        .scripts
        .manifest_value_issue(&session.core, selection, bag, field)
    {
        let _color = ui.push_style_color(dear_imgui_rs::StyleColor::Text, ERROR);
        ui.text_wrapped(issue);
    }
}
