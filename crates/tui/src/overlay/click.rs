use crate::app::TerminalAction;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{AppAction, TuiApp};
use crate::fleet_card::CardPicker;
use crate::layout::contains;
use crate::palette::PaletteState;
use crate::world_picker::WorldPicker;

use super::{Confirm, ContextMenu, Modal};

impl TuiApp {
    pub(crate) fn modal_click(&mut self, col: u16, row: u16) -> AppAction {
        let inside = contains(self.regions.modal, col, row);
        let item = self.regions.modal_item_at(col, row);
        let Some(modal) = self.modal.take() else {
            return AppAction::Terminal(TerminalAction::None);
        };
        let (keep, action) = match modal {
            Modal::Palette(state) => self.palette_click(state, inside, item),
            Modal::Context(menu) => self.context_click(menu, inside, item),
            Modal::Confirm(confirm) => self.confirm_click(confirm, item),
            Modal::FleetCard(picker) => self.fleet_card_click(picker, inside, item),
            Modal::WorldPicker(picker) => self.world_picker_click(picker, inside, item),
            other => self.modal_click_rest(other, inside),
        };
        if self.modal.is_none() {
            self.modal = keep;
        }
        action
    }

    fn modal_click_rest(&mut self, modal: Modal, inside: bool) -> (Option<Modal>, AppAction) {
        match modal {
            Modal::Help(state) if inside => (
                Some(Modal::Help(state)),
                AppAction::Terminal(TerminalAction::None),
            ),
            Modal::Help(_) | Modal::Message { .. } => {
                (None, AppAction::Terminal(TerminalAction::None))
            }
            Modal::Manual => (
                Some(Modal::Manual),
                AppAction::Terminal(TerminalAction::None),
            ),
            #[cfg(feature = "js")]
            Modal::ProfileImport(view) => (
                Some(Modal::ProfileImport(view)),
                AppAction::Terminal(TerminalAction::None),
            ),
            Modal::NewProfile(view) => (
                Some(Modal::NewProfile(view)),
                AppAction::Terminal(TerminalAction::None),
            ),
            _ => (None, AppAction::Terminal(TerminalAction::None)),
        }
    }

    fn palette_click(
        &mut self,
        mut state: PaletteState,
        inside: bool,
        item: Option<usize>,
    ) -> (Option<Modal>, AppAction) {
        match item {
            Some(index) => {
                state.cursor = index;
                self.palette_key(state, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            }
            None if inside => (
                Some(Modal::Palette(state)),
                AppAction::Terminal(TerminalAction::None),
            ),
            None => (None, AppAction::Terminal(TerminalAction::None)),
        }
    }

    fn context_click(
        &mut self,
        menu: ContextMenu,
        inside: bool,
        item: Option<usize>,
    ) -> (Option<Modal>, AppAction) {
        match item.and_then(|i| menu.items.get(i).cloned()) {
            Some(entry) => (None, self.run_context_item(entry)),
            None if inside => (
                Some(Modal::Context(menu)),
                AppAction::Terminal(TerminalAction::None),
            ),
            None => (None, AppAction::Terminal(TerminalAction::None)),
        }
    }

    fn confirm_click(
        &mut self,
        confirm: Confirm,
        item: Option<usize>,
    ) -> (Option<Modal>, AppAction) {
        match item {
            Some(0) => self.run_confirm(confirm),
            Some(_) => self.cancel_confirm(confirm),
            None => (
                Some(Modal::Confirm(confirm)),
                AppAction::Terminal(TerminalAction::None),
            ),
        }
    }

    fn fleet_card_click(
        &mut self,
        mut picker: CardPicker,
        inside: bool,
        item: Option<usize>,
    ) -> (Option<Modal>, AppAction) {
        match item {
            Some(index) if index == picker.cursor() => match picker.card_at(index) {
                Some(card) => (
                    None,
                    AppAction::Fleet(crate::app::FleetAction::PickFleetCard(card)),
                ),
                None => (
                    Some(Modal::FleetCard(picker)),
                    AppAction::Terminal(TerminalAction::None),
                ),
            },
            Some(index) => {
                picker.select(index);
                (
                    Some(Modal::FleetCard(picker)),
                    AppAction::Terminal(TerminalAction::None),
                )
            }
            None if inside => (
                Some(Modal::FleetCard(picker)),
                AppAction::Terminal(TerminalAction::None),
            ),
            None => (None, AppAction::Terminal(TerminalAction::None)),
        }
    }

    fn world_picker_click(
        &mut self,
        mut picker: WorldPicker,
        inside: bool,
        item: Option<usize>,
    ) -> (Option<Modal>, AppAction) {
        match item {
            Some(index) if index == picker.cursor() => (None, picker.pick(index)),
            Some(index) => {
                picker.put_on(index);
                (
                    Some(Modal::WorldPicker(picker)),
                    AppAction::Terminal(TerminalAction::None),
                )
            }
            None if inside => (
                Some(Modal::WorldPicker(picker)),
                AppAction::Terminal(TerminalAction::None),
            ),
            None => (None, AppAction::Terminal(TerminalAction::None)),
        }
    }

    pub(crate) fn modal_scroll(&mut self, delta: i32) {
        match self.modal.as_mut() {
            Some(Modal::Help(state)) => {
                state.scroll = state.scroll.saturating_add_signed(delta as isize * 3);
            }
            Some(Modal::Palette(state)) => {
                state.cursor = state.cursor.saturating_add_signed(delta as isize);
            }
            Some(Modal::Context(menu)) => {
                menu.cursor = menu
                    .cursor
                    .saturating_add_signed(delta as isize)
                    .min(menu.items.len().saturating_sub(1));
            }
            Some(Modal::Message { scroll, .. }) => {
                *scroll = scroll.saturating_add_signed(delta as i16 * 3);
            }
            Some(Modal::Confirm(confirm)) => {
                let rows = delta as i16 * 3;
                confirm.scroll = confirm.scroll.saturating_add_signed(rows);
            }
            _ => {}
        }
        self.scroll_picker(delta);
    }

    fn scroll_picker(&mut self, delta: i32) {
        match self.modal.as_mut() {
            Some(Modal::FleetCard(picker)) => picker.step(delta as isize),
            Some(Modal::WorldPicker(picker)) => picker.step(delta as isize),
            #[cfg(feature = "js")]
            Some(Modal::ProfileImport(view)) => view.scroll_by(delta),
            _ => {}
        }
    }
}
