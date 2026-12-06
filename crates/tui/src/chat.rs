//! The game chat / NPC dialogue pane (spec
//! `2026-09-01-headless-tui-design.md`). Below the map it shows the public
//! chat ring — the snapshot's `chat_lines`, newest first, client-shaped —
//! until a chat modal is open; then it shows `chat_modal_texts` plus any
//! `chat_options`, and Space/Enter (or a click) continues the dialog
//! (`continue_dialog`) or answers the focused choice (`answer_choice`) to
//! unstick NPC chat the guardian is not handling. The send hook is a
//! `FnMut(ChatAction)` like the map's walk hook — nothing is queued until
//! `tui-play` wires it to the core's chat accessors.

use crossterm::event::{KeyCode, KeyEvent};

use api::snapshot::{ChatLineView, ChatOptionView};
use frontend_core::scripts::{PaintButtonView, PaintView};
use ratatui::layout::{Position, Rect};

mod paint;

pub(crate) use paint::paint_chrome_rows;

/// One chat interaction the operator triggered. `Answer` carries the
/// 1-based option index, matching `Interactions::answer_choice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatAction {
    /// Press the chat modal's Continue button.
    Continue,
    /// Press the chat modal's `option`-th BUTTON_OK choice (1-based).
    Answer(usize),
    /// Press the `index`-th advertised script paint button (0-based).
    PaintButton(usize),
    /// Choose the `index`-th advertised strip/rail/tabs row (see
    /// [`paint_chrome_rows`] order).
    PaintChrome(usize),
    /// The key/click was ignored.
    None,
}

/// Mutable chat-pane state kept across frames: the focused option row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChatState {
    /// The operator's focused option (0-based into `chat_options`).
    pub choice: usize,
    /// The operator's focused paint button (0-based into `buttons`).
    pub paint_choice: usize,
}

/// The chat pane's snapshot-backed read view.
#[derive(Debug, Clone, Copy)]
pub struct ChatView<'a> {
    /// The public chat ring, newest first.
    pub lines: &'a [ChatLineView],
    /// The chat modal's text pages.
    pub modal_texts: &'a [String],
    /// The chat modal's BUTTON_OK choices.
    pub options: &'a [ChatOptionView],
    /// A BUTTON_CONTINUE component is up.
    pub has_continue: bool,
    /// The focused slot's script paint frame; the pane shows it instead
    /// of the ring while it is non-empty (see [`ChatView::paint_showing`]).
    pub script_paint: Option<PaintView<'a>>,
    /// Operator toggle: show the game chat even while the script paints
    /// (the `p` key flips it).
    pub show_game_chat: bool,
}

/// A chat modal is open when the snapshot shows dialog text, choices, or
/// a Continue button — any of the three means the pane switches from the
/// public ring to the dialogue.
pub fn chat_modal_open(view: &ChatView<'_>) -> bool {
    !view.modal_texts.is_empty() || !view.options.is_empty() || view.has_continue
}

/// A recorded paint frame counts as content when it advertises a title,
/// body rows, buttons, a strip, a rail with names, a footer or tabs.
fn paint_has_content(p: PaintView<'_>) -> bool {
    p.title().is_some()
        || !p.lines().is_empty()
        || p.buttons().len() != 0
        || p.strip().is_some()
        || p.rail().is_some_and(|r| !r.names().is_empty())
        || p.footer().is_some()
        || p.tabs().len() != 0
}

impl<'a> ChatView<'a> {
    /// A recorded script paint is showing when the pane has one and the
    /// operator has not toggled back to the game chat. A modal always
    /// wins (the operator must answer the dialogue).
    fn paint_showing(&self) -> bool {
        !self.show_game_chat && self.script_paint.is_some_and(paint_has_content)
    }

    fn paint_button_count(&self) -> usize {
        self.script_paint.map_or(0, |p| p.buttons().len())
    }

    fn paint_buttons(&self) -> impl Iterator<Item = PaintButtonView<'a>> + 'a {
        self.script_paint.into_iter().flat_map(|p| p.buttons())
    }

    /// Preferred outer height for the ordinary app layout. Paint buttons
    /// get their advertised rows instead of competing with the historic
    /// six-row chat allocation; the cap keeps the rest of the TUI useful.
    pub(crate) fn preferred_height(&self) -> u16 {
        const DEFAULT_HEIGHT: u16 = 6;
        const MAX_PAINT_HEIGHT: u16 = 14;

        if chat_modal_open(self) || !self.paint_showing() {
            return DEFAULT_HEIGHT;
        }
        let paint = self.script_paint.expect("paint_showing requires paint");
        let chrome_rows = paint_chrome_rows(paint).len();
        if chrome_rows == 0 && self.paint_button_count() == 0 {
            return DEFAULT_HEIGHT;
        }
        let content_rows = usize::from(paint.title().is_some()) + paint.lines().len();
        let footer_rows = usize::from(paint.footer().is_some());
        let rows = 2usize
            .saturating_add(chrome_rows)
            .saturating_add(content_rows)
            .saturating_add(footer_rows)
            .saturating_add(1)
            .saturating_add(paint.buttons().len());
        u16::try_from(rows)
            .unwrap_or(u16::MAX)
            .clamp(DEFAULT_HEIGHT, MAX_PAINT_HEIGHT)
    }
}

/// The chat pane widget. Cheap to rebuild each frame (borrows only); the
/// send hook is called from `on_key` / `on_click`, not from the render.
pub struct Chat<'a, F> {
    pub view: ChatView<'a>,
    pub state: &'a mut ChatState,
    /// The interaction hook: `Continue` / `Answer` when the operator
    /// advances a dialog.
    pub send: F,
}

impl<'a, F: FnMut(ChatAction)> Chat<'a, F> {
    pub fn new(view: ChatView<'a>, state: &'a mut ChatState, send: F) -> Self {
        Self { view, state, send }
    }

    /// Space / Enter continue the dialog (answering the focused option
    /// when one is up); Up/Down and j/k move the option focus; paint
    /// buttons use digits / j/k+Enter while paint-showing. Modal wins.
    pub fn on_key(&mut self, key: KeyEvent) -> ChatAction {
        if chat_modal_open(&self.view) {
            return self.on_modal_key(key);
        }
        if self.view.paint_showing() && self.view.paint_button_count() != 0 {
            return self.on_paint_key(key);
        }
        ChatAction::None
    }

    fn on_modal_key(&mut self, key: KeyEvent) -> ChatAction {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.view.options.len() > 1 {
                    self.state.choice = self
                        .state
                        .choice
                        .saturating_sub(1)
                        .min(self.view.options.len() - 1);
                }
                ChatAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.view.options.len() > 1 {
                    self.state.choice = (self.state.choice + 1).min(self.view.options.len() - 1);
                }
                ChatAction::None
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                let action = self.confirm();
                (self.send)(action);
                action
            }
            _ => ChatAction::None,
        }
    }

    fn on_paint_key(&mut self, key: KeyEvent) -> ChatAction {
        let n = self.view.paint_button_count();
        if n == 0 {
            return ChatAction::None;
        }
        self.state.paint_choice = self.state.paint_choice.min(n - 1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.state.paint_choice = self.state.paint_choice.saturating_sub(1);
                ChatAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.state.paint_choice = (self.state.paint_choice + 1).min(n - 1);
                ChatAction::None
            }
            KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                let index = (c as u8 - b'1') as usize;
                if index < n {
                    let action = ChatAction::PaintButton(index);
                    (self.send)(action);
                    action
                } else {
                    ChatAction::None
                }
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                let action = ChatAction::PaintButton(self.state.paint_choice);
                (self.send)(action);
                action
            }
            _ => ChatAction::None,
        }
    }

    /// A click inside the pane: an option row answers that choice, any
    /// other row continues the dialog. Paint-showing clicks hit advertised
    /// buttons instead of the chat accessors. `area` is the pane's buffer rect;
    /// `(col, row)` is the click's buffer position.
    pub fn on_click(&mut self, area: Rect, col: u16, row: u16) -> ChatAction {
        if !area.contains(Position::new(col, row)) {
            return ChatAction::None;
        }
        let action = if chat_modal_open(&self.view) {
            self.modal_click_action(area, row)
        } else if self.view.paint_showing() {
            self.paint_click_action(area, col, row)
        } else if self.view.options.is_empty() {
            ChatAction::Continue
        } else {
            ChatAction::None
        };
        if action != ChatAction::None {
            (self.send)(action);
        }
        action
    }

    /// The modal click outcome: with no options any row continues; with
    /// options, a row at or after the first option row answers it (options
    /// start after the border, the modal text lines, and one blank row,
    /// mirroring the render layout).
    fn modal_click_action(&mut self, area: Rect, row: u16) -> ChatAction {
        if self.view.options.is_empty() {
            return ChatAction::Continue;
        }
        let text_lines: usize = self
            .view
            .modal_texts
            .iter()
            .map(|t| t.split('\n').count())
            .sum();
        let options_start = area.y + 1 + text_lines as u16 + 1;
        let offset = row.saturating_sub(options_start) as usize;
        if offset < self.view.options.len() {
            self.state.choice = offset;
            return ChatAction::Answer(offset + 1);
        }
        ChatAction::None
    }

    /// The confirm action for Space/Enter: the focused option when options
    /// are up, else Continue when a Continue button is up, else nothing.
    fn confirm(&mut self) -> ChatAction {
        if !self.view.options.is_empty() {
            let choice = self.state.choice.min(self.view.options.len() - 1);
            self.state.choice = choice;
            ChatAction::Answer(choice + 1)
        } else if self.view.has_continue {
            ChatAction::Continue
        } else {
            ChatAction::None
        }
    }
}
