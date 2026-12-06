//! Chat-pane rendering and paint layout: the advertised strip/rail/tab
//! chrome rows, the pinned paint-button layout shared by rendering and
//! pointer dispatch, and the three render modes (modal dialogue, script
//! paint, public ring). Kept apart from the pane's state and keyboard
//! handling in [`super::Chat`].

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};

use frontend_core::scripts::PaintView;

use super::{chat_modal_open, Chat, ChatAction, ChatState, ChatView};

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
    let (chrome, y) = chrome_rows_layout(chrome_source, inner, chrome_take);
    let focus = state.paint_choice.min(button_count.saturating_sub(1));
    let first = first_visible_button(focus, visible_count, button_count);
    let buttons_y = inner.y + inner.height - footer_rows - visible_count as u16;
    let content = content_rect(inner, y, visible_count, buttons_y, footer_rows);
    let buttons = view.button_layouts(inner, first, visible_count, focus, buttons_y);
    PaintLayout {
        content,
        chrome,
        buttons,
        footer: footer_rect(inner, footer_rows),
    }
}

/// Lay out the taken chrome rows top-down, returning them with the `y`
/// the content area starts at.
fn chrome_rows_layout(
    chrome_source: Vec<(String, String, String)>,
    inner: Rect,
    chrome_take: usize,
) -> (Vec<PaintChromeLayout>, u16) {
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
    (chrome, y)
}

fn footer_rect(inner: Rect, footer_rows: u16) -> Option<Rect> {
    if footer_rows > 0 {
        Some(Rect::new(
            inner.x,
            inner.y + inner.height - 1,
            inner.width,
            1,
        ))
    } else {
        None
    }
}

/// The first visible button index: the window always contains the focus.
fn first_visible_button(focus: usize, visible_count: usize, button_count: usize) -> usize {
    if visible_count == 0 {
        0
    } else {
        focus
            .saturating_add(1)
            .saturating_sub(visible_count)
            .min(button_count.saturating_sub(visible_count))
    }
}

/// The content rect above the pinned buttons (or the footer when no
/// button is visible).
fn content_rect(
    inner: Rect,
    y: u16,
    visible_count: usize,
    buttons_y: u16,
    footer_rows: u16,
) -> Rect {
    let content_bottom = if visible_count > 0 {
        buttons_y.saturating_sub(1)
    } else if footer_rows > 0 {
        inner.y + inner.height - footer_rows - 1
    } else {
        inner.y + inner.height
    };
    Rect::new(inner.x, y, inner.width, content_bottom.saturating_sub(y))
}

impl<'a> ChatView<'a> {
    /// The visible paint-button rows pinned at `buttons_y`; the focus row
    /// is marked and disabled buttons are carried for dim rendering.
    fn button_layouts(
        &self,
        inner: Rect,
        first: usize,
        visible_count: usize,
        focus: usize,
        buttons_y: u16,
    ) -> Vec<PaintButtonLayout> {
        if visible_count == 0 {
            return Vec::new();
        }
        self.paint_buttons()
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
            self.render_modal(inner, buf);
        } else if let Some(paint) = self.view.script_paint.filter(|_| self.view.paint_showing()) {
            self.render_paint(paint, area, buf);
        } else {
            self.render_ring(inner, area, buf);
        }
    }
}

impl<'a, F> Chat<'a, F> {
    /// The paint-showing click outcome: a chrome row selects that strip/
    /// rail/tab entry, a button row focuses and presses it.
    pub(super) fn paint_click_action(&mut self, area: Rect, col: u16, row: u16) -> ChatAction {
        let layout = paint_layout(&self.view, self.state, area);
        if let Some(index) = layout
            .chrome
            .iter()
            .position(|entry| entry.hit.contains(Position::new(col, row)))
        {
            return ChatAction::PaintChrome(index);
        }
        layout
            .buttons
            .iter()
            .find(|button| button.hit.contains(Position::new(col, row)))
            .map_or(ChatAction::None, |button| {
                self.state.paint_choice = button.index;
                ChatAction::PaintButton(button.index)
            })
    }

    /// The modal dialogue: text pages, the focused option list, or the
    /// continue prompt.
    fn render_modal(&self, inner: Rect, buf: &mut Buffer) {
        let mut lines: Vec<Line> = Vec::new();
        for text in self.view.modal_texts {
            for piece in text.split('\n') {
                lines.push(Line::from(piece.to_string()));
            }
        }
        if !self.view.options.is_empty() {
            self.push_option_lines(&mut lines);
        } else if self.view.has_continue {
            lines.push(Line::from(""));
            lines.push(Line::from("— Space/Enter to continue —"));
        }
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(inner, buf);
    }

    fn push_option_lines(&self, lines: &mut Vec<Line>) {
        lines.push(Line::from(""));
        let focus = self.state.choice.min(self.view.options.len() - 1);
        for (i, option) in self.view.options.iter().enumerate() {
            let marker = if i == focus { "> " } else { "  " };
            lines.push(Line::from(format!("{marker}{}", option.text)));
        }
        lines.push(Line::from(""));
        lines.push(Line::from("Space/Enter: choose"));
    }

    /// Paint-as-chat: the script's frame replaces the game ring (title +
    /// rows, rs2b0t paint shape). `p` toggles back. Controls are laid out
    /// separately so wrapped body text cannot clip or shift their hit
    /// targets.
    fn render_paint(&self, paint: PaintView<'a>, area: Rect, buf: &mut Buffer) {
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
            self.render_paint_footer(paint, footer_row, buf);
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
    }

    fn render_paint_footer(&self, paint: PaintView<'a>, footer_row: Rect, buf: &mut Buffer) {
        if let Some(footer) = paint.footer() {
            Paragraph::new(footer.to_owned()).render(footer_row, buf);
        }
    }

    /// The public chat ring, newest first, wrapped to the pane.
    fn render_ring(&self, inner: Rect, area: Rect, buf: &mut Buffer) {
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
