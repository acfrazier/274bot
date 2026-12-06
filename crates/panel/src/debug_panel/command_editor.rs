use api::debug_commands::{DebugArgument, DebugCommand};
use dear_imgui_rs::{StyleColor, Ui};

use crate::session::Session;
use crate::theme::{scale_px, ACCENT, ERROR, GREEN};

use super::confirm_send::{request_destructive_send, send_wires};
use super::targets::{send_block, target_rows};
use super::{NAME_PICKER_KINDS, PICKER_POPUP};

pub(super) fn draw_command_editor(ui: &Ui, session: &mut Session, command: &DebugCommand) {
    draw_command_header(ui, command);
    for (index, argument) in command.args.iter().enumerate() {
        draw_argument_row(ui, session, index, argument);
    }
    draw_send_section(ui, session, command);
    draw_status_line(ui, session);
}

fn draw_command_header(ui: &Ui, command: &DebugCommand) {
    // The popup uses the current window work rect and its Pick button anchor.
    ui.separator();
    ui.text_colored(ACCENT, format!("{}  [{}]", command.name, command.category));
    if command.destructive {
        ui.same_line();
        ui.text_colored(ERROR, "destructive");
    }
    if !command.description.is_empty() {
        ui.text_wrapped(command.description.as_str());
    }
}

fn draw_argument_row(ui: &Ui, session: &mut Session, index: usize, argument: &DebugArgument) {
    ui.text_wrapped(argument_label(argument));
    let picker = is_picker_kind(&argument.kind);
    let trailing = scale_px(
        ui,
        if picker { 54.0 } else { 0.0 } + if argument.optional { 58.0 } else { 0.0 },
    );
    ui.set_next_item_width((ui.content_region_avail()[0] - trailing).max(scale_px(ui, 80.0)));
    let changed = draw_argument_input(ui, session, index, argument);
    if changed && !picker {
        session.debug_panel.picker_query.clear();
    }
    if picker {
        draw_pick_button(ui, session, index);
    }
    if argument.optional {
        draw_clear_button(ui, session, index);
    }
}

fn argument_label(argument: &DebugArgument) -> String {
    if argument.optional {
        format!("{} ({}, optional)", argument.name, argument.kind)
    } else {
        format!("{} ({})", argument.name, argument.kind)
    }
}

fn draw_argument_input(
    ui: &Ui,
    session: &mut Session,
    index: usize,
    argument: &DebugArgument,
) -> bool {
    if argument.kind == "int" && !argument.optional {
        let mut typed = session
            .debug_panel
            .values
            .get(index)
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or_default();
        if ui.input_int(format!("##debug-arg-{index}"), &mut typed) {
            if let Some(value) = session.debug_panel.values.get_mut(index) {
                *value = typed.to_string();
            }
            return true;
        }
        return false;
    }
    if let Some(value) = session.debug_panel.values.get_mut(index) {
        return ui
            .input_text(format!("##debug-arg-{index}"), value)
            .hint(argument.kind.as_str())
            .build();
    }
    false
}

fn draw_pick_button(ui: &Ui, session: &mut Session, index: usize) {
    ui.same_line();
    let clicked = ui.small_button(format!("Pick##debug-pick-{index}"));
    if clicked {
        session.debug_panel.picker_arg = Some(index);
        session.debug_panel.picker_query = session
            .debug_panel
            .values
            .get(index)
            .cloned()
            .unwrap_or_default();
        ui.open_popup(PICKER_POPUP);
    }
    if session.debug_panel.picker_arg == Some(index) {
        session.debug_panel.picker_anchor = Some([ui.item_rect_min(), ui.item_rect_max()]);
    }
}

fn draw_clear_button(ui: &Ui, session: &mut Session, index: usize) {
    ui.same_line();
    if ui.small_button(format!("Clear##debug-clear-{index}")) {
        if let Some(value) = session.debug_panel.values.get_mut(index) {
            value.clear();
        }
    }
}

fn draw_send_section(ui: &Ui, session: &mut Session, command: &DebugCommand) {
    let formatted = command.format_command(&session.debug_panel.values);
    match formatted {
        Ok(wire) => draw_send_ready(ui, session, command, &wire),
        Err(error) => draw_send_error(ui, error),
    }
}

fn draw_send_ready(ui: &Ui, session: &mut Session, command: &DebugCommand, wire: &str) {
    ui.text_disabled(format!("{} / 80 bytes", wire.len()));
    if command.destructive {
        ui.set_item_tooltip(
            "Destructive command — it clears, resets, or lowers account state; confirmation is required before sending.",
        );
    }
    let targets = target_rows(session);
    let blocked = send_block(session);
    let _disabled = (targets.is_empty() || blocked.is_some()).then(|| ui.begin_disabled());
    if ui.button("Send##debug-send") {
        if command.destructive {
            request_destructive_send(
                ui,
                session,
                command.name.clone(),
                vec![wire.to_string()],
                wire.to_string(),
            );
        } else {
            send_wires(session, &command.name, std::iter::once(wire), wire, targets);
        }
    }
    if let Some(reason) = blocked {
        ui.set_item_tooltip(reason);
    }
    drop(_disabled);
}

fn draw_send_error(ui: &Ui, error: String) {
    let color = ui.push_style_color(StyleColor::Text, ERROR);
    ui.text_wrapped(&error);
    color.pop();
    let _off = ui.begin_disabled();
    let _ = ui.button("Send##debug-send");
}

fn draw_status_line(ui: &Ui, session: &Session) {
    if let Some(status) = &session.debug_panel.status {
        let _color =
            ui.push_style_color(StyleColor::Text, if status.success { GREEN } else { ERROR });
        ui.text_wrapped(&status.text);
    }
}

fn is_picker_kind(kind: &str) -> bool {
    NAME_PICKER_KINDS.contains(&kind)
}

pub(super) fn destructive_tooltip(ui: &Ui) {
    ui.tooltip(|| {
        let _red = ui.push_style_color(StyleColor::Text, ERROR);
        ui.text("Destructive command: it irreversibly clears, resets, or lowers account state.");
    });
}
