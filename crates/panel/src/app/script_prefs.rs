//! Script preferences window, quest paths and per-slot script configuration rows.

use super::*;

/// Apply to same-card members: copy the focused profile's parameters for its card to the bots
/// the fleet buttons cover. Its confirmation and result are the fleet plan row and result line;
/// with no fleet toolbar on screen they are drawn here, for this action only.
pub(super) fn apply_to_all_section(ui: &Ui, session: &mut Session) {
    ui.separator();
    if ui.button("Apply to same-card members…") {
        session.copy_focused_settings_to_same_card();
    }
    ui.set_item_tooltip(
        "copy these parameters to the marked bots (every loaded bot shown when none is marked) \
         assigned this card; a confirmation names them first, and bots on another card are skipped",
    );
    if !session.fleet_toolbar_shown() {
        let is_copy = |action| action == frontend_core::FleetAction::CopySettings;
        if session
            .core
            .fleet_plan()
            .is_some_and(|plan| is_copy(plan.action()))
        {
            crate::fleet_toolbar::plan_row(ui, session);
        }
        if session
            .core
            .fleet_result()
            .is_some_and(|result| is_copy(result.action()))
        {
            crate::fleet_toolbar::result_line(ui, session);
        }
    }
}

const RESTART_SETTINGS_POPUP: &str = "##script-restart-required";

pub(super) fn restart_settings_popup(ui: &Ui, session: &mut Session) {
    if session.scripts.pending_restart_prompt().is_some()
        && !ui.is_popup_open(RESTART_SETTINGS_POPUP)
    {
        ui.open_popup(RESTART_SETTINGS_POPUP);
    }
    ui.modal_popup(RESTART_SETTINGS_POPUP, || {
        restart_settings_popup_body(ui, session)
    });
}

/// The restart prompt body: the pending summary, then Restart (applies now)
/// or Later (defers). No pending prompt closes the popup.
fn restart_settings_popup_body(ui: &Ui, session: &mut Session) {
    let Some(summary) = session
        .scripts
        .pending_restart_prompt()
        .map(|prompt| prompt.summary())
    else {
        ui.close_current_popup();
        return;
    };
    ui.text_wrapped(&summary);
    if ui.button("Restart##script-settings") {
        session.restart_pending_settings();
        ui.close_current_popup();
    }
    ui.same_line();
    if ui.button("Later##script-settings") {
        session.defer_settings_restart();
        ui.close_current_popup();
    }
}

/// Script prefs auto-fit bounds (logical px). The window grows with its
/// parameter rows up to the height cap, then scrolls; the width stays
/// readable while long labels wrap.
const SCRIPT_PREFS_MIN_W: f32 = 360.0;

const SCRIPT_PREFS_MAX_W: f32 = 480.0;

const SCRIPT_PREFS_MIN_H: f32 = 80.0;

const SCRIPT_PREFS_MAX_H: f32 = 720.0;

/// Script prefs window: typed parameter editors + optional rail preview toggle.
/// Opens as a panel tab. Undock to float and fit its contents.
pub(super) fn script_prefs_window(ui: &Ui, session: &mut Session) {
    if !session.script_prefs_open {
        return;
    }
    let mut open = true;
    let panel_class = panel_window_class();
    ui.set_next_window_class(&panel_class);
    let focus = session.take_window_focus(PanelWindow::ScriptPrefs);
    ui.window(&dock_window_keys().script)
        .focused(focus)
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE | WindowFlags::ALWAYS_AUTO_RESIZE)
        .size_constraints(
            scale_size(ui, [SCRIPT_PREFS_MIN_W, SCRIPT_PREFS_MIN_H]),
            [
                scale_px(ui, SCRIPT_PREFS_MAX_W),
                scale_px(ui, SCRIPT_PREFS_MAX_H),
            ],
        )
        .build(|| {
            if ui.checkbox(
                "Show parameters in rail",
                &mut session.ui.show_parameters_rail,
            ) {
                let _ = session.persist_panel_member(
                    &["show_parameters_rail"],
                    Some(serde_json::Value::Bool(session.ui.show_parameters_rail)),
                );
            }
            ui.spacing();
            ui.text_wrapped(
                "Text fields: Enter saves, Escape discards. Leaving a field saves a valid edit. Other controls save immediately. A failed save restores the saved value. Native cards can require a restart.",
            );
            ui.spacing();
            if edit_parameters_enabled() {
                script_parameter_editors(ui, session);
            } else {
                ui.text_disabled("parameter editors not available");
            }
            if session.script_sel.as_ref().and_then(ScriptChoice::compiled_id)
                == Some(CompiledCardId::QUESTER)
            {
                quest_paths_section(ui, session);
            }
        });
    session.script_prefs_open = open;
}

/// Quest Paths settings. They are host-wide and apply to every bot, so the
/// Quester card shows them under its parameters.
fn quest_paths_section(ui: &Ui, session: &mut Session) {
    ui.spacing();
    ui.separator();
    ui.text_colored(ACCENT, frontend_core::QUEST_PATHS_HEADING);
    ui.text_disabled("Folder Paths reload here and again when a Quester starts.");
    let mut paths_changed = false;
    let path_reload_running = session.quester_paths.is_running();
    let _path_controls_disabled = if path_reload_running {
        Some(ui.begin_disabled())
    } else {
        None
    };
    let mut enabled = session.quester_enabled_shown();
    if ui.checkbox(frontend_core::LOAD_PATHS_LABEL, &mut enabled) {
        paths_changed = true;
    }
    let (paths_changed, folder_committed) = quest_folder_row(ui, session, paths_changed);
    drop(_path_controls_disabled);
    let reload_requested = quest_reload_button(ui, path_reload_running);
    if paths_changed {
        let _ = session.persist_quester_paths_change(enabled, folder_committed);
    } else if reload_requested {
        session.start_quester_paths_reload();
    }
    setting_feedback_line(ui, session, Setting::QuesterPaths);
    if let Some(notice) = session.quester_paths.notice() {
        match notice {
            Ok(summary) => ui.text_wrapped(summary.as_ref()),
            Err(error) => ui.text_colored(ERROR, error.as_ref()),
        }
    }
}

/// The folder edit row. Folds into `paths_changed` whether the edited folder
/// differs from the settings; a no-diff edit clears the dirty flag only when
/// nothing else changed. Returns the updated `paths_changed` and whether the
/// edit committed.
fn quest_folder_row(ui: &Ui, session: &mut Session, mut paths_changed: bool) -> (bool, bool) {
    ui.text("Folder");
    ui.set_next_item_width(-1.0);
    let folder_edited = ui
        .input_text(
            "##quester-path-folder",
            &mut session.quester_paths_folder_edit,
        )
        .build();
    if folder_edited {
        session.quester_paths_folder_dirty = true;
    }
    let mut folder_committed = false;
    if ui.is_item_deactivated_after_edit() {
        folder_committed = true;
        paths_changed |= Path::new(&session.quester_paths_folder_edit)
            != session.quester_paths.settings().folder();
        if !paths_changed {
            session.quester_paths_folder_dirty = false;
        }
    }
    (paths_changed, folder_committed)
}

/// The Reload button: drawn disabled with a wait tooltip while a Path reload
/// runs; otherwise returns whether it was clicked.
fn quest_reload_button(ui: &Ui, path_reload_running: bool) -> bool {
    if path_reload_running {
        let _disabled = ui.begin_disabled();
        ui.button(frontend_core::RELOAD_PATHS_LABEL);
        ui.set_item_tooltip("Wait for the current Path reload to finish.");
        return false;
    }
    ui.button(frontend_core::RELOAD_PATHS_LABEL)
}

/// Why a selected Loaded card is not in the library: its catalog has not been
/// read yet (or could not be), versus a card that is simply missing. Shared by
/// the Script prefs hint and the parameters rail so neither calls a card that
/// was never loaded "no parameters".
#[cfg(feature = "js")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MissingCard {
    CatalogUnavailable,
    CardUnavailable,
}

#[cfg(feature = "js")]
impl MissingCard {
    pub(super) fn of(session: &Session, source: CardSource) -> Self {
        if source == CardSource::Catalog && !session.scripts.catalog_filled() {
            Self::CatalogUnavailable
        } else {
            Self::CardUnavailable
        }
    }

    pub(super) fn prefs_hint(self) -> &'static str {
        match self {
            Self::CatalogUnavailable => "script catalog unavailable",
            Self::CardUnavailable => "selected script parameters unavailable",
        }
    }

    fn rail_text(self) -> &'static str {
        match self {
            Self::CatalogUnavailable => "(script catalog unavailable)",
            Self::CardUnavailable => "(parameters unavailable)",
        }
    }
}

/// The parameters rail's placeholder when there are no rows to list, else
/// `None` (the rail then lists the selected card's merged settings).
pub(super) fn parameters_rail_placeholder(session: &Session) -> Option<&'static str> {
    let Some(sel) = &session.script_sel else {
        return Some("(no script selected)");
    };
    if sel.compiled_id().is_none() {
        if let Some(card) = session.scripts.browse_card(sel) {
            if card.schema().is_empty() {
                return Some("(no parameters)");
            }
            return None;
        }
        #[cfg(feature = "js")]
        if let Some((source, _)) = sel.loaded_card() {
            return Some(MissingCard::of(session, source).rail_text());
        }
        return Some("(parameters unavailable)");
    }
    let id = sel.compiled_id()?;
    match session
        .scripts
        .compiled_schema(&session.core, session.focused_name().as_deref(), id)
    {
        frontend_core::scripts::SchemaView::Unavailable(_) => Some("(parameters unavailable)"),
        frontend_core::scripts::SchemaView::Ready { fields, .. } if fields.is_empty() => {
            Some("(no parameters)")
        }
        frontend_core::scripts::SchemaView::Ready { .. } => None,
    }
}

/// Tooltip when Script prefs is disabled (empty schema, unavailable card, or no selection).
fn script_prefs_disabled_hint(session: &Session) -> Option<&'static str> {
    let Some(sel) = &session.script_sel else {
        return Some("select a script first");
    };
    if let Some(id) = sel.compiled_id() {
        return match session.scripts.compiled_schema(
            &session.core,
            session.focused_name().as_deref(),
            id,
        ) {
            frontend_core::scripts::SchemaView::Unavailable(reason) => Some(reason),
            frontend_core::scripts::SchemaView::Ready { fields, .. } if fields.is_empty() => {
                Some("selected script has no parameters")
            }
            frontend_core::scripts::SchemaView::Ready { .. } => None,
        };
    }
    if let Some(card) = session.scripts.browse_card(sel) {
        return if card.schema().is_empty() {
            Some("selected script has no parameters")
        } else {
            None
        };
    }
    #[cfg(feature = "js")]
    if let Some((source, _)) = sel.loaded_card() {
        return Some(MissingCard::of(session, source).prefs_hint());
    }
    Some("selected script parameters unavailable")
}

/// Under WalkTo, above profile: two rows — General/Nav then Loadouts/Script prefs.
pub(super) fn slot_config_row(ui: &Ui, session: &mut Session) {
    let avail = ui.content_region_avail()[0];
    for row in [CONFIG_HOST_ROW, CONFIG_SCRIPT_ROW] {
        let cells = scaled_button_cells_min(ui, avail, row.len(), CONFIG_MIN);
        for (i, &(w, same_line)) in cells.iter().enumerate() {
            if same_line {
                gap_line(ui);
            }
            slot_config_button(ui, session, row[i], w);
        }
    }
}

/// One config button: opens its window when clicked; Servers and Loadouts
/// also seed their first action on a fresh open, and Script prefs draws a
/// mock button with the disabled hint while no card is editable.
fn slot_config_button(ui: &Ui, session: &mut Session, label: &str, w: f32) {
    match label {
        "General config" => {
            if ui.button_with_size("General config", [w, 0.0]) {
                session.open_window(PanelWindow::GeneralConfig);
            }
            ui.set_item_tooltip("slot render + global cadence / capture");
        }
        "Nav config" => {
            if ui.button_with_size("Nav config", [w, 0.0]) {
                session.open_window(PanelWindow::NavConfig);
            }
            ui.set_item_tooltip("nav debug paints and labels");
        }
        "Servers" => {
            if ui.button_with_size("Servers", [w, 0.0]) && session.open_window(PanelWindow::Servers)
            {
                crate::servers::sync_from_roster(session);
            }
            ui.set_item_tooltip("edit saved server profiles and add presets");
        }
        "Loadouts" => {
            // Only a closed Loadouts starts on the first preset; an
            // open one keeps its selection and unsaved draft.
            if ui.button_with_size("Loadouts", [w, 0.0])
                && session.open_window(PanelWindow::Loadouts)
            {
                crate::loadouts::select(session, 0);
            }
            ui.set_item_tooltip("equipment and inventory presets");
        }
        "Script prefs" => slot_script_prefs_button(ui, session, w),
        _ => {}
    }
}

/// The Script prefs button: a mock with the disabled hint while no card is
/// editable, otherwise the window opener.
fn slot_script_prefs_button(ui: &Ui, session: &mut Session, w: f32) {
    if let Some(hint) = script_prefs_disabled_hint(session) {
        mock_button(ui, "Script prefs", hint, [w, 0.0]);
    } else {
        if ui.button_with_size("Script prefs", [w, 0.0]) {
            session.open_window(PanelWindow::ScriptPrefs);
        }
        ui.set_item_tooltip("script parameter editors");
    }
}

/// Parameter editing is enabled for compat cards with a settings schema.
fn edit_parameters_enabled() -> bool {
    true
}
