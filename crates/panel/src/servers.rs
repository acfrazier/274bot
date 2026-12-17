//! Native server-roster editor window (S9e, C6 parity).
//!
//! Every mutation stages its input on [`frontend_core::OperatorSession`] and
//! submits `AddServer`, `AddServerPreset`, `EditServer`, or `RemoveServer`
//! through the command seam. The write runs asynchronously on the single
//! SQLite writer thread and settles in `OperatorSession::poll`, so this window
//! never blocks a panel frame.

use dear_imgui_rs::{Condition, Ui};
use frontend_core::command::ServerCommand;
use frontend_core::server_roster::{
    find_profile, LaunchProfile, LaunchTransport, ServerRoster, StoreVersion,
};
use frontend_core::{OperatorCommand, Targets};

use crate::session::{PanelWindow, Session};

/// The panel Servers window's form buffers: the shared roster editor draft.
pub use frontend_core::server_roster::ServerEditorDraft as ServerEditorUi;

/// Sync the editor form from the latest durable snapshot when opened or when
/// the durable roster version changes.
pub fn sync_from_roster(session: &mut Session) {
    if let Some(roster) = session.core.server_roster().cloned() {
        session.servers_ui.sync_if_version_changed(&roster);
    }
}

/// Select `name` from the saved roster into the panel form buffers.
pub fn select(session: &mut Session, name: &str) {
    let Some(roster) = session.core.server_roster() else {
        return;
    };
    let Some(profile) = find_profile(roster, name) else {
        return;
    };
    let version = roster.version();
    session.servers_ui.synced_version = Some(version);
    session.servers_ui.load_profile(&profile);
}

fn expected_version(session: &mut Session) -> Option<StoreVersion> {
    let version = session
        .servers_ui
        .synced_version
        .or_else(|| session.core.server_roster().map(ServerRoster::version));
    if version.is_none() {
        session.servers_ui.form_error = Some("server roster is still loading".into());
    }
    version
}

/// Queue adding a custom server profile through the shared command seam.
pub fn add_custom(session: &mut Session, profile: LaunchProfile) -> bool {
    let Some(expected) = expected_version(session) else {
        return false;
    };
    session.core.stage_add_server(expected, profile);
    session
        .submit(
            OperatorCommand::Server(ServerCommand::AddServer),
            Targets::Application,
        )
        .is_some()
}

/// Queue adding a shipped preset by name through the shared command seam.
pub fn add_preset(session: &mut Session, preset: &str) -> bool {
    let Some(expected) = expected_version(session) else {
        return false;
    };
    session.core.stage_add_server_preset(expected, preset);
    session
        .submit(
            OperatorCommand::Server(ServerCommand::AddServerPreset),
            Targets::Application,
        )
        .is_some()
}

/// Queue replacing `target` with `profile` through the shared command seam.
pub fn edit_server(session: &mut Session, target: &str, profile: LaunchProfile) -> bool {
    let Some(expected) = expected_version(session) else {
        return false;
    };
    session.core.stage_edit_server(expected, target, profile);
    session
        .submit(
            OperatorCommand::Server(ServerCommand::EditServer),
            Targets::Application,
        )
        .is_some()
}

/// Queue removing `target` from the saved roster through the shared command seam.
pub fn remove_server(session: &mut Session, target: &str) -> bool {
    let Some(expected) = expected_version(session) else {
        return false;
    };
    session.core.stage_remove_server(expected, target);
    session
        .submit(
            OperatorCommand::Server(ServerCommand::RemoveServer),
            Targets::Application,
        )
        .is_some()
}

/// Draw the non-modal Servers editor window. Never blocks on SQLite I/O.
pub fn window(ui: &Ui, session: &mut Session) {
    if !session.servers_open {
        return;
    }
    sync_from_roster(session);
    crate::app::focus_if_requested(ui, session, PanelWindow::Servers);
    let mut open = session.servers_open;
    ui.window(PanelWindow::Servers.title())
        .opened(&mut open)
        .size([520.0, 440.0], Condition::FirstUseEver)
        .build(|| {
            let pending = session.core.server_roster_pending();
            roster_status_lines(ui, session, pending);
            ui.separator();
            if let Some(name) = roster_pick_list(ui, session) {
                select(session, &name);
            }
            ui.separator();
            server_form_fields(ui, session);
            server_actions(ui, session, pending);
        });
    session.servers_open = open;
}

/// The roster version / loading / pending / status / error lines above the
/// roster list.
fn roster_status_lines(ui: &Ui, session: &Session, pending: bool) {
    match session.core.server_roster() {
        Some(roster) => {
            ui.text(format!(
                "Saved roster v{} ({} servers) — edits apply on next selection.",
                roster.version().get(),
                roster.servers().servers.len()
            ));
        }
        None => {
            ui.text("Server profiles are still loading...");
        }
    }
    if pending {
        ui.text("Saving server roster...");
    }
    if let Some(status) = session.core.server_roster_status() {
        ui.text_wrapped(status);
    }
    if let Some(error) = session
        .servers_ui
        .form_error
        .as_deref()
        .or_else(|| session.core.server_roster_error())
    {
        ui.text_wrapped(format!("Error: {error}"));
    }
}

/// The saved roster's server names, in roster order.
fn roster_names(session: &Session) -> Vec<String> {
    let Some(roster) = session.core.server_roster() else {
        return Vec::new();
    };
    roster
        .servers()
        .servers
        .iter()
        .map(|p| p.name.clone())
        .collect()
}

/// The roster name list; returns the name the operator picked, if any.
fn roster_pick_list(ui: &Ui, session: &Session) -> Option<String> {
    let names = roster_names(session);
    let mut pick = None;
    for name in &names {
        let selected = session
            .servers_ui
            .selected
            .as_deref()
            .is_some_and(|cur| cur.eq_ignore_ascii_case(name));
        if ui.selectable_config(name).selected(selected).build() {
            pick = Some(name.clone());
        }
    }
    pick
}

/// The editor form: name, vault, revision, transport, worlds, login key,
/// members and the plaintext-offhost checkbox.
fn server_form_fields(ui: &Ui, session: &mut Session) {
    ui.input_text("Name", &mut session.servers_ui.name).build();
    ui.input_text("Vault", &mut session.servers_ui.vault)
        .build();
    ui.text("Revision:");
    for rev in [274u16, 289, 377] {
        ui.same_line();
        if ui.radio_button_bool(format!("{rev}"), session.servers_ui.revision == rev) {
            session.servers_ui.revision = rev;
        }
    }
    ui.text("Transport:");
    ui.same_line();
    if ui.radio_button_bool("tcp", session.servers_ui.transport == LaunchTransport::Tcp) {
        session.servers_ui.transport = LaunchTransport::Tcp;
    }
    ui.same_line();
    if ui.radio_button_bool("wss", session.servers_ui.transport == LaunchTransport::Wss) {
        session.servers_ui.transport = LaunchTransport::Wss;
        session.servers_ui.allow_plaintext_offhost = false;
    }
    ui.input_text("Worlds", &mut session.servers_ui.worlds_text)
        .build();
    ui.input_text("Login key", &mut session.servers_ui.login_key_text)
        .build();
    ui.text("Members:");
    for (label, value) in [("auto", None), ("true", Some(true)), ("false", Some(false))] {
        ui.same_line();
        if ui.radio_button_bool(label, session.servers_ui.members == value) {
            session.servers_ui.members = value;
        }
    }
    if session.servers_ui.transport == LaunchTransport::Tcp {
        ui.checkbox(
            "Allow plaintext offhost",
            &mut session.servers_ui.allow_plaintext_offhost,
        );
    }
}

/// The action row (Save edit / Add custom / Remove) and the shipped-preset
/// list, disabled while a roster save is pending.
fn server_actions(ui: &Ui, session: &mut Session, pending: bool) {
    ui.separator();
    let disabled = ui.begin_disabled_with_cond(pending);
    if ui.button("Save edit") {
        match (
            session.servers_ui.selected.clone(),
            session.servers_ui.build_profile(),
        ) {
            (Some(target), Ok(profile)) => {
                session.servers_ui.form_error = None;
                edit_server(session, &target, profile);
            }
            (None, _) => {
                session.servers_ui.form_error = Some("select a saved server to edit".into());
            }
            (_, Err(error)) => {
                session.servers_ui.form_error = Some(error);
            }
        }
    }
    ui.same_line();
    if ui.button("Add custom") {
        match session.servers_ui.build_profile() {
            Ok(profile) => {
                session.servers_ui.form_error = None;
                add_custom(session, profile);
            }
            Err(error) => {
                session.servers_ui.form_error = Some(error);
            }
        }
    }
    ui.same_line();
    if ui.button("Remove") {
        if let Some(target) = session.servers_ui.selected.clone() {
            session.servers_ui.form_error = None;
            remove_server(session, &target);
        } else {
            session.servers_ui.form_error = Some("select a saved server to remove".into());
        }
    }

    preset_list(ui, session);
    drop(disabled);
}

/// The shipped-preset add buttons, shown when presets exist.
fn preset_list(ui: &Ui, session: &mut Session) {
    let presets = session.core.server_roster_available_presets();
    if !presets.is_empty() {
        ui.separator();
        ui.text("Add shipped preset:");
        for preset in presets {
            if ui.button(format!("Add preset: {}", preset.name)) {
                session.servers_ui.form_error = None;
                add_preset(session, &preset.name);
            }
        }
    }
}
