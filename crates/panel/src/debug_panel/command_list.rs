use api::debug_commands::DebugCommand;
use dear_imgui_rs::{TreeNodeFlags, Ui};

use crate::session::Session;
use crate::theme::ACCENT;

use super::command_editor::destructive_tooltip;
use super::confirm_send::toggle_favorite_command;
use super::{catalog_key, command_for_name, CommandAction, DebugPanelState, CATEGORY_ORDER};

pub(super) fn draw_search_row(ui: &Ui, session: &mut Session) {
    ui.set_next_item_width(-1.0);
    ui.input_text("##debug-search", &mut session.debug_panel.search)
        .hint("Search commands, categories, descriptions")
        .build();
}

pub(super) fn refresh_filter_cache(state: &mut DebugPanelState, commands: &[DebugCommand]) {
    let key = catalog_key(commands);
    if state.filter_catalog == Some(key) && state.filter_query == state.search {
        return;
    }
    state.filter_catalog = Some(key);
    state.filter_query.clone_from(&state.search);
    state.filtered_indices.clear();
    let query = state.filter_query.trim().to_ascii_lowercase();
    for (index, command) in commands.iter().enumerate() {
        if !command.production_only && command_matches(command, &query) {
            state.filtered_indices.push(index);
        }
    }
}

fn command_matches(command: &DebugCommand, query: &str) -> bool {
    query.is_empty()
        || command.name.to_ascii_lowercase().contains(query)
        || command.category.to_ascii_lowercase().contains(query)
        || command.description.to_ascii_lowercase().contains(query)
        || command.args.iter().any(|arg| {
            arg.name.to_ascii_lowercase().contains(query)
                || arg.kind.to_ascii_lowercase().contains(query)
        })
}

pub(super) fn draw_saved_commands(ui: &Ui, session: &mut Session, commands: &[DebugCommand]) {
    let mut picked = None;
    {
        let prefs = &session.ui.debug_panel;
        if !prefs.favorites.is_empty() {
            ui.text_colored(ACCENT, "Favorites");
            picked = draw_saved_rows(ui, commands, &prefs.favorites, "favorite");
            ui.spacing();
        }
        if !prefs.recents.is_empty() {
            ui.text_colored(ACCENT, "Recent");
            picked = draw_saved_rows(ui, commands, &prefs.recents, "recent").or(picked);
            ui.spacing();
        }
    }
    if let Some(name) = picked {
        select_command(session, &name);
    }
}

fn draw_saved_rows(
    ui: &Ui,
    commands: &[DebugCommand],
    names: &[String],
    prefix: &str,
) -> Option<String> {
    let _prefix = ui.push_id(prefix);
    let mut picked = None;
    for (index, name) in names.iter().enumerate() {
        let Some(command) =
            command_for_name(commands, name).filter(|command| !command.production_only)
        else {
            continue;
        };
        let _index = ui.push_id(index);
        if ui.small_button(command.name.as_str()) {
            picked = Some(command.name.clone());
        }
        if command.destructive && ui.is_item_hovered() {
            destructive_tooltip(ui);
        }
        if !command.description.is_empty() {
            ui.text_wrapped(command.description.as_str());
        }
    }
    picked
}

pub(super) fn draw_command_groups(
    ui: &Ui,
    session: &mut Session,
    commands: &[DebugCommand],
    indices: &[usize],
    search_active: bool,
) {
    let mut action = None;
    for category in CATEGORY_ORDER {
        action = action.or(draw_command_category(
            ui,
            session,
            commands,
            indices,
            category,
            search_active,
        ));
    }
    for (position, &index) in indices.iter().enumerate() {
        let category = commands[index].category.as_str();
        if CATEGORY_ORDER.contains(&category)
            || indices[..position]
                .iter()
                .any(|&prior| commands[prior].category == category)
        {
            continue;
        }
        action = action.or(draw_command_category(
            ui,
            session,
            commands,
            indices,
            category,
            search_active,
        ));
    }
    match action {
        Some(CommandAction::Select(name)) => select_command(session, &name),
        Some(CommandAction::ToggleFavorite(name)) => {
            toggle_favorite_command(session, &name);
        }
        None => {}
    }
}

fn draw_command_category(
    ui: &Ui,
    session: &Session,
    commands: &[DebugCommand],
    indices: &[usize],
    category: &str,
    search_active: bool,
) -> Option<CommandAction> {
    let count = indices
        .iter()
        .filter(|&&index| commands[index].category == category)
        .count();
    if count == 0 {
        return None;
    }
    if search_active {
        ui.set_next_item_open(true);
    }
    let header = format!("{category} ({count})###debug-category-{category}");
    if !ui.collapsing_header(header, TreeNodeFlags::FRAME_PADDING) {
        return None;
    }

    let mut action = None;
    for &index in indices {
        let command = &commands[index];
        if command.category != category {
            continue;
        }
        let _id = ui.push_id(command.name.as_str());
        let selected = session
            .debug_panel
            .selected_command
            .as_deref()
            .is_some_and(|name| name == command.name);
        let command_width = (ui.content_region_avail()[0] - 34.0).max(110.0);
        if ui
            .selectable_config(command.name.as_str())
            .selected(selected)
            .size([command_width, 0.0])
            .build()
        {
            action = Some(CommandAction::Select(command.name.clone()));
        }
        if command.destructive && ui.is_item_hovered() {
            destructive_tooltip(ui);
        }
        ui.same_line();
        let favorite = session.ui.debug_panel.is_favorite(&command.name);
        let star_label = if favorite {
            "\u{f005}##favorite"
        } else {
            "\u{f006}##favorite"
        };
        if ui.small_button(star_label) {
            action = Some(CommandAction::ToggleFavorite(command.name.clone()));
        }
        if !command.description.is_empty() {
            ui.text_wrapped(command.description.as_str());
        }
    }
    action
}

pub(super) fn default_argument_values(command: &DebugCommand) -> Vec<String> {
    command
        .args
        .iter()
        .map(|argument| {
            if argument.kind == "int" && !argument.optional {
                "0".to_string()
            } else {
                String::new()
            }
        })
        .collect()
}

pub(super) fn select_command(session: &mut Session, name: &str) {
    let values = session
        .debug_panel
        .catalog
        .as_ref()
        .and_then(|catalog| command_for_name(catalog.commands(), name).map(default_argument_values))
        .unwrap_or_default();
    session.debug_panel.selected_command = Some(name.to_string());
    session.debug_panel.values = values;
    reset_picker_state(session);
    session.debug_panel.pending_send = None;
    session.debug_panel.status = None;
}

pub(super) fn reset_selection_state(state: &mut DebugPanelState) {
    state.selected_command = None;
    state.values.clear();
    reset_picker_state_fields(state);
    state.pending_send = None;
    state.status = None;
}

fn reset_picker_state_fields(state: &mut DebugPanelState) {
    state.picker_arg = None;
    state.picker_query.clear();
    state.picker_anchor = None;
    state.picker_cached_kind.clear();
    state.picker_cached_query.clear();
    state.picker_hits.clear();
    state.picker_rows.invalidate();
}

fn reset_picker_state(session: &mut Session) {
    reset_picker_state_fields(&mut session.debug_panel);
}

pub(super) fn clear_selection(session: &mut Session) {
    reset_selection_state(&mut session.debug_panel);
}
