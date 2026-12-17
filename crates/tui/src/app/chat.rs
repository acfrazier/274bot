use crate::app::{SessionAction, TerminalAction};
use crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::Frame;

use crate::chat::{Chat, ChatAction};

use super::types::{AppAction, TuiApp};

impl TuiApp {
    /// The Chat tab's keys (only while it has keyboard focus): Space/Enter
    /// → `continue_dialog` / `answer_choice`, Up/Down (j/k) move the option
    /// focus; with script paint, digits and Enter press paint buttons.
    pub(crate) fn chat_on_key(&mut self, key: KeyEvent) -> Option<AppAction> {
        let mut chat = Chat::new(self.chat_data.view(), &mut self.chat, |_| {});
        match chat.on_key(key) {
            action @ (ChatAction::Continue
            | ChatAction::Answer(_)
            | ChatAction::PaintButton(_)
            | ChatAction::PaintChrome(_)) => Some(AppAction::Session(SessionAction::Chat(action))),
            ChatAction::None => None,
        }
    }

    /// A click inside the drawn chat pane: answer, continue or a paint
    /// button / chrome row.
    pub(crate) fn chat_click(&mut self, col: u16, row: u16) -> AppAction {
        let area = self.chat_area;
        let mut chat = Chat::new(self.chat_data.view(), &mut self.chat, |_| {});
        match chat.on_click(area, col, row) {
            action @ (ChatAction::Continue
            | ChatAction::Answer(_)
            | ChatAction::PaintButton(_)
            | ChatAction::PaintChrome(_)) => AppAction::Session(SessionAction::Chat(action)),
            ChatAction::None => AppAction::Terminal(TerminalAction::None),
        }
    }

    pub(crate) fn draw_chat(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let chat = Chat::new(self.chat_data.view(), &mut self.chat, |_| {});
        frame.render_widget(chat, area);
    }
}
