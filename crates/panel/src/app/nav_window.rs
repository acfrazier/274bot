//! Navigation settings window and routing feedback.

use super::*;

/// The pending or failed state of the routing permissions, one line per
/// setting that has one, named by its label (the group's checkboxes and the
/// Danger routing drop-down).
fn routing_feedback(ui: &Ui, session: &mut Session) {
    use frontend_core::{NavPreference as N, Setting};
    let rows = [
        (
            frontend_core::GLOBAL_PERMISSION_LABELS[0].1,
            Setting::Nav(N::AllowTeleports),
        ),
        (
            frontend_core::GLOBAL_PERMISSION_LABELS[1].1,
            Setting::Nav(N::AllowWilderness),
        ),
        (
            frontend_core::GLOBAL_PERMISSION_LABELS[2].1,
            Setting::Nav(N::AllowBankFetch),
        ),
        (
            frontend_core::PREREQ_PERMISSION_LABELS[0].1,
            Setting::Nav(N::AllowPrereqDialogue),
        ),
        (
            frontend_core::PREREQ_PERMISSION_LABELS[1].1,
            Setting::Nav(N::AllowQuestStart),
        ),
        (
            frontend_core::GLOBAL_PERMISSION_LABELS[3].1,
            Setting::DangerRouting,
        ),
    ];
    for (label, setting) in rows {
        match session.core.setting_status(setting) {
            SettingStatus::Saved => {}
            SettingStatus::Pending => {
                let line = labelled(&mut session.feedback_scratch, label, "saving…");
                ui.text_disabled(line);
            }
            SettingStatus::Failed(text) => {
                let line = labelled(&mut session.feedback_scratch, label, text);
                let _color = ui.push_style_color(StyleColor::Text, session.ui.chrome.error_rgba());
                ui.text_wrapped(line);
            }
        }
    }
}

/// `label: text`, composed in `scratch`: the buffer keeps its capacity, so a
/// line of a size it has held builds nothing.
fn labelled<'a>(scratch: &'a mut String, label: &str, text: &str) -> &'a str {
    scratch.clear();
    scratch.push_str(label);
    scratch.push_str(": ");
    scratch.push_str(text);
    scratch
}

/// Routing group of the Nav config window: global routing permissions and the Danger routing
/// drop-down (full width, so level names never clip at the docked 330 px panel).
fn routing_group(ui: &Ui, nav: &mut crate::nav_settings::NavSettings) -> bool {
    let mut changed = false;
    ui.text_colored(ACCENT, "Routing");
    {
        let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
        ui.text_wrapped(frontend_core::ROUTING_SCOPE_NOTE);
    }
    changed |= routing_permission(
        ui,
        frontend_core::GLOBAL_PERMISSION_LABELS[0].1,
        &mut nav.allow_teleports,
        "Global routing permission for every walk.",
    );
    changed |= routing_permission(
        ui,
        frontend_core::GLOBAL_PERMISSION_LABELS[1].1,
        &mut nav.allow_wilderness,
        "Global routing permission. rs2b0t-compatible scripts always allow wilderness and bank fetch.",
    );
    changed |= routing_permission(
        ui,
        frontend_core::GLOBAL_PERMISSION_LABELS[2].1,
        &mut nav.allow_bank_fetch,
        "BankBudget fetch is available to manual WalkTo only. rs2b0t-compatible scripts always allow wilderness and bank fetch.",
    );
    ui.same_line();
    ui.text_disabled(frontend_core::BANK_FETCH_PERMISSION_SCOPE);
    {
        let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
        ui.text_wrapped(frontend_core::PREREQ_SCOPE_NOTE);
    }
    changed |= routing_permission(
        ui,
        frontend_core::PREREQ_PERMISSION_LABELS[0].1,
        &mut nav.allow_prereq_dialogue,
        "Global permission for walks to run dialogue steps. The script's own grant also allows it; only a per-request Forbid narrows it.",
    );
    changed |= routing_permission(
        ui,
        frontend_core::PREREQ_PERMISSION_LABELS[1].1,
        &mut nav.allow_quest_start,
        "Global permission for walks to start quests. The script's own grant also allows it; only a per-request Forbid narrows it.",
    );
    changed |= danger_routing_combo(ui, nav);
    let danger_level = nav.danger_level();
    if danger_level == frontend_core::DangerLevel::Always {
        let _warning = ui.push_style_color(StyleColor::Text, ERROR);
        ui.text_wrapped(frontend_core::GLOBAL_DANGER_WARNING);
    }
    changed
}

/// One global routing permission checkbox with its tooltip. Returns whether
/// the operator changed it.
fn routing_permission(ui: &Ui, label: &str, checked: &mut bool, tooltip: &str) -> bool {
    let changed = ui.checkbox(label, checked);
    ui.set_item_tooltip(tooltip);
    changed
}

/// The Danger routing drop-down (full width, so level names never clip at
/// the docked 330 px panel). Returns whether the stored level changed.
fn danger_routing_combo(ui: &Ui, nav: &mut crate::nav_settings::NavSettings) -> bool {
    let danger_level = nav.danger_level();
    ui.text(frontend_core::GLOBAL_PERMISSION_LABELS[3].1);
    ui.set_next_item_width(-1.0);
    let danger_combo = ui.begin_combo("##danger-routing", danger_level.label());
    ui.set_item_tooltip(frontend_core::danger_routing_tooltip(danger_level));
    let mut changed = false;
    if let Some(_open) = danger_combo {
        for level in frontend_core::walk_permissions::DANGER_ROUTING_LEVELS {
            let selected = level == danger_level;
            let picked = ui
                .selectable_config(level.label())
                .selected(selected)
                .build();
            ui.set_item_tooltip(frontend_core::danger_routing_tooltip(level));
            if picked {
                changed |= choose_danger_level(nav, level);
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
    changed
}

/// Stores a level picked from the Danger routing drop-down. Returns whether the stored level
/// changed; the caller persists the Nav config.
fn choose_danger_level(
    nav: &mut crate::nav_settings::NavSettings,
    level: frontend_core::DangerLevel,
) -> bool {
    if nav.danger_level() == level {
        return false;
    }
    nav.set_danger_level(level);
    true
}

/// Nav config window: Routing, Display, Path paint (only while the path is shown), and Debug.
/// Preference edits write `session.ui.nav` through the checked shared-preferences writer; the
/// pause toggle also updates the host policy immediately.
pub(super) fn nav_settings_window(ui: &Ui, session: &mut Session) {
    let window = PanelWindow::NavConfig;
    if !session.nav_settings_open {
        return;
    }
    session.refresh_walk_permissions();
    let mut open = true;
    let panel_class = panel_window_class();
    ui.set_next_window_class(&panel_class);
    let focus = session.take_window_focus(window);
    ui.window(&dock_window_keys().nav)
        .focused(focus)
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE)
        .size(scale_size(ui, [360.0, 480.0]), Condition::FirstUseEver)
        .build(|| nav_settings_window_body(ui, session));
    session.nav_settings_open = open;
}

/// The Nav config window body: the edited copy of the shared preferences,
/// each group in order, then the commit when anything changed.
fn nav_settings_window_body(ui: &Ui, session: &mut Session) {
    preferences_state_line(ui, session);
    let previous_nav = session.ui.nav.clone();
    let mut nav = previous_nav.clone();
    let mut changed = false;
    changed |= routing_group(ui, &mut nav);
    routing_feedback(ui, session);
    changed |= script_scope_notice(ui, session, &mut nav);
    changed |= nav_pause_row(ui, session, &mut nav);
    changed |= nav_display_group(ui, &mut nav);
    changed |= nav_debug_group(ui, &mut nav);
    walkto_map_group(ui, session);
    panel_member_feedback_line(ui, session, &["nav"]);
    if changed {
        commit_nav_feedback(session, &previous_nav, nav);
    }
}

/// The walk-permissions script-scope notice, dismissed once by the operator.
fn script_scope_notice(
    ui: &Ui,
    session: &mut Session,
    nav: &mut crate::nav_settings::NavSettings,
) -> bool {
    if nav.script_scope_notice_ack {
        return false;
    }
    ui.separator();
    ui.text_wrapped(frontend_core::SCRIPT_SCOPE_NOTICE);
    let mut changed = false;
    if ui.button("Dismiss walk permissions notice") {
        nav.script_scope_notice_ack = true;
        changed = true;
    }
    setting_feedback_line(
        ui,
        session,
        Setting::Nav(frontend_core::NavPreference::ScriptScopeNoticeAck),
    );
    changed
}

/// The pause toggle: the checked shared-preferences writer also updates the
/// host policy immediately.
fn nav_pause_row(
    ui: &Ui,
    session: &mut Session,
    nav: &mut crate::nav_settings::NavSettings,
) -> bool {
    let mut changed = false;
    if ui.checkbox(
        "Pause script on manual movement",
        &mut nav.pause_script_on_manual_walk_abort,
    ) {
        changed = true;
    }
    setting_feedback_line(
        ui,
        session,
        Setting::Nav(frontend_core::NavPreference::PauseScriptOnManualWalkAbort),
    );
    changed
}

/// The Display group: the nav path toggle; Path paint only shows while the
/// path is shown.
fn nav_display_group(ui: &Ui, nav: &mut crate::nav_settings::NavSettings) -> bool {
    ui.spacing();
    ui.text_colored(ACCENT, "Display");
    let mut changed = false;
    if ui.checkbox("show nav path", &mut nav.show_nav_path) {
        changed = true;
    }
    if nav.show_nav_path {
        ui.spacing();
        ui.text_colored(ACCENT, "Path paint");
        changed |= nav_color_field(ui, "path", &mut nav.color_path);
        changed |= nav_color_field(ui, "transport", &mut nav.color_transport);
        changed |= nav_color_field(ui, "click", &mut nav.color_click);
        changed |= nav_color_field(ui, "text", &mut nav.color_text);
        if ui.checkbox("hop labels", &mut nav.hop_labels) {
            changed = true;
        }
        if ui.input_int("hop label px", &mut nav.hop_label_px) {
            nav.hop_label_px = clamp_hop_label_px(nav.hop_label_px);
            changed = true;
        }
        if ui.checkbox("camera follow", &mut nav.camera_follow) {
            changed = true;
        }
    }
    changed
}

/// The Debug group: collision fill, NSEW labels, client trail and component
/// flood, each with its paint colour.
fn nav_debug_group(ui: &Ui, nav: &mut crate::nav_settings::NavSettings) -> bool {
    ui.spacing();
    ui.text_colored(ACCENT, "Debug");
    let mut changed = false;
    if ui.checkbox("collision fill", &mut nav.collision_fill) {
        changed = true;
    }
    changed |= nav_color_field(ui, "collision", &mut nav.color_collision);
    if ui.checkbox("NSEW labels", &mut nav.nsew_labels) {
        changed = true;
    }
    if ui.checkbox("client trail", &mut nav.client_trail) {
        changed = true;
    }
    changed |= nav_color_field(ui, "client", &mut nav.color_client);
    changed |= nav_color_field(ui, "client run-alt", &mut nav.color_client_run_alt);
    if ui.checkbox("component flood", &mut nav.component_flood) {
        changed = true;
    }
    changed
}

/// The WalkTo map group: the ask-before-baking terrain choice.
fn walkto_map_group(ui: &Ui, session: &mut Session) {
    ui.spacing();
    ui.text_colored(ACCENT, "WalkTo map");
    let mut ask = session.map_bake_shown() == frontend_core::MapBakeChoice::Ask;
    if ui.checkbox("ask before baking terrain", &mut ask) {
        session.set_map_bake_choice(if ask {
            frontend_core::MapBakeChoice::Ask
        } else {
            frontend_core::MapBakeChoice::Always
        });
    }
    setting_feedback_line(ui, session, Setting::MapBake);
}

/// The commit result as the window shows it: a stale Nav config error clears,
/// a fresh one latches, and the permissions refresh either way.
fn commit_nav_feedback(
    session: &mut Session,
    previous_nav: &crate::nav_settings::NavSettings,
    nav: crate::nav_settings::NavSettings,
) {
    let result = commit_nav_settings(session, previous_nav, nav);
    match result {
        Ok(()) => {
            if session
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("Nav config: "))
            {
                session.clear_message();
            }
            session.refresh_walk_permissions();
        }
        Err(error) => {
            session.error = Some(format!("Nav config: {error}"));
        }
    }
}

/// Commit an edited Nav config: every operator preference that changed
/// is its own command (`SetNavPreference`, `SetDangerLevel`); panel-owned
/// presentation values submit only their changed members.
fn commit_nav_settings(
    session: &mut Session,
    before: &crate::nav_settings::NavSettings,
    after: crate::nav_settings::NavSettings,
) -> Result<(), String> {
    use frontend_core::NavPreference as P;
    let mut failure = None;
    let mut submit = |session: &mut Session, command: OperatorCommand| {
        if let Some(submitted) = session.submit(command, Targets::Application) {
            if let Some(error) = session.core.command_failure(submitted.request()) {
                failure.get_or_insert(error.to_string());
            }
        }
    };
    let flags = [
        (
            P::AllowTeleports,
            "allow_teleports",
            before.allow_teleports,
            after.allow_teleports,
        ),
        (
            P::AllowWilderness,
            "allow_wilderness",
            before.allow_wilderness,
            after.allow_wilderness,
        ),
        (
            P::AllowBankFetch,
            "allow_bank_fetch",
            before.allow_bank_fetch,
            after.allow_bank_fetch,
        ),
        (
            P::AllowPrereqDialogue,
            "allow_prereq_dialogue",
            before.allow_prereq_dialogue,
            after.allow_prereq_dialogue,
        ),
        (
            P::AllowQuestStart,
            "allow_quest_start",
            before.allow_quest_start,
            after.allow_quest_start,
        ),
        (
            P::ScriptScopeNoticeAck,
            "script_scope_notice_ack",
            before.script_scope_notice_ack,
            after.script_scope_notice_ack,
        ),
        (
            P::PauseScriptOnManualWalkAbort,
            "pause_script_on_manual_walk_abort",
            before.pause_script_on_manual_walk_abort,
            after.pause_script_on_manual_walk_abort,
        ),
        (
            P::ShowSpecialAreas,
            "show_special_areas",
            before.show_special_areas,
            after.show_special_areas,
        ),
    ];
    for (preference, key, was, now) in flags {
        if was != now {
            session.remember_nav_preference(key, now);
            submit(session, OperatorCommand::SetNavPreference(preference, now));
        }
    }
    if before.danger_level() != after.danger_level() {
        session.remember_nav_preference("allow_danger_zones", after.allow_danger_zones);
        submit(
            session,
            OperatorCommand::SetDangerLevel(after.danger_level()),
        );
    }

    // The view takes the change before the panel-owned members are saved:
    // a save that fails at once (a refused store) then puts the saved value
    // back, and nothing here writes over it.
    session.route_through_zones =
        frontend_core::WalkGlobalsView::new(after.walk_globals(), after.script_scope_notice_ack)
            .danger_this_walk(session.route_through_zones);
    session.ui.nav = after.clone();
    persist_panel_nav_members(session, &mut failure, before, &after);

    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// The panel-owned presentation members: each changed member saves on its
/// own; a refused store keeps the first failure.
fn persist_panel_nav_members(
    session: &mut Session,
    failure: &mut Option<String>,
    before: &crate::nav_settings::NavSettings,
    after: &crate::nav_settings::NavSettings,
) {
    macro_rules! persist_panel_nav_member {
        ($field:ident) => {
            if before.$field != after.$field {
                if let Err(error) =
                    session.persist_panel_serializable(&["nav", stringify!($field)], &after.$field)
                {
                    failure.get_or_insert(error);
                }
            }
        };
    }
    persist_panel_nav_member!(show_nav_path);
    persist_panel_nav_member!(hop_labels);
    persist_panel_nav_member!(hop_label_px);
    persist_panel_nav_member!(color_path);
    persist_panel_nav_member!(color_transport);
    persist_panel_nav_member!(color_click);
    persist_panel_nav_member!(color_text);
    persist_panel_nav_member!(collision_fill);
    persist_panel_nav_member!(nsew_labels);
    persist_panel_nav_member!(client_trail);
    persist_panel_nav_member!(color_collision);
    persist_panel_nav_member!(color_client);
    persist_panel_nav_member!(color_client_run_alt);
    persist_panel_nav_member!(component_flood);
    persist_panel_nav_member!(camera_follow);
}

/// Nav paint colour: imgui color-edit (preview square opens the picker)
/// plus hex display. The stored string stays `#RRGGBB`.
fn nav_color_field(ui: &Ui, label: &str, color: &mut String) -> bool {
    let [r, g, b] = crate::nav_settings::parse_html_color(color, [0xff, 0xff, 0xff]);
    let mut rgb = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0];
    ui.set_next_item_width(scale_px(ui, 148.0));
    let edited = ui
        .color_edit3_config(format!("{label}##nav-color-{label}"), &mut rgb)
        .display_mode(ColorDisplayMode::Hex)
        .build();
    if edited {
        *color = format!(
            "#{:02X}{:02X}{:02X}",
            (rgb[0] * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb[1] * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb[2] * 255.0).round().clamp(0.0, 255.0) as u8
        );
    }
    edited
}
