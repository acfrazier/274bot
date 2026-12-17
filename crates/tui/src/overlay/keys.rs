use crate::app::{
    MarkAction, ProfileAction, ScriptSettingsAction, ScriptsAction, SessionAction, TerminalAction,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use nav_planner::tile::Tile;

use crate::app::{wasd_step, AppAction, TuiApp};
use crate::fleet_card::CardPicker;
use crate::help::HelpState;
use crate::palette::{palette_commands, PaletteState};
#[cfg(feature = "js")]
use crate::profile_import::{ImportAction, ImportView};
use crate::world_picker::WorldPicker;

use super::{is_text, Confirm, ConfirmKind, ContextItem, ContextMenu, Modal};

/// Keyboard navigation shared by the card and world pickers.
trait PickerNav {
    fn nav_step(&mut self, delta: isize);
    fn nav_jump(&mut self, last: bool);
}

impl PickerNav for CardPicker {
    fn nav_step(&mut self, delta: isize) {
        self.step(delta);
    }

    fn nav_jump(&mut self, last: bool) {
        self.jump(last);
    }
}

impl PickerNav for WorldPicker {
    fn nav_step(&mut self, delta: isize) {
        self.step(delta);
    }

    fn nav_jump(&mut self, last: bool) {
        self.jump(last);
    }
}

fn move_picker<P: PickerNav>(picker: &mut P, code: KeyCode) {
    match code {
        KeyCode::Up | KeyCode::Char('k') => picker.nav_step(-1),
        KeyCode::Down | KeyCode::Char('j') => picker.nav_step(1),
        KeyCode::PageUp => picker.nav_step(-10),
        KeyCode::PageDown => picker.nav_step(10),
        KeyCode::Home => picker.nav_jump(false),
        KeyCode::End => picker.nav_jump(true),
        _ => {}
    }
}

fn help_scroll(scroll: usize, code: KeyCode) -> usize {
    match code {
        KeyCode::Up => scroll.saturating_sub(1),
        KeyCode::Down => scroll.saturating_add(1),
        KeyCode::PageUp => scroll.saturating_sub(10),
        KeyCode::PageDown => scroll.saturating_add(10),
        KeyCode::Home => 0,
        _ => scroll,
    }
}

fn palette_cursor(cursor: usize, code: KeyCode) -> usize {
    match code {
        KeyCode::Up => cursor.saturating_sub(1),
        KeyCode::Down => cursor.saturating_add(1),
        KeyCode::PageUp => cursor.saturating_sub(10),
        KeyCode::PageDown => cursor.saturating_add(10),
        KeyCode::Home => 0,
        KeyCode::End => usize::MAX,
        _ => cursor,
    }
}

fn confirm_scroll(scroll: u16, code: KeyCode) -> u16 {
    match code {
        KeyCode::Up | KeyCode::Char('k') => scroll.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => scroll.saturating_add(1),
        KeyCode::PageUp => scroll.saturating_sub(10),
        KeyCode::PageDown => scroll.saturating_add(10),
        KeyCode::Home => 0,
        KeyCode::End => u16::MAX,
        _ => scroll,
    }
}

impl TuiApp {
    pub(crate) fn modal_key(&mut self, key: KeyEvent) -> AppAction {
        let Some(modal) = self.modal.take() else {
            return AppAction::Terminal(TerminalAction::None);
        };
        let (keep, action) = match modal {
            Modal::Help(state) => (
                self.help_key(state, key),
                AppAction::Terminal(TerminalAction::None),
            ),
            Modal::Palette(state) => self.palette_key(state, key),
            Modal::Confirm(confirm) => self.confirm_key(confirm, key),
            Modal::FleetCard(picker) => self.fleet_card_key(picker, key),
            Modal::WorldPicker(picker) => self.world_picker_key(picker, key),
            Modal::Context(menu) => self.context_key(menu, key),
            other => self.modal_key_rest(other, key),
        };
        if self.modal.is_none() {
            self.modal = keep;
        }
        action
    }

    fn modal_key_rest(&mut self, modal: Modal, key: KeyEvent) -> (Option<Modal>, AppAction) {
        match modal {
            Modal::Message {
                scroll,
                title,
                text,
            } => self.message_key(scroll, title, text, key),
            Modal::Manual => self.manual_key(key),
            #[cfg(feature = "js")]
            Modal::ProfileImport(view) => self.profile_import_key(view, key),
            Modal::NewProfile(view) => (
                Some(Modal::NewProfile(view)),
                AppAction::Profile(ProfileAction::NewProfileKey(key)),
            ),
            _ => (None, AppAction::Terminal(TerminalAction::None)),
        }
    }

    fn help_key(&mut self, mut state: HelpState, key: KeyEvent) -> Option<Modal> {
        match key.code {
            KeyCode::Esc | KeyCode::F(1) => return None,
            KeyCode::Backspace => {
                state.query.pop();
                state.scroll = 0;
            }
            KeyCode::Char(c) if is_text(&key) => {
                state.query.push(c);
                state.scroll = 0;
            }
            _ => state.scroll = help_scroll(state.scroll, key.code),
        }
        Some(Modal::Help(state))
    }

    pub(super) fn palette_key(
        &mut self,
        mut state: PaletteState,
        key: KeyEvent,
    ) -> (Option<Modal>, AppAction) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => return (None, AppAction::Terminal(TerminalAction::None)),
            KeyCode::Enter => return self.palette_run(state),
            KeyCode::Char('p') if ctrl => state.cursor = state.cursor.saturating_sub(1),
            KeyCode::Char('n') if ctrl => state.cursor = state.cursor.saturating_add(1),
            KeyCode::Backspace => {
                state.query.pop();
                state.cursor = 0;
                state.note = None;
            }
            KeyCode::Char(c) if is_text(&key) => {
                state.query.push(c);
                state.cursor = 0;
                state.note = None;
            }
            _ => state.cursor = palette_cursor(state.cursor, key.code),
        }
        let len = palette_commands(self, &state.query).len();
        state.cursor = state.cursor.min(len.saturating_sub(1));
        (
            Some(Modal::Palette(state)),
            AppAction::Terminal(TerminalAction::None),
        )
    }

    fn palette_run(&mut self, mut state: PaletteState) -> (Option<Modal>, AppAction) {
        let commands = palette_commands(self, &state.query);
        let Some(&command) = commands.get(state.cursor) else {
            return (
                Some(Modal::Palette(state)),
                AppAction::Terminal(TerminalAction::None),
            );
        };
        match command.availability(self) {
            Ok(()) => (None, self.run_command(command)),
            Err(reason) => {
                state.note = Some(reason.text());
                (
                    Some(Modal::Palette(state)),
                    self.unavailable(command, reason),
                )
            }
        }
    }

    fn confirm_key(&mut self, mut confirm: Confirm, key: KeyEvent) -> (Option<Modal>, AppAction) {
        match key.code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => self.run_confirm(confirm),
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => self.cancel_confirm(confirm),
            _ => {
                confirm.scroll = confirm_scroll(confirm.scroll, key.code);
                (
                    Some(Modal::Confirm(confirm)),
                    AppAction::Terminal(TerminalAction::None),
                )
            }
        }
    }

    pub(super) fn run_confirm(&mut self, confirm: Confirm) -> (Option<Modal>, AppAction) {
        match &confirm.kind {
            ConfirmKind::Remove(name) => (
                None,
                AppAction::Session(SessionAction::Remove(name.clone())),
            ),
            ConfirmKind::MemoryRelog(name) => (
                None,
                AppAction::Session(SessionAction::MemoryRelogNow(name.clone())),
            ),
            ConfirmKind::Quit => {
                self.quit = true;
                (None, AppAction::Session(SessionAction::Quit))
            }
            ConfirmKind::RestartSettings { .. } => (
                None,
                AppAction::Scripts(ScriptsAction::Settings(
                    ScriptSettingsAction::ScriptRestartSettings,
                )),
            ),
            ConfirmKind::FleetPlan { action, .. } => (
                None,
                AppAction::Fleet(crate::app::FleetAction::RunFleetPlan(*action)),
            ),
            ConfirmKind::TakeControl { act, .. } => {
                let action = self.take_control_and_send(act);
                (None, action)
            }
        }
    }

    pub(super) fn cancel_confirm(&mut self, confirm: Confirm) -> (Option<Modal>, AppAction) {
        let action = match &confirm.kind {
            ConfirmKind::RestartSettings { .. } => AppAction::Scripts(ScriptsAction::Settings(
                ScriptSettingsAction::ScriptRestartLater,
            )),
            ConfirmKind::FleetPlan { .. } => {
                AppAction::Fleet(crate::app::FleetAction::CancelFleetPlan)
            }
            _ => AppAction::Terminal(TerminalAction::None),
        };
        (None, action)
    }

    fn context_key(&mut self, mut menu: ContextMenu, key: KeyEvent) -> (Option<Modal>, AppAction) {
        match key.code {
            KeyCode::Esc => return (None, AppAction::Terminal(TerminalAction::None)),
            KeyCode::Up | KeyCode::Char('k') => menu.cursor = menu.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                menu.cursor = (menu.cursor + 1).min(menu.items.len().saturating_sub(1));
            }
            KeyCode::Enter => {
                let Some(item) = menu.items.get(menu.cursor).cloned() else {
                    return (None, AppAction::Terminal(TerminalAction::None));
                };
                return (None, self.run_context_item(item));
            }
            _ => {}
        }
        (
            Some(Modal::Context(menu)),
            AppAction::Terminal(TerminalAction::None),
        )
    }

    pub(super) fn run_context_item(&mut self, item: ContextItem) -> AppAction {
        match item {
            ContextItem::Select(name) => self.select_bot(&name),
            ContextItem::Mark(name) => self
                .fleet_model
                .index_of_name(&name)
                .and_then(|index| crate::fleet::toggled_mark(&self.fleet_model, index))
                .map_or(AppAction::Terminal(TerminalAction::None), |(name, on)| {
                    AppAction::Marks(MarkAction::SetMark(name, on))
                }),
            ContextItem::Open(name, screen) => {
                let select = self.select_bot(&name);
                let show = self.show_screen(screen);
                AppAction::batch(select, show)
            }
            ContextItem::Scene(row) => self.run_scene_act(row.act),
            ContextItem::Run(command) => match command.availability(self) {
                Ok(()) => self.run_command(command),
                Err(reason) => self.unavailable(command, reason),
            },
        }
    }

    fn manual_key(&mut self, key: KeyEvent) -> (Option<Modal>, AppAction) {
        let code = match key.code {
            KeyCode::Esc => return (None, AppAction::Terminal(TerminalAction::None)),
            KeyCode::Up => KeyCode::Char('w'),
            KeyCode::Down => KeyCode::Char('s'),
            KeyCode::Left => KeyCode::Char('a'),
            KeyCode::Right => KeyCode::Char('d'),
            other => other,
        };
        let yaw = self.camera_yaw();
        let action = match self.here {
            Some(here) => wasd_step((here.x, here.z, here.level), code, yaw).map_or(
                AppAction::Terminal(TerminalAction::None),
                |(x, z, level)| {
                    AppAction::Map(crate::app::MapAction::WalkTile(Tile { x, z, level }))
                },
            ),
            None => AppAction::Terminal(TerminalAction::None),
        };
        (Some(Modal::Manual), action)
    }

    fn message_key(
        &mut self,
        scroll: u16,
        title: String,
        text: String,
        key: KeyEvent,
    ) -> (Option<Modal>, AppAction) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => (
                Some(Modal::Message {
                    scroll: scroll.saturating_sub(1),
                    title,
                    text,
                }),
                AppAction::Terminal(TerminalAction::None),
            ),
            KeyCode::Down | KeyCode::Char('j') => (
                Some(Modal::Message {
                    scroll: scroll.saturating_add(1),
                    title,
                    text,
                }),
                AppAction::Terminal(TerminalAction::None),
            ),
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                (None, AppAction::Terminal(TerminalAction::None))
            }
            _ => (
                Some(Modal::Message {
                    scroll,
                    title,
                    text,
                }),
                AppAction::Terminal(TerminalAction::None),
            ),
        }
    }

    #[cfg(feature = "js")]
    fn profile_import_key(
        &mut self,
        mut view: ImportView,
        key: KeyEvent,
    ) -> (Option<Modal>, AppAction) {
        match view.on_key(key) {
            Some(ImportAction::Close) => (
                None,
                AppAction::Profile(ProfileAction::ProfileImport(ImportAction::Close)),
            ),
            Some(action) => (
                Some(Modal::ProfileImport(view)),
                AppAction::Profile(ProfileAction::ProfileImport(action)),
            ),
            None => (
                Some(Modal::ProfileImport(view)),
                AppAction::Terminal(TerminalAction::None),
            ),
        }
    }

    fn fleet_card_key(
        &mut self,
        mut picker: CardPicker,
        key: KeyEvent,
    ) -> (Option<Modal>, AppAction) {
        match key.code {
            KeyCode::Enter => match picker.highlighted() {
                Some(card) => (
                    None,
                    AppAction::Fleet(crate::app::FleetAction::PickFleetCard(card)),
                ),
                None => (
                    Some(Modal::FleetCard(picker)),
                    AppAction::Terminal(TerminalAction::None),
                ),
            },
            KeyCode::Esc => (None, AppAction::Terminal(TerminalAction::None)),
            other => {
                move_picker(&mut picker, other);
                (
                    Some(Modal::FleetCard(picker)),
                    AppAction::Terminal(TerminalAction::None),
                )
            }
        }
    }

    fn world_picker_key(
        &mut self,
        mut picker: WorldPicker,
        key: KeyEvent,
    ) -> (Option<Modal>, AppAction) {
        match key.code {
            KeyCode::Enter => (None, picker.pick(picker.cursor())),
            KeyCode::Esc => (None, AppAction::Terminal(TerminalAction::None)),
            other => {
                move_picker(&mut picker, other);
                (
                    Some(Modal::WorldPicker(picker)),
                    AppAction::Terminal(TerminalAction::None),
                )
            }
        }
    }
}
