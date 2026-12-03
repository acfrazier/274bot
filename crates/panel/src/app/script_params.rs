//! Script parameter editors in the side panel.

use super::*;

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
fn persist_profile_setting(
    session: &mut Session,
    selection: &ScriptChoice,
    id: &str,
    value: serde_json::Value,
) {
    if selection.compiled_id().is_some() {
        let Some(profile) = session.focused_name() else {
            session.refuse_command(
                OperatorCommand::SaveScriptSettings(frontend_core::command::CardKind::Native),
                &[],
                Some(crate::session::ErrorNeed::FocusedBot),
                "parameters: select a profile first",
            );
            return;
        };
        session
            .scripts
            .stage_setting(Some(&profile), selection, id, value);
        session.submit_script_command(
            OperatorCommand::SaveScriptSettings(frontend_core::command::CardKind::Native),
            Targets::Profile(&profile),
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
            session
                .scripts
                .stage_setting(Some(&profile), selection, id, value);
            session.submit_script_command(
                OperatorCommand::SaveScriptSettings(frontend_core::command::CardKind::Script),
                Targets::Profile(&profile),
            );
        } else {
            session.scripts.stage_setting(None, selection, id, value);
            session.submit_script_command(
                OperatorCommand::SaveOperatorScriptSettings,
                Targets::Application,
            );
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
            session.scripts.stage_setting(None, selection, id, value);
            session.submit_script_command(
                OperatorCommand::SaveOperatorScriptSettings,
                Targets::Application,
            );
        }
    }
}

fn filtered_parameter_indices<'a>(
    options: &'a frontend_core::scripts::ParameterOptions,
    query: &'a str,
) -> impl Iterator<Item = usize> + 'a {
    options
        .selectable()
        .iter()
        .enumerate()
        .filter_map(move |(index, _)| options.matches_query(index, query).then_some(index))
}

fn unavailable_parameter_text(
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

fn parameter_array_editor_enabled(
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

fn script_parameter_text_input(
    ui: &Ui,
    session: &mut Session,
    selection: &ScriptChoice,
    profile: Option<&str>,
    def: SettingView<'_>,
    options: &[String],
    current: Option<serde_json::Value>,
) {
    script_parameter_label(ui, def, &mut session.script_parameter_label);
    let initial_text = current
        .as_ref()
        .map(format_setting_value)
        .or_else(|| def.default().map(str::to_owned))
        .unwrap_or_default();
    let changed = {
        let text = session.scripts.parameter_text_mut_for(
            profile,
            selection,
            def.id(),
            &initial_text,
            current.clone(),
        );
        ui.set_next_item_width(-1.0);
        ui.input_text(format!("##param-{id}", id = def.id()), text)
            .build()
    };
    let active = ui.is_item_active();
    let deactivated = ui.is_item_deactivated_after_edit();
    let enter = ui.is_key_pressed(Key::Enter) && (active || deactivated);
    let escape = ui.is_key_pressed(Key::Escape) && (active || deactivated);
    let commit = !escape && (deactivated || enter);
    if escape {
        let key = frontend_core::scripts::ParameterEditKey::new(profile, selection, def.id());
        session.scripts.stage_parameter_discard(key);
        session.submit_script_command(OperatorCommand::DiscardParameterText, Targets::Application);
    } else if changed || commit {
        if commit && profile.is_none() && selection.compiled_id().is_some() {
            session.refuse_command(
                OperatorCommand::SaveScriptSettings(frontend_core::command::CardKind::Native),
                &[],
                Some(crate::session::ErrorNeed::FocusedBot),
                "parameters: select a profile first",
            );
            return;
        }
        let key = frontend_core::scripts::ParameterEditKey::new(profile, selection, def.id());
        session.scripts.stage_parameter_validation(
            key,
            selection,
            &initial_text,
            current,
            def,
            options,
        );
        if !commit {
            session.submit_script_command(OperatorCommand::EditParameterText, Targets::Application);
        } else if let Some(profile) = profile {
            let kind = if selection.compiled_id().is_some() {
                frontend_core::command::CardKind::Native
            } else {
                frontend_core::command::CardKind::Script
            };
            session.submit_script_command(
                OperatorCommand::SaveScriptSettings(kind),
                Targets::Profile(profile),
            );
        } else {
            session.submit_script_command(
                OperatorCommand::SaveOperatorScriptSettings,
                Targets::Application,
            );
        }
    }
}

/// Labels and number bounds have their own wrapped rows, never the clipped
/// label area to the right of an ImGui input.
fn script_parameter_label(ui: &Ui, def: SettingView<'_>, text: &mut String) {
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

fn script_parameter_error(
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
        session.submit_script_command(OperatorCommand::DiscardParameterText, Targets::Application);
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
    // The editors below need `session` mutably while they walk the schema,
    // so the schema is copied into a retained buffer (unchanged schemas copy
    // nothing) and put back afterwards.
    let mut schema = std::mem::take(&mut session.script_param_schema);
    if let Some(bag) =
        script_parameter_schema(ui, session, &selection, profile.as_deref(), &mut schema)
    {
        script_parameter_rows(ui, session, &selection, profile, schema.as_ref(), bag);
    }
    session.script_param_schema = schema;
    // A new draft must not move the active field out of the visible rows.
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

/// The typed editor rows for `schema`.
fn script_parameter_rows(
    ui: &Ui,
    session: &mut Session,
    selection: &ScriptChoice,
    profile: Option<String>,
    schema: SchemaRef<'_>,
    mut bag: serde_json::Map<String, serde_json::Value>,
) {
    let filter_field_visible = session
        .script_parameter_filter_id
        .as_ref()
        .is_some_and(|id| {
            schema
                .iter()
                .any(|def| def.id() == id.as_str() && def.visible(&bag))
        });
    if !filter_field_visible {
        session.script_parameter_filter.clear();
        session.script_parameter_filter_id = None;
    }
    if schema.is_empty() {
        ui.text_disabled("(no parameters)");
        return;
    }
    let game_data = session.selected_game_data();
    let game_data_ref = game_data.as_deref();
    let mut last_group: Option<&str> = None;
    for def in schema.iter() {
        if !def.visible(&bag) {
            continue;
        }
        let permission_global = session.walk_permissions.permission_enabled(def.id());
        let group = if permission_global.is_some() {
            Some("Walk permissions")
        } else {
            def.group()
        };
        if group != last_group {
            last_group = group;
            if let Some(group) = last_group {
                ui.separator();
                ui.text(group);
            }
        }
        let label = def.display_label();
        let resolved = match frontend_core::scripts::resolve_parameter_options(
            def,
            &bag,
            session.loadouts.store(),
            game_data_ref,
        ) {
            Ok(options) => options,
            Err(error) => {
                let text = match bag
                    .get(def.id())
                    .map(format_setting_value)
                    .or_else(|| def.default().map(str::to_owned))
                {
                    Some(saved) if !saved.is_empty() => {
                        format!("{label}: {saved} · options unavailable: {error:?}")
                    }
                    _ => format!("{label}: options unavailable: {error:?}"),
                };
                ui.text_wrapped(text);
                script_parameter_error(ui, session, profile.as_deref(), selection, def.id());
                #[cfg(feature = "js")]
                script_parameter_value_issue(ui, session, selection, &bag, def.id());
                if session.script_parameter_filter_id.as_deref() == Some(def.id()) {
                    session.script_parameter_filter.clear();
                    session.script_parameter_filter_id = None;
                }
                continue;
            }
        };
        let array_editable = parameter_array_editor_enabled(def, &bag, &resolved);
        if def.options_from().is_some() && resolved.is_empty() && !array_editable {
            ui.text_wrapped(unavailable_parameter_text(label, def, &bag, &resolved));
            script_parameter_error(ui, session, profile.as_deref(), selection, def.id());
            #[cfg(feature = "js")]
            script_parameter_value_issue(ui, session, selection, &bag, def.id());
            if session.script_parameter_filter_id.as_deref() == Some(def.id()) {
                session.script_parameter_filter.clear();
                session.script_parameter_filter_id = None;
            }
            continue;
        }
        match def.ty() {
            "boolean" => {
                script_parameter_label(ui, def, &mut session.script_parameter_label);
                let global = permission_global;
                let mut value = bag
                    .get(def.id())
                    .and_then(|v| v.as_bool())
                    .unwrap_or_else(|| def.default() == Some("true"));
                if global == Some(true) {
                    ui.text_wrapped(format!(
                        "{label}: On — inherited globally; this script cannot veto the permission."
                    ));
                } else {
                    if global == Some(false) {
                        ui.text_disabled(
                            "Allow for this script even when the global setting is off.",
                        );
                    }
                    if ui.checkbox(format!("Enabled##param-{}", def.id()), &mut value) {
                        persist_profile_setting(
                            session,
                            selection,
                            def.id(),
                            serde_json::json!(value),
                        );
                        bag.insert(def.id().to_owned(), serde_json::json!(value));
                    }
                }
            }
            "number" => {
                script_parameter_text_input(
                    ui,
                    session,
                    selection,
                    profile.as_deref(),
                    def,
                    resolved.selectable(),
                    bag.get(def.id()).cloned(),
                );
            }
            "string" if !resolved.is_empty() => {
                script_parameter_label(ui, def, &mut session.script_parameter_label);
                let opts = resolved.selectable();
                let stored = bag
                    .get(def.id())
                    .and_then(|v| v.as_str())
                    .or(def.default())
                    .unwrap_or("");
                let current = resolved.value_for(stored);
                ui.set_next_item_width(-1.0);
                let combo_opts = ComboBoxOptions::new().preview_mode(ComboBoxPreviewMode::Preview);
                let preview = resolved.scalar_label(def, &current);
                if let Some(_popup) = ui.begin_combo_with_flags(
                    format!("##param-{id}", id = def.id()),
                    preview,
                    combo_opts,
                ) {
                    let first_open =
                        session.script_parameter_filter_id.as_deref() != Some(def.id());
                    if first_open {
                        session.script_parameter_filter_id = Some(def.id().to_owned());
                        session.script_parameter_filter.clear();
                        ui.set_keyboard_focus_here();
                    }
                    let mut filter = std::mem::take(&mut session.script_parameter_filter);
                    let searchable = opts.len() > 16;
                    if searchable {
                        ui.set_next_item_width(-1.0);
                        ui.input_text(format!("##param-filter-{id}", id = def.id()), &mut filter)
                            .hint("Filter options")
                            .build();
                        ui.separator();
                    } else {
                        filter.clear();
                    }
                    let mut matches = 0;
                    for index in filtered_parameter_indices(&resolved, &filter) {
                        let Some(opt) = opts.get(index) else {
                            continue;
                        };
                        matches += 1;
                        let selected = opt == &current;
                        let shown = format!("{}##{opt}", resolved.label_for(opt));
                        if ui.selectable_config(&shown).selected(selected).build() {
                            let value = resolved.value_for(opt);
                            persist_profile_setting(
                                session,
                                selection,
                                def.id(),
                                serde_json::json!(value),
                            );
                            bag.insert(def.id().to_owned(), serde_json::json!(value));
                        }
                    }
                    if searchable && matches == 0 {
                        ui.text_disabled("no matching options");
                    }
                    session.script_parameter_filter = filter;
                } else if session.script_parameter_filter_id.as_deref() == Some(def.id()) {
                    session.script_parameter_filter.clear();
                    session.script_parameter_filter_id = None;
                }
            }
            "string[]" if array_editable => {
                script_parameter_label(ui, def, &mut session.script_parameter_label);
                let mut selected: Vec<String> = bag
                    .get(def.id())
                    .and_then(|value| value.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut changed = false;
                for (index, opt) in resolved.values().iter().enumerate() {
                    let mut on = selected
                        .iter()
                        .any(|value| resolved.matches_option(value, opt));
                    // Preserved rows (an unavailable quest with its reason)
                    // can only be cleared, never checked.
                    let _off =
                        (!on && !resolved.is_selectable_index(index)).then(|| ui.begin_disabled());
                    let shown = resolved.label_for(opt);
                    let toggled =
                        ui.checkbox(format!("##param-{id}-{opt}", id = def.id()), &mut on);
                    ui.same_line();
                    ui.text_wrapped(shown);
                    if toggled || ui.is_item_clicked() {
                        changed |= resolved.toggle_array_choice(&mut selected, index);
                    }
                }
                if changed {
                    let coerced = def.coerce(&serde_json::json!(selected));
                    persist_profile_setting(session, selection, def.id(), coerced.clone());
                    bag.insert(def.id().to_owned(), coerced);
                }
            }
            "string" | "tile" | "list" | "string[]" => {
                script_parameter_text_input(
                    ui,
                    session,
                    selection,
                    profile.as_deref(),
                    def,
                    resolved.selectable(),
                    bag.get(def.id()).cloned(),
                );
            }
            _ => {
                ui.text_wrapped(format!("{label} (unsupported type {})", def.ty()));
            }
        }
        if let Some(help) = def.help() {
            ui.set_item_tooltip(help);
        }
        script_parameter_error(ui, session, profile.as_deref(), selection, def.id());
        #[cfg(feature = "js")]
        script_parameter_value_issue(ui, session, selection, &bag, def.id());
    }
    if session.focused_name().is_some() {
        apply_to_all_section(ui, session);
    }
}

/// A saved value the shared saved-value rules refuse, reported with its
/// setting key under the field; the value is never clipped or replaced by a
/// choice.
#[cfg(feature = "js")]
fn script_parameter_value_issue(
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
