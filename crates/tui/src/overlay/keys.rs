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
            return AppAction::None;
        };
        let (keep, action) = match modal {
            Modal::Help(state) => (self.help_key(state, key), AppAction::None),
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
            Modal::NewProfile(view) => {
                (Some(Modal::NewProfile(view)), AppAction::NewProfileKey(key))
            }
            _ => (None, AppAction::None),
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
            KeyCode::Esc => return (None, AppAction::None),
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
        (Some(Modal::Palette(state)), AppAction::None)
    }

    fn palette_run(&mut self, mut state: PaletteState) -> (Option<Modal>, AppAction) {
        let commands = palette_commands(self, &state.query);
        let Some(&command) = commands.get(state.cursor) else {
            return (Some(Modal::Palette(state)), AppAction::None);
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
                (Some(Modal::Confirm(confirm)), AppAction::None)
            }
        }
    }

    pub(super) fn run_confirm(&mut self, confirm: Confirm) -> (Option<Modal>, AppAction) {
        match &confirm.kind {
            ConfirmKind::Remove(name) => (None, AppAction::Remove(name.clone())),
            ConfirmKind::MemoryRelog(name) => (None, AppAction::MemoryRelogNow(name.clone())),
            ConfirmKind::Quit => {
                self.quit = true;
                (None, AppAction::Quit)
            }
            ConfirmKind::RestartSettings { .. } => (None, AppAction::ScriptRestartSettings),
            ConfirmKind::FleetPlan { action, .. } => (None, AppAction::RunFleetPlan(*action)),
            ConfirmKind::TakeControl { act, .. } => {
                let action = self.take_control_and_send(act);
                (None, action)
            }
            ConfirmKind::Luau(frontend_core::luau_prefs::LuauPrompt::FirstEnable) => {
                self.run_luau_enable(confirm)
            }
            ConfirmKind::Luau(frontend_core::luau_prefs::LuauPrompt::Disable) => {
                self.run_luau_disable(confirm)
            }
        }
    }

    fn run_luau_enable(&mut self, mut confirm: Confirm) -> (Option<Modal>, AppAction) {
        if confirm.luau_setting_waiting {
            return (Some(Modal::Confirm(confirm)), AppAction::None);
        }
        if self.luau_setting.prompt().is_none() {
            let _ = self.luau_setting.request(true);
        }
        match self.luau_setting.confirm() {
            Some(action) => {
                confirm.luau_enable_submitted = true;
                confirm.luau_setting_waiting = true;
                (Some(Modal::Confirm(confirm)), AppAction::Luau(action))
            }
            None => (Some(Modal::Confirm(confirm)), AppAction::None),
        }
    }

    fn run_luau_disable(&mut self, mut confirm: Confirm) -> (Option<Modal>, AppAction) {
        if confirm.luau_setting_waiting {
            return (Some(Modal::Confirm(confirm)), AppAction::None);
        }
        match self.luau_setting.confirm() {
            Some(action) => {
                confirm.luau_setting_waiting = true;
                (Some(Modal::Confirm(confirm)), AppAction::Luau(action))
            }
            None => (Some(Modal::Confirm(confirm)), AppAction::None),
        }
    }

    pub(super) fn cancel_confirm(&mut self, confirm: Confirm) -> (Option<Modal>, AppAction) {
        if matches!(&confirm.kind, ConfirmKind::Luau(_)) && confirm.luau_setting_waiting {
            return (Some(Modal::Confirm(confirm)), AppAction::None);
        }
        if matches!(&confirm.kind, ConfirmKind::Luau(_)) {
            self.luau_setting.cancel();
        }
        let action = match &confirm.kind {
            ConfirmKind::RestartSettings { .. } => AppAction::ScriptRestartLater,
            ConfirmKind::FleetPlan { .. } => AppAction::CancelFleetPlan,
            _ => AppAction::None,
        };
        (None, action)
    }

    fn context_key(&mut self, mut menu: ContextMenu, key: KeyEvent) -> (Option<Modal>, AppAction) {
        match key.code {
            KeyCode::Esc => return (None, AppAction::None),
            KeyCode::Up | KeyCode::Char('k') => menu.cursor = menu.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                menu.cursor = (menu.cursor + 1).min(menu.items.len().saturating_sub(1));
            }
            KeyCode::Enter => {
                let Some(item) = menu.items.get(menu.cursor).cloned() else {
                    return (None, AppAction::None);
                };
                return (None, self.run_context_item(item));
            }
            _ => {}
        }
        (Some(Modal::Context(menu)), AppAction::None)
    }

    pub(super) fn run_context_item(&mut self, item: ContextItem) -> AppAction {
        match item {
            ContextItem::Select(name) => self.select_bot(&name),
            ContextItem::Mark(name) => self
                .fleet_model
                .index_of_name(&name)
                .and_then(|index| crate::fleet::toggled_mark(&self.fleet_model, index))
                .map_or(AppAction::None, |(name, on)| AppAction::SetMark(name, on)),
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
            KeyCode::Esc => return (None, AppAction::None),
            KeyCode::Up => KeyCode::Char('w'),
            KeyCode::Down => KeyCode::Char('s'),
            KeyCode::Left => KeyCode::Char('a'),
            KeyCode::Right => KeyCode::Char('d'),
            other => other,
        };
        let yaw = self.camera_yaw();
        let action = match self.here {
            Some(here) => wasd_step((here.x, here.z, here.level), code, yaw)
                .map_or(AppAction::None, |(x, z, level)| {
                    AppAction::WalkTile(Tile { x, z, level })
                }),
            None => AppAction::None,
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
                AppAction::None,
            ),
            KeyCode::Down | KeyCode::Char('j') => (
                Some(Modal::Message {
                    scroll: scroll.saturating_add(1),
                    title,
                    text,
                }),
                AppAction::None,
            ),
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => (None, AppAction::None),
            _ => (
                Some(Modal::Message {
                    scroll,
                    title,
                    text,
                }),
                AppAction::None,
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
            Some(ImportAction::Close) => (None, AppAction::ProfileImport(ImportAction::Close)),
            Some(action) => (
                Some(Modal::ProfileImport(view)),
                AppAction::ProfileImport(action),
            ),
            None => (Some(Modal::ProfileImport(view)), AppAction::None),
        }
    }

    fn fleet_card_key(
        &mut self,
        mut picker: CardPicker,
        key: KeyEvent,
    ) -> (Option<Modal>, AppAction) {
        match key.code {
            KeyCode::Enter => match picker.highlighted() {
                Some(card) => (None, AppAction::PickFleetCard(card)),
                None => (Some(Modal::FleetCard(picker)), AppAction::None),
            },
            KeyCode::Esc => (None, AppAction::None),
            other => {
                move_picker(&mut picker, other);
                (Some(Modal::FleetCard(picker)), AppAction::None)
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
            KeyCode::Esc => (None, AppAction::None),
            other => {
                move_picker(&mut picker, other);
                (Some(Modal::WorldPicker(picker)), AppAction::None)
            }
        }
    }
}
