use crate::app::{MarkAction, PathAction, SessionAction, SettingsAction, TerminalAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use frontend_core::command::SessionCommand;
use frontend_core::nav_prefs::NavWalk;
use frontend_core::{MemoryNotice, NavPreference, OperatorCommand};

use crate::app::{AppAction, ErrorNeed, Refusal, TuiApp, ZoneScroll};
use crate::commands::{
    script_key_command, Command, BOT_KEYS, CHAT_KEYS, CONFIG_KEYS, FLEET_KEYS, MAP_KEYS,
};
use crate::fleet::{toggled_mark, FilterEdit};
use crate::layout::{Pane, Screen, SizeClass};
use crate::log_pane::{LogKey, LogPaneState};
use crate::settings::{SettingsKey, SettingsPane};

use super::{is_ctrl, is_text, table_command};

impl TuiApp {
    /// Typing into the focused pane's text field. `None` lets the key fall
    /// through (function keys, Tab, Ctrl chords).
    pub(crate) fn text_entry_key(&mut self, key: KeyEvent) -> Option<AppAction> {
        match self.key_focus {
            Pane::Fleet if self.table.editing => self.fleet_filter_key(key),
            Pane::Detail | Pane::View if self.screen == Screen::Map && self.map_search_open => {
                let search_key = matches!(
                    key.code,
                    KeyCode::Esc
                        | KeyCode::Backspace
                        | KeyCode::Up
                        | KeyCode::Down
                        | KeyCode::Enter
                ) || (matches!(key.code, KeyCode::Char(_)) && is_text(&key))
                    || is_ctrl(&key, 'p')
                    || is_ctrl(&key, 'n');
                search_key.then(|| self.map_search_on_key(key))
            }
            Pane::Detail if self.screen == Screen::Logs && self.log.editing => self.log_action(key),
            Pane::Drawer if self.log.editing => self.log_action(key),
            _ => None,
        }
    }

    /// One key for the log view: `None` when it is not a log key. A Save
    /// or a session-file toggle comes back as the command's action.
    fn log_action(&mut self, key: KeyEvent) -> Option<AppAction> {
        match self.log.on_key(key) {
            LogKey::Ignored => None,
            LogKey::Used => Some(AppAction::Terminal(TerminalAction::None)),
            LogKey::Save => Some(AppAction::Terminal(TerminalAction::SaveLog)),
            LogKey::ToggleSessionFile => Some(AppAction::Terminal(TerminalAction::SetSessionLog(
                LogPaneState::session_file_toggled(),
            ))),
        }
    }

    /// Typing into the fleet filter. The field reports each edit
    /// ([`crate::app::FleetAction::FleetFilter`]); the dispatcher stages it on the filter
    /// text and commits it before the next key, so the rows follow the text
    /// as it is typed.
    fn fleet_filter_key(&mut self, key: KeyEvent) -> Option<AppAction> {
        let filter = self.fleet_model.filter();
        let empty = filter.staged().is_empty() && filter.text().is_empty();
        let edit = match key.code {
            KeyCode::Esc => {
                self.table.editing = false;
                (!empty).then_some(FilterEdit::Clear)
            }
            KeyCode::Enter => {
                self.table.editing = false;
                None
            }
            KeyCode::Backspace => (!empty).then_some(FilterEdit::Pop),
            KeyCode::Up => {
                self.table.move_cursor(-1, &self.fleet_model);
                None
            }
            KeyCode::Down => {
                self.table.move_cursor(1, &self.fleet_model);
                None
            }
            KeyCode::Char(c) if is_text(&key) => {
                self.table.cursor = 0;
                Some(FilterEdit::Push(c))
            }
            _ => return None,
        };
        if let Some(edit) = edit {
            return Some(AppAction::Fleet(crate::app::FleetAction::FleetFilter(edit)));
        }
        self.table.sync(&self.fleet_model);
        Some(AppAction::Terminal(TerminalAction::None))
    }

    /// Enter or a click on universe row `index`: focus a loaded bot, or
    /// say why an unloaded profile cannot be focused.
    pub(crate) fn focus_row(&mut self, index: usize) -> AppAction {
        let Some(row) = self.fleet_model.rows().get(index) else {
            return AppAction::Terminal(TerminalAction::None);
        };
        if !row.loaded() {
            return AppAction::Session(SessionAction::Refused(Refusal {
                command: Some(OperatorCommand::Session(SessionCommand::Select)),
                bot: Some(row.name().to_owned()),
                reason: format!(
                    "{} is not loaded: mark it and press m to log in",
                    row.name()
                )
                .into(),
                need: Some(ErrorNeed::Loaded(row.name().to_owned())),
            }));
        }
        let name = row.name().to_owned();
        let action = self.select_bot(&name);
        if self.regions.class == SizeClass::Compact {
            self.focus_main();
        }
        action
    }

    pub(crate) fn fleet_key(&mut self, key: KeyEvent) -> AppAction {
        self.table.sync(&self.fleet_model);
        if key.modifiers == KeyModifiers::ALT {
            if let Some(action) = fleet_reorder_key(self, &key) {
                return action;
            }
        }
        if fleet_move_key(self, &key) {
            return AppAction::Terminal(TerminalAction::None);
        }
        fleet_action_key(self, key)
    }

    pub(crate) fn detail_key(&mut self, key: KeyEvent) -> AppAction {
        if let Some(action) = self.inspector_key(&key) {
            return action;
        }
        match self.screen {
            Screen::Bot
                if key.code == KeyCode::Char('r')
                    && self.memory.is_some_and(MemoryNotice::can_relog) =>
            {
                self.focused_name()
                    .map_or(AppAction::Terminal(TerminalAction::None), |name| {
                        AppAction::Session(SessionAction::MemoryRelog(name))
                    })
            }
            Screen::Bot => table_command(BOT_KEYS, &key)
                .map_or(AppAction::Terminal(TerminalAction::None), |command| {
                    self.run_command(command)
                }),
            Screen::Map => detail_map_key(self, key),
            Screen::Script => self.script_pane_key(key),
            Screen::Chat => detail_chat_key(self, key),
            Screen::Config => detail_config_key(self, key),
            Screen::Logs => detail_logs_key(self, key),
        }
    }

    /// The Script tab's letters (`SCRIPT_KEYS`) and the Quester disclosure's
    /// vertical scrolling. Browse and Load popups own their keys while open.
    fn script_pane_key(&mut self, key: KeyEvent) -> AppAction {
        match key.code {
            KeyCode::Char('j')
                if is_text(&key) && self.scroll_quester_start_zones(ZoneScroll::Rows(1)) =>
            {
                AppAction::Terminal(TerminalAction::None)
            }
            KeyCode::Char('k')
                if is_text(&key) && self.scroll_quester_start_zones(ZoneScroll::Rows(-1)) =>
            {
                AppAction::Terminal(TerminalAction::None)
            }
            KeyCode::PageDown if self.scroll_quester_start_zones(ZoneScroll::Page(1)) => {
                AppAction::Terminal(TerminalAction::None)
            }
            KeyCode::PageUp if self.scroll_quester_start_zones(ZoneScroll::Page(-1)) => {
                AppAction::Terminal(TerminalAction::None)
            }
            KeyCode::Char(c) if is_text(&key) => script_key_command(c)
                .map_or(AppAction::Terminal(TerminalAction::None), |command| {
                    self.run_command(command)
                }),
            _ => AppAction::Terminal(TerminalAction::None),
        }
    }

    pub(crate) fn drawer_key(&mut self, key: KeyEvent) -> AppAction {
        match self.log_action(key) {
            Some(action) => action,
            None => {
                if key.code == KeyCode::Esc {
                    self.focus_main();
                }
                AppAction::Terminal(TerminalAction::None)
            }
        }
    }

    fn queue_nav_preference(&mut self, preference: NavPreference) {
        if !self.nav_preferences_dirty.contains(&preference) {
            self.nav_preferences_dirty.push(preference);
        }
    }

    pub(crate) fn settings_key(&mut self, key: KeyEvent) -> AppAction {
        let mut pane = SettingsPane::new(
            &self.settings,
            &mut self.nav,
            &mut self.map_bake,
            &mut self.settings_state,
        )
        .pause_script_on_manual_walk_abort(&mut self.pause_script_on_manual_walk_abort)
        .pvp_start_fights(&mut self.pvp_start_fights)
        .friendly_targets(&mut self.friendly_targets, &mut self.friendly_edit_buf)
        .viewport_residency(&mut self.viewport_residency)
        .combat_engine(&mut self.combat_engine)
        .quester_paths(&mut self.quester_paths);
        pane.memory = self.settings_memory;
        let outcome = pane.on_key(key);
        apply_settings_outcome(self, outcome)
    }
}

fn fleet_reorder_key(app: &mut TuiApp, key: &KeyEvent) -> Option<AppAction> {
    match key.code {
        KeyCode::Up => Some(app.run_command(Command::MoveProfileUp)),
        KeyCode::Down => Some(app.run_command(Command::MoveProfileDown)),
        _ => None,
    }
}

fn fleet_move_key(app: &mut TuiApp, key: &KeyEvent) -> bool {
    let page = app.regions.fleet_rows.height.max(1) as isize;
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            app.table.move_cursor(-1, &app.fleet_model);
            true
        }
        KeyCode::Down | KeyCode::Char('j') => {
            app.table.move_cursor(1, &app.fleet_model);
            true
        }
        KeyCode::PageUp => {
            app.table.move_cursor(-page, &app.fleet_model);
            true
        }
        KeyCode::PageDown => {
            app.table.move_cursor(page, &app.fleet_model);
            true
        }
        KeyCode::Home => {
            app.table.cursor_to(0, &app.fleet_model);
            true
        }
        KeyCode::End => {
            app.table.cursor_to(usize::MAX, &app.fleet_model);
            true
        }
        _ => false,
    }
}

fn fleet_action_key(app: &mut TuiApp, key: KeyEvent) -> AppAction {
    match key.code {
        KeyCode::Enter => {
            let Some(index) = app.table.cursor_row(&app.fleet_model) else {
                return AppAction::Terminal(TerminalAction::None);
            };
            app.focus_row(index)
        }
        KeyCode::Char(' ') => {
            if let Some((name, on)) = app
                .table
                .cursor_row(&app.fleet_model)
                .and_then(|index| toggled_mark(&app.fleet_model, index))
            {
                return AppAction::Marks(MarkAction::SetMark(name, on));
            }
            AppAction::Terminal(TerminalAction::None)
        }
        KeyCode::Char('/') => {
            app.table.editing = true;
            AppAction::Terminal(TerminalAction::None)
        }
        KeyCode::Esc => fleet_esc_key(app),
        _ => fleet_table_command_key(app, &key),
    }
}

fn fleet_esc_key(app: &mut TuiApp) -> AppAction {
    if !app.fleet_model.filter().text().is_empty() {
        return AppAction::Fleet(crate::app::FleetAction::FleetFilter(FilterEdit::Clear));
    }
    if app.regions.class == SizeClass::Compact {
        app.focus_main();
    }
    AppAction::Terminal(TerminalAction::None)
}

fn fleet_table_command_key(app: &mut TuiApp, key: &KeyEvent) -> AppAction {
    if let Some(command) = table_command(FLEET_KEYS, key) {
        return app.run_command(command);
    }
    AppAction::Terminal(TerminalAction::None)
}

fn detail_map_key(app: &mut TuiApp, key: KeyEvent) -> AppAction {
    if let Some(command) = table_command(MAP_KEYS, &key) {
        return app.run_command(command);
    }
    if key.code == KeyCode::Esc && app.map.selection.is_none() {
        return app.show_screen(Screen::Bot);
    }
    app.map_pane_key(key)
}

fn detail_chat_key(app: &mut TuiApp, key: KeyEvent) -> AppAction {
    match table_command(CHAT_KEYS, &key) {
        Some(command) => app.run_command(command),
        None => app
            .chat_on_key(key)
            .unwrap_or(AppAction::Terminal(TerminalAction::None)),
    }
}

fn detail_config_key(app: &mut TuiApp, key: KeyEvent) -> AppAction {
    if let Some(command) = table_command(CONFIG_KEYS, &key) {
        return app.run_command(command);
    }
    if key.code == KeyCode::Esc {
        return app.show_screen(Screen::Bot);
    }
    AppAction::Terminal(TerminalAction::None)
}

fn detail_logs_key(app: &mut TuiApp, key: KeyEvent) -> AppAction {
    match app.log_action(key) {
        Some(action) => action,
        None if key.code == KeyCode::Esc => app.show_screen(Screen::Bot),
        None => AppAction::Terminal(TerminalAction::None),
    }
}

fn apply_settings_outcome(app: &mut TuiApp, outcome: SettingsKey) -> AppAction {
    match outcome {
        SettingsKey::Changed(edit) => {
            app.settings_dirty = true;
            AppAction::Settings(SettingsAction::SettingsDraftEdited(edit))
        }
        SettingsKey::ChangedWithNotice(edit, reason) => {
            app.settings_dirty = true;
            app.error = Some(reason.into());
            AppAction::Settings(SettingsAction::SettingsDraftEdited(edit))
        }
        SettingsKey::WalkGlobal(preference) => settings_walk_global(app, preference),
        SettingsKey::MemoryRelog => settings_memory_relog(app),
        SettingsKey::MapBake => {
            app.map_bake_dirty = true;
            AppAction::Terminal(TerminalAction::None)
        }
        SettingsKey::PauseScriptOnManualWalkAbort => {
            app.pause_script_on_manual_walk_abort_dirty = true;
            AppAction::Terminal(TerminalAction::None)
        }
        _ => settings_other_outcome(app, outcome),
    }
}

fn settings_walk_global(app: &mut TuiApp, preference: NavPreference) -> AppAction {
    let pending = frontend_core::WalkGlobalsView::new(app.nav);
    if preference == NavPreference::Walk(NavWalk::AllowDangerZones)
        && !pending.danger_this_walk(true)
    {
        app.map_route_through_zones = false;
    }
    app.queue_nav_preference(preference);
    if app.shared_preferences().is_none() {
        app.refresh_walk_permissions();
    }
    AppAction::Terminal(TerminalAction::None)
}

fn settings_memory_relog(app: &mut TuiApp) -> AppAction {
    if let Some(name) = app.settings_profile.clone() {
        return AppAction::Session(SessionAction::MemoryRelog(name));
    }
    AppAction::Terminal(TerminalAction::None)
}

fn settings_other_outcome(app: &mut TuiApp, outcome: SettingsKey) -> AppAction {
    match outcome {
        SettingsKey::ViewportResidency => {
            app.viewport_residency_dirty = true;
            AppAction::Terminal(TerminalAction::None)
        }
        SettingsKey::PvpStartFights(_)
        | SettingsKey::TreatVaultFriendly(_)
        | SettingsKey::AddExtraFriendly
        | SettingsKey::RemoveLastExtraFriendly => settings_combat_outcome(app, outcome),
        SettingsKey::CombatEngine => {
            app.combat_engine_dirty = true;
            AppAction::Terminal(TerminalAction::None)
        }
        SettingsKey::QuesterPathsChanged => {
            app.quester_paths_dirty = true;
            AppAction::Paths(PathAction::DismissPathsNotice)
        }
        SettingsKey::ReloadPaths => AppAction::Paths(PathAction::ReloadPaths),
        SettingsKey::Consumed | SettingsKey::Ignored => AppAction::Terminal(TerminalAction::None),
        _ => AppAction::Terminal(TerminalAction::None),
    }
}

fn settings_combat_outcome(app: &mut TuiApp, outcome: SettingsKey) -> AppAction {
    match outcome {
        SettingsKey::PvpStartFights(on) => {
            app.pvp_start_fights_request = Some(on);
        }
        SettingsKey::TreatVaultFriendly(on) => {
            app.friendly_request = Some(crate::app::FriendlySettingsRequest::TreatVault(on));
        }
        SettingsKey::AddExtraFriendly => {
            let name = std::mem::take(&mut app.friendly_edit_buf);
            app.friendly_request = Some(crate::app::FriendlySettingsRequest::AddExtra(name));
        }
        SettingsKey::RemoveLastExtraFriendly => {
            if let Some(last) = app.friendly_targets.extra_friendly_names().last().cloned() {
                app.friendly_request = Some(crate::app::FriendlySettingsRequest::RemoveExtra(last));
            }
        }
        _ => {}
    }
    AppAction::Terminal(TerminalAction::None)
}
