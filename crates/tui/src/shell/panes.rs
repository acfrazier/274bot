use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Widget};
use ratatui::Frame;

use crate::app::{MapMode, TuiApp};
use crate::commands::{shortcut, Command};
use crate::fleet::FleetTable;
use crate::layout::{Pane, Screen, SizeClass};
use crate::log_pane::{render_rows, LogPane};
use crate::text::put;

use super::{dim, mark_focus, FLEET_BUTTONS, OVERVIEW_BUTTONS};

impl TuiApp {
    pub(super) fn draw_fleet(&mut self, buf: &mut Buffer, area: Rect, class: SizeClass) {
        let keys = self.key_focus == Pane::Fleet;
        let block = Block::default().borders(Borders::ALL).title(" FLEET ");
        let inner = block.inner(area);
        block.render(area, buf);
        let rows = self
            .button_rows(inner.width, &FLEET_BUTTONS)
            .min(inner.height);
        let selected = self.focused_identity();
        let hits = FleetTable {
            model: &self.fleet_model,
            restart_badges: &self.restart_badges,
            state: &mut self.table,
            selected,
            keys,
            class,
            header_parts: &mut self.regions.fleet_header,
        }
        .render(inner, buf, rows);
        self.regions.fleet_rows = hits.rows;
        self.regions.fleet_first = hits.first;
        let buttons = Rect::new(inner.x, inner.y + inner.height - rows, inner.width, rows);
        self.draw_buttons(buf, buttons, &FLEET_BUTTONS);
        if keys {
            mark_focus(buf, area);
        }
    }

    fn button_text(&self, command: Command) -> String {
        let label = command.button(self);
        match shortcut(command) {
            Some(key) => format!("[{label} {key}]"),
            None => format!("[{label}]"),
        }
    }

    /// Rows `buttons` take when wrapped into `width` columns.
    fn button_rows(&self, width: u16, buttons: &[Command]) -> u16 {
        let mut rows = 1u16;
        let mut used = 0u16;
        for &command in buttons {
            let w = self.button_text(command).chars().count() as u16;
            if used > 0 && used + w > width {
                rows += 1;
                used = 0;
            }
            used += w + 1;
        }
        rows
    }

    /// Draw `[Label k]` buttons, wrapping inside `area`, and record them
    /// for clicks. Unavailable buttons are dim; a click shows the reason.
    pub(super) fn draw_buttons(&mut self, buf: &mut Buffer, area: Rect, buttons: &[Command]) {
        let right = area.x + area.width;
        let bottom = area.y + area.height;
        let mut x = area.x;
        let mut y = area.y;
        for &command in buttons {
            let text = self.button_text(command);
            let w = text.chars().count() as u16;
            if x > area.x && x + w > right {
                x = area.x;
                y += 1;
            }
            if y >= bottom {
                break;
            }
            let style = if command.availability(self).is_ok() {
                Style::default()
            } else {
                dim()
            };
            let start = x;
            put(buf, &mut x, y, right, &text, style);
            if x > start {
                self.regions
                    .buttons
                    .push((Rect::new(start, y, x - start, 1), command));
            }
            x += 1;
        }
    }

    pub(super) fn draw_detail(&mut self, frame: &mut Frame<'_>, area: Rect, class: SizeClass) {
        let keys = self.key_focus == Pane::Detail;
        let body = self.draw_bot_line_row(frame, area, class, keys);
        let primary = match self.screen {
            Screen::Overview => self.draw_overview(frame, body),
            Screen::Map => {
                self.draw_map(frame, body);
                body
            }
            Screen::Script => {
                self.script_area = body;
                self.draw_script(frame, body);
                body
            }
            Screen::Chat => {
                self.chat_area = body;
                self.draw_chat(frame, body);
                body
            }
            Screen::Logs => {
                let focused = self.focused_name();
                frame.render_widget(
                    LogPane {
                        state: &self.log,
                        focused: focused.as_deref(),
                    },
                    body,
                );
                self.regions.log_rows = LogPane::rows_area(body);
                body
            }
        };
        if keys {
            mark_focus(frame.buffer_mut(), primary);
        }
    }

    fn draw_bot_line_row(
        &mut self,
        frame: &mut Frame<'_>,
        area: Rect,
        class: SizeClass,
        keys: bool,
    ) -> Rect {
        if class == SizeClass::Compact || area.height <= 1 {
            return area;
        }
        let buf = frame.buffer_mut();
        let right = area.x + area.width;
        let mut x = area.x;
        let style = if keys {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        };
        put(buf, &mut x, area.y, right, &self.bot_line(false), style);
        Rect::new(area.x, area.y + 1, area.width, area.height - 1)
    }

    /// Overview: the selected bot's buttons, status rows and inventory.
    /// Returns the rect that shows keyboard focus.
    fn draw_overview(&mut self, frame: &mut Frame<'_>, area: Rect) -> Rect {
        let buttons = self.overview_buttons();
        let rows = self.button_rows(area.width, &buttons).min(area.height);
        let button_area = Rect::new(area.x, area.y, area.width, rows);
        self.draw_buttons(frame.buffer_mut(), button_area, &buttons);
        let rest = Rect::new(area.x, area.y + rows, area.width, area.height - rows);
        self.draw_status_inventory(frame, rest)
    }

    fn overview_buttons(&self) -> Vec<Command> {
        let skip_shown = self
            .tutorial_skip
            .err()
            .is_none_or(frontend_core::TutorialSkipRefusal::shows_control);
        OVERVIEW_BUTTONS
            .into_iter()
            .filter(|c| *c != Command::DismissNotice || self.background_notice.is_some())
            .filter(|c| *c != Command::SkipTutorial || skip_shown)
            .collect()
    }

    fn draw_status_inventory(&mut self, frame: &mut Frame<'_>, rest: Rect) -> Rect {
        if rest.width >= 70 {
            let [status, inventory] =
                Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
                    .areas(rest);
            self.draw_status(frame, status);
            self.draw_inv_locs(frame, inventory);
            status
        } else {
            let inventory_h = 5.min(rest.height / 3);
            let [status, inventory] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(inventory_h)]).areas(rest);
            self.draw_status(frame, status);
            if inventory.height > 0 {
                self.draw_inv_locs(frame, inventory);
            }
            status
        }
    }

    /// Large: the selected bot's status and chat beside the detail tab
    /// (whichever the tab itself is not showing).
    pub(super) fn draw_side(&mut self, frame: &mut Frame<'_>, area: Rect) {
        if self.screen == Screen::Map && self.map_mode == MapMode::RadarFull {
            self.chat_area = area;
            self.draw_chat(frame, area);
            return;
        }
        match self.screen {
            Screen::Overview => {
                self.chat_area = area;
                self.draw_chat(frame, area);
            }
            Screen::Chat => self.draw_status(frame, area),
            _ => {
                let chat_h = self
                    .chat_data
                    .view()
                    .preferred_height()
                    .min(area.height.saturating_sub(8));
                let [status, chat] =
                    Layout::vertical([Constraint::Min(0), Constraint::Length(chat_h)]).areas(area);
                self.draw_status(frame, status);
                if chat.height >= 3 {
                    self.chat_area = chat;
                    self.draw_chat(frame, chat);
                }
            }
        }
    }

    /// The message line: the last report or error, clickable for the full
    /// text.
    fn draw_message_line(&mut self, buf: &mut Buffer, area: Rect) {
        let right = area.x + area.width;
        let mut x = area.x;
        match &self.error {
            Some(message) => {
                put(buf, &mut x, area.y, right, "msg: ", dim());
                let line = frontend_core::notice_line(message);
                let room = usize::from(right.saturating_sub(x));
                put(
                    buf,
                    &mut x,
                    area.y,
                    right,
                    &crate::text::ellipsize(&line, room),
                    Style::default(),
                );
                self.regions.message = Rect::new(area.x, area.y, area.width, 1);
            }
            None if self.load_order_saving() => {
                put(buf, &mut x, area.y, right, "msg: ", dim());
                put(buf, &mut x, area.y, right, "Load order: saving…", dim());
            }
            None => put(buf, &mut x, area.y, right, "msg: —", dim()),
        }
    }

    pub(super) fn draw_drawer(&mut self, buf: &mut Buffer, area: Rect, class: SizeClass) {
        if area.height == 0 {
            return;
        }
        if area.height == 1 || class == SizeClass::Compact {
            self.draw_compact_drawer(buf, area);
            return;
        }
        let keys = self.key_focus == Pane::Drawer;
        let focused = self.focused_name();
        let title = format!(" LOG {} ", self.log.header(focused.as_deref()));
        let block = Block::default().borders(Borders::ALL).title(title);
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height == 0 {
            return;
        }
        self.draw_message_line(buf, Rect::new(inner.x, inner.y, inner.width, 1));
        let rows = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
        render_rows(&self.log, rows, buf, self.log.scroll);
        self.regions.log_rows = rows;
        if keys {
            mark_focus(buf, area);
        }
    }

    fn draw_compact_drawer(&mut self, buf: &mut Buffer, area: Rect) {
        self.draw_message_line(buf, Rect::new(area.x, area.y, area.width, 1));
        let right = area.x + area.width;
        if area.height >= 2 {
            let y = area.y + 1;
            let mut x = area.x;
            put(buf, &mut x, y, right, "log: ", dim());
            if self.log.newest().is_some() {
                render_rows(&self.log, Rect::new(x, y, right - x, 1), buf, 0);
            } else {
                put(buf, &mut x, y, right, "(empty)", dim());
            }
        }
        if area.height >= 3 {
            let y = area.y + 2;
            let (unread, loud) = self.log.unread();
            let text = format!(
                "logs: {unread} new, {loud} warn/error · F7 opens Logs · {}",
                self.log.header(self.focused_name().as_deref())
            );
            let mut x = area.x;
            put(buf, &mut x, y, right, &text, dim());
        }
    }
}
