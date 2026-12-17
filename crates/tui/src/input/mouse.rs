use crate::app::{MarkAction, TerminalAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use crate::app::{AppAction, TuiApp};
use crate::commands::{Command, Group};
use crate::fleet::{toggled_mark, HeaderPart, MARK_COLUMNS};
use crate::layout::{contains, Pane, Screen, Tab};
use crate::overlay::{ContextItem, ContextMenu, Modal};

use super::screen_group;

impl TuiApp {
    /// One mouse event from the terminal.
    pub fn on_mouse(&mut self, event: MouseEvent) -> AppAction {
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let popup = self.key_scope_is_popup();
                let action = self.on_click(event.column, event.row);
                if !popup {
                    self.begin_scene_drag(event.column, event.row);
                }
                action
            }
            MouseEventKind::Drag(MouseButton::Left) => self.on_scene_drag(event.column, event.row),
            MouseEventKind::Up(MouseButton::Left) => {
                if self.end_scene_drag() {
                    self.scene_click(event.column, event.row)
                } else {
                    AppAction::Terminal(TerminalAction::None)
                }
            }
            MouseEventKind::Moved => {
                self.pointer_moved(event.column, event.row);
                AppAction::Terminal(TerminalAction::None)
            }
            MouseEventKind::Down(MouseButton::Right) => {
                self.on_right_click(event.column, event.row)
            }
            MouseEventKind::ScrollUp => self.on_scroll(event.column, event.row, -1),
            MouseEventKind::ScrollDown => self.on_scroll(event.column, event.row, 1),
            _ => AppAction::Terminal(TerminalAction::None),
        }
    }

    /// A left click at a terminal cell.
    pub fn on_click(&mut self, col: u16, row: u16) -> AppAction {
        if let Some(action) = click_overlay(self, col, row) {
            return action;
        }
        if let Some(action) = click_tab(self, col, row) {
            return action;
        }
        focus_click_panes(self, col, row);
        click_region_actions(self, col, row)
    }

    /// The shown position and the universe row index under terminal row
    /// `row`.
    fn fleet_row_at(&mut self, row: u16) -> Option<(usize, usize)> {
        let rows = self.regions.fleet_rows;
        let position = self.regions.fleet_first + usize::from(row.checked_sub(rows.y)?);
        self.table.sync(&self.fleet_model);
        let index = *self.fleet_model.shown().get(position)?;
        Some((position, index))
    }

    fn fleet_click(&mut self, col: u16, row: u16) -> AppAction {
        let Some((position, index)) = self.fleet_row_at(row) else {
            return AppAction::Terminal(TerminalAction::None);
        };
        self.table.cursor_to(position, &self.fleet_model);
        if col < self.regions.fleet_rows.x + MARK_COLUMNS {
            return match toggled_mark(&self.fleet_model, index) {
                Some((name, on)) => AppAction::Marks(MarkAction::SetMark(name, on)),
                None => AppAction::Terminal(TerminalAction::None),
            };
        }
        self.focus_row(index)
    }

    fn settings_click(&mut self, col: u16, row: u16) -> AppAction {
        if let Some(setting) = self.settings_state.row_at(col, row) {
            self.settings_state.row = setting;
            return self.settings_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        AppAction::Terminal(TerminalAction::None)
    }

    /// A right click opens the context menu of the row or pane under the
    /// pointer. It never acts like a left click.
    pub fn on_right_click(&mut self, col: u16, row: u16) -> AppAction {
        if right_click_blocked(self, col, row) {
            return AppAction::Terminal(TerminalAction::None);
        }
        if self.scene_right_click(col, row) {
            return AppAction::Terminal(TerminalAction::None);
        }
        if let Some(menu) = context_menu_at(self, col, row) {
            self.modal = Some(Modal::Context(menu));
        }
        AppAction::Terminal(TerminalAction::None)
    }

    /// The wheel scrolls the list, log or map under the pointer (`delta`
    /// is -1 for up, 1 for down).
    pub fn on_scroll(&mut self, col: u16, row: u16, delta: isize) -> AppAction {
        if self.params_state.open || self.loadouts_state.open || self.settings_state.open {
            return AppAction::Terminal(TerminalAction::None);
        }
        if self.modal.is_some() {
            self.modal_scroll(delta as i32);
            return AppAction::Terminal(TerminalAction::None);
        }
        if self.script_popup_open() {
            self.script_popup_scroll(delta);
            return AppAction::Terminal(TerminalAction::None);
        }
        if contains(self.regions.fleet_rows, col, row) {
            self.table.sync(&self.fleet_model);
            self.table.move_cursor(delta * 3, &self.fleet_model);
        } else if contains(self.regions.log_rows, col, row) {
            self.log.scroll_by(delta * 3);
        } else if contains(self.regions.map, col, row) {
            self.map_pan_rows(-delta as i32);
        } else {
            self.scene_wheel(col, row, delta);
        }
        AppAction::Terminal(TerminalAction::None)
    }
}

fn click_overlay(app: &mut TuiApp, col: u16, row: u16) -> Option<AppAction> {
    if app.quit || app.params_state.open || app.loadouts_state.open {
        return Some(AppAction::Terminal(TerminalAction::None));
    }
    if app.settings_state.open {
        return Some(app.settings_click(col, row));
    }
    if app.modal.is_some() {
        return Some(app.modal_click(col, row));
    }
    if app.script_popup_open() {
        return Some(app.script_popup_click(col, row));
    }
    None
}

fn click_tab(app: &mut TuiApp, col: u16, row: u16) -> Option<AppAction> {
    if let Some(tab) = app.regions.tab_at(col, row) {
        return Some(match tab {
            Tab::Fleet => app.run_command(Command::ShowFleet),
            Tab::View => app.run_command(Command::ShowView),
            Tab::Screen(screen) => app.run_command(Command::Show(screen)),
        });
    }
    None
}

fn focus_click_panes(app: &mut TuiApp, col: u16, row: u16) {
    let rects = app.regions.rects;
    if contains(rects.fleet, col, row) {
        app.focus_pane(Pane::Fleet);
    } else if contains(rects.detail, col, row) || contains(rects.minimap, col, row) {
        app.focus_pane(Pane::Detail);
    } else if contains(rects.view, col, row) {
        app.focus_pane(Pane::View);
    } else if contains(rects.drawer, col, row) && app.drawer_focusable() {
        app.focus_pane(Pane::Drawer);
    }
}

fn click_region_actions(app: &mut TuiApp, col: u16, row: u16) -> AppAction {
    if let Some(action) = click_action_region(app, col, row) {
        return action;
    }
    click_content_region(app, col, row)
}

fn click_action_region(app: &mut TuiApp, col: u16, row: u16) -> Option<AppAction> {
    if let Some(command) = app.regions.button_at(col, row) {
        return Some(app.run_command(command));
    }
    if contains(app.regions.message, col, row) && app.error.is_some() {
        return Some(app.run_command(Command::ShowMessage));
    }
    if app
        .regions
        .reasons
        .iter()
        .any(|rect| contains(*rect, col, row))
    {
        return Some(app.run_command(Command::ShowReason));
    }
    if let Some(part) = app.regions.header_part_at(col, row) {
        return Some(app.run_command(match part {
            HeaderPart::Card => Command::PickFleetCard,
            HeaderPart::Sort => Command::CycleFleetSort,
        }));
    }
    None
}

fn click_content_region(app: &mut TuiApp, col: u16, row: u16) -> AppAction {
    if contains(app.regions.fleet_rows, col, row) {
        return app.fleet_click(col, row);
    }
    if contains(app.regions.map, col, row) {
        app.map_click(col, row);
        return AppAction::Terminal(TerminalAction::None);
    }
    if contains(app.script_area, col, row) {
        return app.script_click(col, row);
    }
    if contains(app.chat_area, col, row) {
        return app.chat_click(col, row);
    }
    AppAction::Terminal(TerminalAction::None)
}

fn right_click_blocked(app: &mut TuiApp, col: u16, row: u16) -> bool {
    if app.params_state.open || app.loadouts_state.open || app.settings_state.open {
        return true;
    }
    if app.modal.is_some() {
        if matches!(app.modal, Some(Modal::Context(_))) && !contains(app.regions.modal, col, row) {
            app.modal = None;
        }
        return true;
    }
    app.script_popup_open()
}

fn context_menu_at(app: &mut TuiApp, col: u16, row: u16) -> Option<ContextMenu> {
    if contains(app.regions.fleet_rows, col, row) {
        fleet_context_menu(app, col, row)
    } else {
        pane_context_menu(app, col, row)
    }
}

fn fleet_context_menu(app: &mut TuiApp, col: u16, row: u16) -> Option<ContextMenu> {
    let (_, index) = app.fleet_row_at(row)?;
    let profile = &app.fleet_model.rows()[index];
    let name = profile.name().to_owned();
    let mut items = Vec::new();
    if profile.loaded() {
        items.push(ContextItem::Select(name.clone()));
    }
    items.push(ContextItem::Mark(name.clone()));
    if profile.loaded() {
        items.extend(
            Screen::ALL
                .iter()
                .filter(|screen| **screen != Screen::Config)
                .map(|screen| ContextItem::Open(name.clone(), *screen)),
        );
    }
    Some(ContextMenu {
        title: name,
        items,
        cursor: 0,
        at: (col, row),
    })
}

fn pane_context_menu(app: &mut TuiApp, col: u16, row: u16) -> Option<ContextMenu> {
    let rects = app.regions.rects;
    let (title, group) = if contains(rects.fleet, col, row) {
        ("Fleet".to_string(), Group::Fleet)
    } else if contains(rects.detail, col, row) {
        (app.screen.label().to_string(), screen_group(app.screen))
    } else if contains(rects.view, col, row) {
        ("View".to_string(), Group::View)
    } else if contains(rects.drawer, col, row) {
        ("Log".to_string(), Group::Logs)
    } else {
        return None;
    };
    let items = Command::ALL
        .iter()
        .filter(|command| command.group() == group)
        .map(|command| ContextItem::Run(*command))
        .collect();
    Some(ContextMenu {
        title,
        items,
        cursor: 0,
        at: (col, row),
    })
}

impl TuiApp {
    /// The menu of the pane the keyboard points at ([`Command::PaneMenu`]):
    /// every command of its group. The Fleet menu also holds the card
    /// assignment and copy actions its action bar has no room for.
    pub(crate) fn pane_menu(&self) -> ContextMenu {
        let rects = self.regions.rects;
        let (title, group, rect) = match self.key_focus {
            Pane::Fleet => ("Fleet", Group::Fleet, rects.fleet),
            Pane::Drawer => ("Log", Group::Logs, rects.drawer),
            Pane::View => ("View", Group::View, rects.view),
            Pane::Detail => (self.screen.label(), screen_group(self.screen), rects.detail),
        };
        let fleet = self.key_focus == Pane::Fleet;
        let config = self.key_focus == Pane::Detail && self.screen == Screen::Config;
        let items = Command::ALL
            .iter()
            .filter(|command| {
                command.group() == group
                    || (fleet && is_fleet_script_action(**command))
                    || (config && is_config_popup(**command))
            })
            .map(|command| ContextItem::Run(*command))
            .collect();
        ContextMenu {
            title: title.to_string(),
            items,
            cursor: 0,
            at: (rect.x + 1, rect.y + 1),
        }
    }
}

/// The popups the Config tab opens (they live in the Bot group).
fn is_config_popup(command: Command) -> bool {
    matches!(
        command,
        Command::Settings | Command::Loadouts | Command::Servers
    )
}

/// The fleet actions that live in the Script group but act on the fleet.
fn is_fleet_script_action(command: Command) -> bool {
    use frontend_core::FleetAction;
    matches!(
        command,
        Command::Fleet(
            FleetAction::Start
                | FleetAction::Stop
                | FleetAction::Assign
                | FleetAction::AssignRestart
                | FleetAction::CopySettings
        )
    )
}
