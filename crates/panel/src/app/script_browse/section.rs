//! The side panel's script section: the selected-script heading, the Browse /
//! Load / Reload action row, the Start / Pause / Stop run controls and the
//! script status readout, all under the rs2b0t disable rules.

use super::super::*;

#[cfg(any(feature = "js", feature = "luau"))]
fn load_script_tooltip(session: &Session) -> &'static str {
    match (
        cfg!(feature = "js"),
        frontend_core::luau_prefs::enabled(&session.preferences),
    ) {
        (true, true) => "load a JavaScript, TypeScript, or Luau script file",
        (true, false) => "load an out-of-tree JS bot file (native tick or defineBot)",
        (false, true) => "load an out-of-tree Luau script file",
        (false, false) => "load an out-of-tree script file",
    }
}

/// The selected script's display name, or `(none)` when nothing is selected.
/// A loaded card contributes its display name; otherwise the selection's own
/// label is used.
fn selected_script_name(session: &Session) -> String {
    let Some(sel) = session.script_sel.as_ref() else {
        return "(none)".to_string();
    };
    match session.scripts.browse_card(sel) {
        Some(card) => card.display_name().to_owned(),
        None => sel.label().to_owned(),
    }
}

/// The heading row: the selected script's name, its tooltip, the pending
/// marker and — on JS builds — the in-flight transpile line.
fn script_heading(ui: &Ui, session: &Session) {
    ui.text_colored(ACCENT, selected_script_name(session));
    if let Some(sel) = &session.script_sel {
        ui.set_item_tooltip(sel.label());
    }
    if session.heading_is_pending() {
        ui.same_line();
        ui.text_disabled("(pending)");
    }
    #[cfg(feature = "js")]
    script_transpile_heading(ui, session);
}

#[cfg(feature = "js")]
fn script_transpile_heading(ui: &Ui, session: &Session) {
    if let (Some((source, sel_name)), Some(front)) = (
        session
            .script_sel
            .as_ref()
            .and_then(ScriptChoice::loaded_card),
        session.transpile_front(),
    ) {
        if let Some(line) = card_transpile_label(
            Some(front),
            source,
            sel_name,
            session.transpile_progress().0,
            session.transpile_progress().1,
        ) {
            ui.same_line();
            ui.text_disabled(line);
        }
    }
}

/// The Browse / Load / Reload row. Browse opens the picker; Load (JS/Luau)
/// opens the script file browser; Reload (JS) re-hashes and re-transpiles the
/// selected script, with a confirm step and a Cancel while it validates.
fn script_action_row(ui: &Ui, session: &mut Session, state: ScriptRunState) {
    let active = script_active(state);
    let avail = ui.content_region_avail()[0];
    #[cfg(any(feature = "js", feature = "luau"))]
    let (w, stack) = scaled_button_row_layout(ui, avail, if cfg!(feature = "js") { 3 } else { 2 });
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let (w, _stack) = scaled_button_row_layout(ui, avail, 1);
    {
        let _browse = if active {
            Some(ui.begin_disabled())
        } else {
            None
        };
        if ui.button_with_size("Browse…", [w, 0.0]) {
            session.open_window(PanelWindow::Browse);
            #[cfg(feature = "js")]
            session.on_script_browse_open();
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        ui.set_item_tooltip("pick a compiled or loaded script");
        #[cfg(not(any(feature = "js", feature = "luau")))]
        ui.set_item_tooltip("pick a compiled script");
    }
    #[cfg(any(feature = "js", feature = "luau"))]
    script_load_button(ui, session, w, state, stack);
    #[cfg(feature = "js")]
    script_reload_button(ui, session, w, avail, stack);
}

#[cfg(any(feature = "js", feature = "luau"))]
fn script_load_button(ui: &Ui, session: &mut Session, w: f32, state: ScriptRunState, stack: bool) {
    let active = script_active(state);
    if !stack {
        gap_line(ui);
    }
    {
        let _load = if active {
            Some(ui.begin_disabled())
        } else {
            None
        };
        if ui.button_with_size("Load", [w, 0.0]) {
            #[cfg(feature = "js")]
            session.fill_rs2b0t_cards_once();
            session.open_script_load_browser();
        }
        ui.set_item_tooltip(load_script_tooltip(session));
    }
}

#[cfg(feature = "js")]
fn script_reload_button(ui: &Ui, session: &mut Session, w: f32, avail: f32, stack: bool) {
    if !stack {
        gap_line(ui);
    }
    let confirming = session.script_reload_confirmation_pending();
    let pending = session.reload_validation_pending();
    {
        let _pending = pending.then(|| ui.begin_disabled());
        let label = if pending {
            "Reloading…"
        } else if confirming {
            "Confirm"
        } else {
            "Reload"
        };
        if ui.button_with_size(label, [w, 0.0]) {
            session.begin_script_reload_clicked();
        }
    }
    ui.set_item_tooltip(if pending {
        "preparing and validating candidate script off the UI thread"
    } else if confirming {
        "confirm reload: restart listed running bots and stop listed paused bots"
    } else {
        "hash source and supported siblings; unchanged skips transpile"
    });
    if (confirming || pending) && ui.button_with_size("Cancel reload", [avail, 0.0]) {
        session.cancel_reload();
    }
}

/// The Start / Pause / Stop row. Each is disabled by the rs2b0t rules: Start
/// while a script holds the slot, Pause/Resume only while Running or Paused,
/// Stop only while active (or with a queued start waiting).
fn script_run_row(ui: &Ui, session: &mut Session, state: ScriptRunState) {
    let active = script_active(state);
    let paused = state == ScriptRunState::Paused;
    let (sw, sstack) = scaled_button_row_layout(ui, ui.content_region_avail()[0], SCRIPT_ROW.len());
    {
        let _start = if active {
            Some(ui.begin_disabled())
        } else {
            None
        };
        if ui.button_with_size("Start", [sw, 0.0]) {
            session.script_start_selected();
        }
    }
    if !sstack {
        gap_line(ui);
    }
    {
        let _pause = if script_pause_enabled(state) {
            None
        } else {
            Some(ui.begin_disabled())
        };
        if ui.button_with_size(if paused { "Resume" } else { "Pause" }, [sw, 0.0]) {
            session.script_toggle_pause();
        }
    }
    if !sstack {
        gap_line(ui);
    }
    {
        let queued = session
            .core
            .selected()
            .is_some_and(|name| session.scripts.start_waiting(name));
        let _stop = if script_stop_enabled(state) || queued {
            None
        } else {
            Some(ui.begin_disabled())
        };
        if ui.button_with_size("Stop", [sw, 0.0]) {
            session.script_stop();
        }
    }
}

/// The status readout: the native status (with its reason and detail rows) when
/// the slot reports one, otherwise the last error or the plain status; then the
/// walk-risk row when the focused slot has one.
fn script_status_readout(ui: &Ui, session: &Session, state: ScriptRunState) {
    let native = session
        .core
        .fleet_view()
        .detail()
        .and_then(|detail| detail.native_status());
    let status = frontend_core::views::script_status_label(state, native);
    if let Some(native) = native {
        kv_row(ui, "status", status);
        if let Some(reason) = frontend_core::views::script_status_reason(native) {
            ui.text_wrapped(reason.as_str());
            full_reason(ui, reason, "script-reason");
        }
        for (label, value) in frontend_core::views::script_status_rows(native) {
            kv_row(ui, label, value);
        }
    } else {
        match session.focused_script_last_error() {
            Some(err) => kv_row(
                ui,
                "status",
                &format!("{status}: {}", frontend_core::notice_line(&err)),
            ),
            None => kv_row(ui, "status", status),
        }
    }
    if let Some(reason) = session
        .core
        .fleet_view()
        .detail()
        .and_then(|detail| detail.walk_risk())
    {
        kv_row(ui, "Walk risk", reason);
    }
}

/// Script controls with the rs2b0t disable rules. `active` = Running|Paused|Stopping: Start and
/// Browse are disabled while a script holds the slot; Pause/Resume only while Running or Paused;
/// Stop only while active and not already Stopping. JS builds add Reload; JS/Luau add Load.
pub(crate) fn script_section(ui: &Ui, session: &mut Session) {
    if !section_open(ui, session, "script") {
        return;
    }
    let state = session.focused_script_state();
    let active = script_active(state);
    script_heading(ui, session);
    script_parameter_draft_recovery(ui, session);
    script_action_row(ui, session, state);
    quester_start_zone_disclosure(ui, session, active);
    script_run_row(ui, session, state);
    script_status_readout(ui, session, state);
}

fn quester_start_zone_disclosure(ui: &Ui, session: &mut Session, active: bool) {
    let selected = session
        .script_sel
        .as_ref()
        .and_then(ScriptChoice::compiled_id)
        == Some(frontend_core::scripts::CompiledCardId::QUESTER);
    if !selected {
        session.scripts.clear_quester_start_zones();
        return;
    }
    if active {
        return;
    }
    let profile = session.core.selected();
    session
        .scripts
        .refresh_quester_start_zones(&session.core, profile);
    ui.spacing();
    ui.separator();
    ui.text_colored(ACCENT, frontend_core::scripts::START_ZONE_SCOPE_TITLE);
    match session.scripts.quester_start_zone_view() {
        Some(Ok(zones)) => {
            if let Some(warning) = zones.unqualified_warning() {
                let _color = ui.push_style_color(StyleColor::Text, WARN);
                ui.text_wrapped(warning);
            }
            ui.text_wrapped(zones.notice());
            if !zones.is_empty() {
                ui.text_disabled(frontend_core::scripts::START_ZONE_PANEL_SCROLL_HINT);
                for scope in &zones.scopes {
                    ui.text_colored(ACCENT, scope.display_label.as_str());
                    for zone in &scope.zones {
                        ui.text_wrapped(zone.display_label.as_str());
                        ui.text_disabled("Guide reason:");
                        ui.text_wrapped(zone.reason.as_str());
                    }
                }
            }
        }
        Some(Err(reason)) => {
            ui.text_wrapped(frontend_core::scripts::START_ZONE_UNAVAILABLE_NOTICE);
            ui.text_wrapped(reason);
        }
        None => {}
    }
}
