use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};
use ratatui::Frame;

use crate::app::TuiApp;
use crate::fleet_card::CardPicker;
use crate::help::{filter_rows, help_rows, render_help, HelpState};
use crate::layout::centered;
use crate::palette::{palette_commands, render_palette, PaletteState};
use crate::world_picker::WorldPicker;

use super::{wrapped_rows, Confirm, ContextMenu, Modal};

/// Size of the confirm popup: its width and height in cells and the number
/// of wrapped body rows the text takes.
fn confirm_size(lines: &[String], area: Rect) -> (u16, u16, usize) {
    let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as u16;
    let width = (longest + 4).clamp(30, 90).min(area.width);
    let text_width = usize::from(width.saturating_sub(2).max(1));
    let wrapped: usize = lines
        .iter()
        .map(|line| wrapped_rows(line, text_width))
        .sum();
    let height = wrapped.saturating_add(4).min(usize::from(area.height)) as u16;
    (width, height, wrapped)
}

/// Render a bordered, titled panel over `popup` and return its inner rect.
fn panel_block(popup: Rect, title: String, buf: &mut Buffer) -> Rect {
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(popup);
    block.render(popup, buf);
    inner
}

fn longest_label(labels: &[String], menu: &ContextMenu) -> u16 {
    labels
        .iter()
        .map(|l| l.chars().count())
        .chain(std::iter::once(menu.title.chars().count() + 2))
        .max()
        .unwrap_or(0) as u16
}

impl TuiApp {
    /// Draw the open overlay over everything and record its hit regions.
    pub(crate) fn draw_modal(&mut self, frame: &mut Frame<'_>) {
        let Some(mut modal) = self.modal.take() else {
            return;
        };
        let area = frame.area();
        let buf = frame.buffer_mut();
        match &mut modal {
            Modal::Help(state) => self.draw_help(state, area, buf),
            Modal::Palette(state) => self.draw_palette(state, area, buf),
            Modal::Confirm(confirm) => self.draw_confirm(confirm, area, buf),
            Modal::Context(menu) => self.draw_context(menu, area, buf),
            Modal::FleetCard(picker) => self.draw_fleet_card(picker, area, buf),
            Modal::WorldPicker(picker) => self.draw_world_picker(picker, area, buf),
            Modal::Message {
                scroll,
                title,
                text,
            } => self.draw_message(*scroll, title, text, area, buf),
            other => self.draw_modal_rest(other, area, buf),
        }
        self.modal = Some(modal);
    }

    fn draw_modal_rest(&mut self, modal: &mut Modal, area: Rect, buf: &mut Buffer) {
        match modal {
            Modal::Manual => self.draw_manual(area, buf),
            #[cfg(feature = "js")]
            Modal::ProfileImport(view) => self.regions.modal = view.render(area, buf),
            Modal::NewProfile(view) => self.regions.modal = view.render(area, buf),
            _ => {}
        }
    }

    fn draw_help(&mut self, state: &mut HelpState, area: Rect, buf: &mut Buffer) {
        let rows = filter_rows(help_rows(self), &state.query);
        self.regions.modal = render_help(state, &rows, area, buf);
    }

    fn draw_palette(&mut self, state: &mut PaletteState, area: Rect, buf: &mut Buffer) {
        let commands = palette_commands(self, &state.query);
        let (rect, hits) = render_palette(self, state, &commands, area, buf);
        self.regions.modal = rect;
        self.regions.modal_items = hits;
    }

    fn draw_fleet_card(&mut self, picker: &mut CardPicker, area: Rect, buf: &mut Buffer) {
        let (rect, hits) = picker.render(area, buf);
        self.regions.modal = rect;
        self.regions.modal_items = hits;
    }

    fn draw_world_picker(&mut self, picker: &mut WorldPicker, area: Rect, buf: &mut Buffer) {
        self.regions.modal = picker.render(area, buf, &mut self.regions.modal_items);
    }

    fn draw_confirm(&mut self, confirm: &mut Confirm, area: Rect, buf: &mut Buffer) {
        let lines = confirm.lines(self);
        let (width, height, wrapped) = confirm_size(&lines, area);
        let popup = centered(area, width, height);
        Clear.render(popup, buf);
        let inner = panel_block(popup, format!(" {} ", confirm.title()), buf);
        let body = Rect::new(
            inner.x,
            inner.y,
            inner.width,
            inner.height.saturating_sub(1),
        );
        let max_scroll = wrapped
            .saturating_sub(usize::from(body.height))
            .min(usize::from(u16::MAX)) as u16;
        confirm.scroll = confirm.scroll.min(max_scroll);
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>())
            .wrap(Wrap { trim: false })
            .scroll((confirm.scroll, 0))
            .render(body, buf);
        self.regions.modal = popup;
        if inner.height == 0 {
            return;
        }
        self.draw_confirm_buttons(confirm, inner, buf);
    }

    fn draw_confirm_buttons(&mut self, confirm: &Confirm, inner: Rect, buf: &mut Buffer) {
        let y = inner.y + inner.height - 1;
        let yes = confirm.yes();
        let no = confirm.no();
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let (end, _) = buf.set_stringn(inner.x, y, yes, usize::from(inner.width), bold);
        self.regions
            .modal_items
            .push((Rect::new(inner.x, y, end - inner.x, 1), 0));
        let no_x = end + 2;
        if no_x < inner.x + inner.width {
            let (no_end, _) = buf.set_stringn(
                no_x,
                y,
                no,
                usize::from(inner.x + inner.width - no_x),
                Style::default(),
            );
            self.regions
                .modal_items
                .push((Rect::new(no_x, y, no_end - no_x, 1), 1));
        }
    }

    fn draw_context(&mut self, menu: &ContextMenu, area: Rect, buf: &mut Buffer) {
        let labels: Vec<String> = menu.items.iter().map(|item| item.label(self)).collect();
        let width = (longest_label(&labels, menu) + 4).min(area.width);
        let height = (labels.len() as u16 + 2).min(area.height);
        let x = menu.at.0.min(area.x + area.width - width);
        let y = menu.at.1.min(area.y + area.height - height);
        let popup = Rect::new(x, y, width, height);
        Clear.render(popup, buf);
        let inner = panel_block(popup, format!(" {} ", menu.title), buf);
        self.regions.modal = popup;
        for (index, label) in labels.iter().enumerate().take(usize::from(inner.height)) {
            self.draw_context_row(menu, inner, index, label, buf);
        }
    }

    fn draw_context_row(
        &mut self,
        menu: &ContextMenu,
        inner: Rect,
        index: usize,
        label: &str,
        buf: &mut Buffer,
    ) {
        let row_y = inner.y + index as u16;
        let active = index == menu.cursor;
        let mut style = Style::default();
        if active {
            style = style.add_modifier(Modifier::REVERSED);
        }
        let text = format!("{}{label}", if active { ">" } else { " " });
        buf.set_stringn(inner.x, row_y, &text, usize::from(inner.width), style);
        self.regions
            .modal_items
            .push((Rect::new(inner.x, row_y, inner.width, 1), index));
    }

    fn draw_message(&mut self, scroll: u16, title: &str, text: &str, area: Rect, buf: &mut Buffer) {
        let popup = centered(
            area,
            area.width.saturating_sub(8).max(20).min(area.width),
            area.height.saturating_sub(6).max(5).min(area.height),
        );
        Clear.render(popup, buf);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" {title} · Up/Down scroll · Esc close "));
        Paragraph::new(text.to_owned())
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
            .block(block)
            .render(popup, buf);
        self.regions.modal = popup;
    }

    fn draw_manual(&mut self, area: Rect, buf: &mut Buffer) {
        let bot = self.focused_name().unwrap_or_else(|| "—".into());
        let at = match self.here {
            Some(here) => format!("plane {} at {},{}", here.level, here.x, here.z),
            None => "no observed position".into(),
        };
        let lines = vec![
            Line::from(format!("BOT {bot} · {at}")),
            Line::from("W A S D / arrows: walk one tile · Esc: disarm"),
        ];
        let width = 56.min(area.width);
        let popup = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + area.height.saturating_sub(6),
            width,
            4.min(area.height),
        );
        Clear.render(popup, buf);
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" MANUAL WALK (armed) "),
            )
            .render(popup, buf);
        self.regions.modal = popup;
    }
}
