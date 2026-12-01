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
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};

use api::snapshot::{ChatLineView, ChatOptionView};
use frontend_core::scripts::{PaintButtonView, PaintView};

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

impl<'a> ChatView<'a> {
    /// A recorded script paint is showing when the pane has one and the
    /// operator has not toggled back to the game chat. A modal always
    /// wins (the operator must answer the dialogue).
    fn paint_showing(&self) -> bool {
        !self.show_game_chat
            && self.script_paint.is_some_and(|p| {
                p.title().is_some()
                    || !p.lines().is_empty()
                    || p.buttons().len() != 0
                    || p.strip().is_some()
                    || p.rail().is_some_and(|r| !r.names().is_empty())
                    || p.footer().is_some()
                    || p.tabs().len() != 0
            })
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

#[derive(Debug)]
struct PaintButtonLayout {
    index: usize,
    row: Rect,
    hit: Rect,
    text: String,
    /// A host control the run does not take now: drawn dim.
    enabled: bool,
}

#[derive(Debug)]
struct PaintChromeLayout {
    row: Rect,
    hit: Rect,
    text: String,
}

#[derive(Debug)]
pub(crate) struct PaintLayout {
    content: Rect,
    chrome: Vec<PaintChromeLayout>,
    buttons: Vec<PaintButtonLayout>,
    footer: Option<Rect>,
}

/// Compute the paint rows once for both rendering and pointer dispatch.
/// Buttons are pinned to the bottom of the inner pane; if they cannot all
/// fit, the visible window always contains the focused button.
pub(crate) fn paint_chrome_rows(paint: PaintView<'_>) -> Vec<(String, String, String)> {
    let mut rows = Vec::new();
    if let Some(strip) = paint.strip() {
        for name in strip.names() {
            let marker = if strip.selected() == *name { "*" } else { " " };
            rows.push((
                format!("strip:{}", strip.id()),
                name.clone(),
                format!("[{marker}] {name}"),
            ));
        }
    }
    for band in paint.tabs() {
        for name in band.names() {
            let marker = if band.selected() == *name { "*" } else { " " };
            rows.push((
                format!("tabs:{}", band.id()),
                name.clone(),
                format!("  tab [{marker}] {name}"),
            ));
        }
    }
    if let Some(rail) = paint.rail() {
        for name in rail.names() {
            let marker = if rail.selected() == *name { "*" } else { " " };
            rows.push((
                format!("rail:{}", rail.id()),
                name.clone(),
                format!("  rail [{marker}] {name}"),
            ));
        }
    }
    rows
}

pub(crate) fn paint_layout(view: &ChatView<'_>, state: &ChatState, area: Rect) -> PaintLayout {
    let inner = Block::default().borders(Borders::ALL).inner(area);
    let paint = view.script_paint.expect("paint_layout requires paint");
    let chrome_source = paint_chrome_rows(paint);
    let button_count = view.paint_button_count();
    let footer_rows = u16::from(paint.footer().is_some());
    let mut budget = inner.height.saturating_sub(footer_rows);
    let chrome_take = chrome_source.len().min(usize::from(budget));
    budget = budget.saturating_sub(chrome_take as u16);
    let visible_count = button_count.min(usize::from(budget));
    if inner.width == 0 {
        return PaintLayout {
            content: inner,
            chrome: Vec::new(),
            buttons: Vec::new(),
            footer: None,
        };
    }

    let mut y = inner.y;
    let chrome: Vec<PaintChromeLayout> = chrome_source
        .into_iter()
        .take(chrome_take)
        .map(|(_key, _name, text)| {
            let row = Rect::new(inner.x, y, inner.width, 1);
            y = y.saturating_add(1);
            let hit_width = Line::from(text.as_str())
                .width()
                .min(usize::from(inner.width)) as u16;
            PaintChromeLayout {
                row,
                hit: Rect::new(row.x, row.y, hit_width, 1),
                text,
            }
        })
        .collect();
    let footer = if footer_rows > 0 {
        Some(Rect::new(
            inner.x,
            inner.y + inner.height - 1,
            inner.width,
            1,
        ))
    } else {
        None
    };
    let focus = state.paint_choice.min(button_count.saturating_sub(1));
    let first = if visible_count == 0 {
        0
    } else {
        focus
            .saturating_add(1)
            .saturating_sub(visible_count)
            .min(button_count.saturating_sub(visible_count))
    };
    let buttons_y = inner.y + inner.height - footer_rows - visible_count as u16;
    let content_bottom = if visible_count > 0 {
        buttons_y.saturating_sub(1)
    } else if footer_rows > 0 {
        inner.y + inner.height - footer_rows - 1
    } else {
        inner.y + inner.height
    };
    let content = Rect::new(inner.x, y, inner.width, content_bottom.saturating_sub(y));
    let buttons = if visible_count == 0 {
        Vec::new()
    } else {
        view.paint_buttons()
            .skip(first)
            .take(visible_count)
            .enumerate()
            .map(|(visible_index, button)| {
                let index = first + visible_index;
                let marker = if index == focus { "> " } else { "  " };
                let text = format!("{marker}[{}] {}", index + 1, button.label());
                let row = Rect::new(inner.x, buttons_y + visible_index as u16, inner.width, 1);
                let hit_width = Line::from(text.as_str())
                    .width()
                    .min(usize::from(inner.width)) as u16;
                PaintButtonLayout {
                    index,
                    row,
                    hit: Rect::new(row.x, row.y, hit_width, 1),
                    text,
                    enabled: button.enabled(),
                }
            })
            .collect()
    };
    PaintLayout {
        content,
        chrome,
        buttons,
        footer,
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
            if self.view.options.is_empty() {
                ChatAction::Continue
            } else {
                // Options start after the border, the modal text lines, and
                // one blank row (mirrors the render layout).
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
                    ChatAction::Answer(offset + 1)
                } else {
                    ChatAction::None
                }
            }
        } else if self.view.paint_showing() {
            let layout = paint_layout(&self.view, self.state, area);
            if let Some(index) = layout
                .chrome
                .iter()
                .position(|entry| entry.hit.contains(Position::new(col, row)))
            {
                ChatAction::PaintChrome(index)
            } else {
                layout
                    .buttons
                    .iter()
                    .find(|button| button.hit.contains(Position::new(col, row)))
                    .map_or(ChatAction::None, |button| {
                        self.state.paint_choice = button.index;
                        ChatAction::PaintButton(button.index)
                    })
            }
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

impl<'a, F: FnMut(ChatAction)> Widget for Chat<'a, F> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let title = if chat_modal_open(&self.view) {
            "dialogue"
        } else if self.view.paint_showing() {
            "script paint"
        } else {
            "chat"
        };
        let block = Block::default().borders(Borders::ALL).title(title);
        let inner = block.inner(area);
        block.render(area, buf);
        if chat_modal_open(&self.view) {
            let mut lines: Vec<Line> = Vec::new();
            for text in self.view.modal_texts {
                for piece in text.split('\n') {
                    lines.push(Line::from(piece.to_string()));
                }
            }
            if !self.view.options.is_empty() {
                lines.push(Line::from(""));
                let focus = self.state.choice.min(self.view.options.len() - 1);
                for (i, option) in self.view.options.iter().enumerate() {
                    let marker = if i == focus { "> " } else { "  " };
                    lines.push(Line::from(format!("{marker}{}", option.text)));
                }
                lines.push(Line::from(""));
                lines.push(Line::from("Space/Enter: choose"));
            } else if self.view.has_continue {
                lines.push(Line::from(""));
                lines.push(Line::from("— Space/Enter to continue —"));
            }
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .render(inner, buf);
        } else if let Some(paint) = self.view.script_paint.filter(|_| self.view.paint_showing()) {
            // Paint-as-chat: the script's frame replaces the game ring
            // (title + rows, rs2b0t paint shape). `p` toggles back. Controls
            // are laid out separately so wrapped body text cannot clip or
            // shift their hit targets.
            let layout = paint_layout(&self.view, self.state, area);
            let mut lines: Vec<Line> = Vec::new();
            if let Some(t) = paint.title() {
                lines.push(Line::from(t.to_owned()));
            }
            for row in paint.lines() {
                lines.push(Line::from(row.clone()));
            }
            for chrome in &layout.chrome {
                Paragraph::new(chrome.text.clone()).render(chrome.row, buf);
            }
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .render(layout.content, buf);
            if let Some(footer_row) = layout.footer {
                if let Some(footer) = paint.footer() {
                    Paragraph::new(footer.to_owned()).render(footer_row, buf);
                }
            }
            for button in layout.buttons {
                let style = if button.enabled {
                    Style::default()
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                Paragraph::new(button.text)
                    .style(style)
                    .render(button.row, buf);
            }
        } else {
            let mut lines: Vec<Line> = Vec::new();
            for line in self
                .view
                .lines
                .iter()
                .take(area.height.saturating_sub(2) as usize)
            {
                let who = line
                    .username
                    .as_deref()
                    .map(|u| format!("{u}: "))
                    .unwrap_or_default();
                lines.push(Line::from(format!("{who}{}", line.text)));
            }
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .render(inner, buf);
        }
    }
}
