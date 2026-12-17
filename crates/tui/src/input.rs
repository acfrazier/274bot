//! Input routing: one model for keys and the mouse. Keys go, in order, to
//! Ctrl-Q (always a quit request); the open popup or overlay (params,
//! loadouts, settings, then help/palette/confirm/menu/message/manual walk,
//! then the Script tab's Load, catalog and Browse popups; it takes every
//! key); the focused pane's text field (fleet filter, map search, log
//! search: typing wins); the global chords (F1-F9, Ctrl-P, Tab/Shift-Tab
//! and, outside text, `?`, `:`, `q`, `[`, `]`); Esc going back out of a zoom
//! or a peeked Inspector; then the focused pane's own keys. No
//! letter is global: each pane's shortcuts live in `commands` and act only
//! while that pane has keyboard focus. The mouse hit-tests the regions of
//! the last draw: an overlay or Script popup first (it swallows clicks and
//! the wheel outside itself), then the header tabs, then the pane under the
//! pointer, which also takes keyboard focus. A right click opens a context
//! menu and never acts as a left click.

use crate::app::{ParamsAction, SessionAction, TerminalAction};
mod dispatch;
mod mouse;
mod panes;
mod scope;
mod view;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{AppAction, TuiApp};
use crate::commands::{Command, Group, Unavailable};
use crate::layout::{Pane, Screen, SizeClass};

fn is_text(key: &KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
}

fn is_ctrl(key: &KeyEvent, c: char) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char(k) if k.eq_ignore_ascii_case(&c))
}

fn table_command(table: &[(char, Command)], key: &KeyEvent) -> Option<Command> {
    match key.code {
        KeyCode::Char(c) if is_text(key) => table
            .iter()
            .find(|(bound, _)| *bound == c)
            .map(|(_, command)| *command),
        _ => None,
    }
}

/// The command group a detail tab's context menu and palette favour.
fn screen_group(screen: Screen) -> Group {
    match screen {
        Screen::Bot => Group::Bot,
        Screen::Map => Group::Map,
        Screen::Script => Group::Script,
        Screen::Chat => Group::Chat,
        Screen::Config => Group::Config,
        Screen::Logs => Group::Logs,
    }
}

/// The chords that work from every pane (after text fields had their turn).
fn global_command(key: &KeyEvent) -> Option<Command> {
    if is_ctrl(key, 'p') {
        return Some(Command::Palette);
    }
    if let Some(command) = text_chord(key) {
        return Some(command);
    }
    function_key_command(key)
}

fn text_chord(key: &KeyEvent) -> Option<Command> {
    if !is_text(key) {
        return None;
    }
    match key.code {
        KeyCode::Char('?') => Some(Command::Help),
        KeyCode::Char(':') => Some(Command::Palette),
        KeyCode::Char('.') => Some(Command::PaneMenu),
        KeyCode::Char('q') => Some(Command::Quit),
        KeyCode::Char('[') => Some(Command::ToggleFleetPane),
        KeyCode::Char(']') => Some(Command::ToggleInspector),
        _ => None,
    }
}

fn function_key_command(key: &KeyEvent) -> Option<Command> {
    if let KeyCode::F(n) = key.code {
        return screen_number_command(n);
    }
    match key.code {
        KeyCode::Tab => Some(Command::FocusNext),
        KeyCode::BackTab => Some(Command::FocusPrev),
        _ => None,
    }
}

fn screen_number_command(n: u8) -> Option<Command> {
    match n {
        1 => Some(Command::Help),
        2 => Some(Command::ShowFleet),
        3 => Some(Command::ShowView),
        4 => Some(Command::Show(Screen::Bot)),
        5 => Some(Command::Show(Screen::Script)),
        6 => Some(Command::Show(Screen::Map)),
        7 => Some(Command::Show(Screen::Chat)),
        8 => Some(Command::Show(Screen::Config)),
        9 => Some(Command::Show(Screen::Logs)),
        _ => None,
    }
}

impl TuiApp {
    /// One key press.
    pub fn on_key(&mut self, key: KeyEvent) -> AppAction {
        if self.quit {
            return AppAction::Terminal(TerminalAction::None);
        }
        if is_ctrl(&key, 'q') {
            return self.run_command(Command::Quit);
        }
        if let Some(action) = self.overlay_action(key) {
            return action;
        }
        if let Some(action) = self.inline_action(key) {
            return action;
        }
        if self.esc_home(&key) {
            return AppAction::Terminal(TerminalAction::None);
        }
        match self.key_focus {
            Pane::Fleet => self.fleet_key(key),
            Pane::View => self.view_key(key),
            Pane::Detail => self.detail_key(key),
            Pane::Drawer => self.drawer_key(key),
        }
    }

    fn overlay_action(&mut self, key: KeyEvent) -> Option<AppAction> {
        if let Some(action) = self.data_overlay_action(key) {
            return Some(action);
        }
        if self.settings_state.open {
            return Some(self.settings_key(key));
        }
        if self.modal.is_some() {
            return Some(self.modal_key(key));
        }
        self.script_popup_key(key)
    }

    fn data_overlay_action(&mut self, key: KeyEvent) -> Option<AppAction> {
        if self.params_state.open {
            return Some(AppAction::Params(ParamsAction::ParamsKey(key)));
        }
        if self.loadouts_state.open {
            return Some(AppAction::Params(ParamsAction::LoadoutsKey(key)));
        }
        if self.servers_state.open {
            return Some(AppAction::Params(ParamsAction::ServersKey(key)));
        }
        None
    }

    fn inline_action(&mut self, key: KeyEvent) -> Option<AppAction> {
        if let Some(action) = self.text_entry_key(key) {
            return Some(action);
        }
        if let Some(action) = self.scene_target_key(&key) {
            return Some(action);
        }
        global_command(&key).map(|command| self.run_command(command))
    }

    /// Select `name` (the core `select`, mirrored on the next pump). The
    /// fleet cursor and the row selection stay as they are.
    pub fn select_bot(&mut self, name: &str) -> AppAction {
        let Some(index) = self.names.iter().position(|n| n == name) else {
            return AppAction::Terminal(TerminalAction::None);
        };
        self.focused = Some(index);
        AppAction::Session(SessionAction::Focus(name.to_string()))
    }

    /// The profile under the fleet cursor (a shown row, loaded or not).
    pub fn cursor_profile(&self) -> Option<&str> {
        let index = self.table.cursor_row(&self.fleet_model)?;
        self.fleet_model.rows().get(index).map(|row| row.name())
    }

    pub(crate) fn select_step(&mut self, step: isize) -> AppAction {
        if self.names.is_empty() {
            return AppAction::Terminal(TerminalAction::None);
        }
        let len = self.names.len() as isize;
        let next = match self.focused {
            Some(index) => (index as isize + step).rem_euclid(len),
            None => 0,
        } as usize;
        let name = self.names[next].clone();
        self.select_bot(&name)
    }

    /// Show an Inspector tab and give it keyboard focus. Leaving the Map
    /// releases it (`MapClose`); entering asks for its catalogue
    /// (`MapOpen`) and lets the View pane host the map. Switching tabs
    /// never runs anything else.
    pub fn show_screen(&mut self, screen: Screen) -> AppAction {
        let leaving_map = self.screen == Screen::Map && screen != Screen::Map;
        let entering_map = self.screen != Screen::Map && screen == Screen::Map;
        self.screen = screen;
        self.peek_inspector();
        self.focus_pane(Pane::Detail);
        if screen == Screen::Logs {
            self.log.mark_seen();
        }
        if leaving_map {
            self.arrange.map_left();
        }
        if entering_map && !self.look.simple_mode {
            self.arrange.map_entered();
        }
        if leaving_map && self.map_active {
            return self.map_close();
        }
        if screen == Screen::Map && !self.map_active {
            return self.map_open();
        }
        AppAction::Terminal(TerminalAction::None)
    }

    pub(crate) fn drawer_focusable(&self) -> bool {
        self.regions.class != SizeClass::Compact && self.screen != Screen::Logs
    }

    /// Point the keyboard at `pane` (a pane that is not on screen is
    /// skipped: the drawer at 80x24, the View pane in the simple layout).
    pub fn focus_pane(&mut self, pane: Pane) {
        if pane == Pane::Drawer && !self.drawer_focusable() {
            return;
        }
        if pane == Pane::View && self.look.simple_mode {
            return;
        }
        if pane != Pane::Fleet {
            self.table.editing = false;
        } else {
            self.arrange.fleet_hidden = false;
        }
        self.arrange.focus_changed(pane);
        self.key_focus = pane;
    }

    /// Compact: the pane the Fleet drawer leaves to (the main pane).
    pub(crate) fn focus_main(&mut self) {
        let pane = if self.arrange.main_view && !self.look.simple_mode {
            Pane::View
        } else {
            Pane::Detail
        };
        self.focus_pane(pane);
    }

    pub(crate) fn cycle_focus(&mut self, forward: bool) {
        let order: Vec<Pane> = [Pane::Fleet, Pane::View, Pane::Detail, Pane::Drawer]
            .into_iter()
            .filter(|pane| self.pane_on_screen(*pane))
            .collect();
        if order.is_empty() {
            return;
        }
        let at = order
            .iter()
            .position(|pane| *pane == self.key_focus)
            .unwrap_or(0);
        let next = if forward {
            (at + 1) % order.len()
        } else {
            (at + order.len() - 1) % order.len()
        };
        self.focus_pane(order[next]);
    }

    /// `command` is unavailable for `reason`: it is refused
    /// ([`crate::app::SessionAction::Refused`]: the reason on the message line until its
    /// precondition holds, and one log line at the shared command boundary
    /// when it runs an operator command).
    pub(crate) fn unavailable(&mut self, command: Command, reason: Unavailable) -> AppAction {
        AppAction::Session(SessionAction::Refused(command.refusal(self, reason)))
    }
}
