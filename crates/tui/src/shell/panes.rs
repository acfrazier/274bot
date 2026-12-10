use std::fmt::Write as _;

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::Frame;

use crate::app::{StatusSplit, TuiApp};
use crate::commands::Command;
use crate::fleet::FleetTable;
use crate::layout::{Pane, Screen, SizeClass, Zoom};
use crate::log_pane::{render_rows, LogPane};
use crate::text::{bordered, put};

use super::{dim, mark_focus, BOT_BUTTONS, FLEET_BUTTONS};

impl TuiApp {
    /// The Fleet pane: the compact list, or with the pane zoomed the full
    /// table (queue and script columns).
    pub(super) fn draw_fleet(&mut self, buf: &mut Buffer, area: Rect) {
        let keys = self.key_focus == Pane::Fleet;
        let class = if self.arrange.zoom == Some(Zoom::Fleet) {
            SizeClass::Large
        } else {
            SizeClass::Standard
        };
        let inner = bordered(buf, area, " FLEET ");
        let bar_rows = self
            .bar_height(inner.width, &FLEET_BUTTONS)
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
        .render(inner, buf, bar_rows);
        self.regions.fleet_rows = hits.rows;
        self.regions.fleet_first = hits.first;
        self.draw_buttons(buf, hits.bar, &FLEET_BUTTONS);
        if keys {
            mark_focus(buf, area);
        }
    }

    /// Draw the fitted `[Label k]` buttons of `buttons` in at most two
    /// rows of `area` (the last button, `[More .]`, is always kept) and
    /// record them for clicks. Unavailable buttons are dim; a click shows
    /// the reason.
    pub(super) fn draw_buttons(&mut self, buf: &mut Buffer, area: Rect, buttons: &[Command]) {
        let right = area.x + area.width;
        let bottom = area.y + area.height;
        let mut x = area.x;
        let mut y = area.y;
        let rows = area.height.min(crate::keybar::BAR_MAX_ROWS);
        for command in self.fit_bar(area.width, buttons, rows) {
            let text = self.button_text(command);
            let w = text.chars();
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
            text.put(buf, &mut x, y, right, style);
            if x > start {
                self.regions
                    .buttons
                    .push((Rect::new(start, y, x - start, 1), command));
            }
            x += 1;
        }
    }

    /// The Inspector: the active tab.
    pub(super) fn draw_detail(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let keys = self.key_focus == Pane::Detail;
        let primary = match self.screen {
            Screen::Bot => self.draw_bot_tab(frame, area),
            Screen::Map if self.map_split() => {
                self.draw_map_controls(frame, area);
                area
            }
            Screen::Map => {
                self.draw_map(frame, area);
                area
            }
            Screen::Script => {
                self.script_area = area;
                self.draw_script(frame, area);
                area
            }
            Screen::Chat => {
                self.chat_area = area;
                self.draw_chat(frame, area);
                area
            }
            Screen::Config => self.draw_config(frame, area),
            Screen::Logs => {
                frame.render_widget(
                    LogPane {
                        state: &self.log,
                        focused: self.focused_str(),
                    },
                    area,
                );
                self.regions.log_rows = LogPane::rows_area(area);
                area
            }
        };
        if keys {
            mark_focus(frame.buffer_mut(), primary);
        }
    }

    /// Bot: the selected bot's buttons, status rows and inventory.
    /// Returns the rect that shows keyboard focus.
    fn draw_bot_tab(&mut self, frame: &mut Frame<'_>, area: Rect) -> Rect {
        let (buttons, count) = self.bot_buttons();
        let buttons = &buttons[..count];
        let rows = self.bar_height(area.width, buttons).min(area.height);
        let button_area = Rect::new(area.x, area.y, area.width, rows);
        self.draw_buttons(frame.buffer_mut(), button_area, buttons);
        let rest = Rect::new(area.x, area.y + rows, area.width, area.height - rows);
        self.draw_status_inventory(frame, rest)
    }

    /// The Bot tab's buttons: the first `count` of the array.
    fn bot_buttons(&self) -> ([Command; BOT_BUTTONS.len()], usize) {
        let skip_shown = self
            .tutorial_skip
            .err()
            .is_none_or(frontend_core::TutorialSkipRefusal::shows_control);
        let mut buttons = BOT_BUTTONS;
        let mut count = 0;
        for command in BOT_BUTTONS
            .into_iter()
            .filter(|c| *c != Command::DismissNotice || self.background_notice.is_some())
            .filter(|c| *c != Command::SkipTutorial || skip_shown)
        {
            buttons[count] = command;
            count += 1;
        }
        (buttons, count)
    }

    fn draw_status_inventory(&mut self, frame: &mut Frame<'_>, rest: Rect) -> Rect {
        let [status, inventory] = self.status_inventory_split(rest);
        self.draw_status(frame, status);
        if rest.width >= 70 || inventory.height > 0 {
            self.draw_inv_locs(frame, inventory);
        }
        status
    }

    /// The status and inventory rects of `rest`: side by side from 70 cells
    /// wide, else the inventory under the status. A split is remembered
    /// while its inputs stay the same (a ratatui split allocates).
    fn status_inventory_split(&mut self, rest: Rect) -> [Rect; 2] {
        let inventory_h = (rest.width < 70).then(|| {
            let wanted = self.inventory_pane_rows(rest.width);
            if wanted > 0 {
                wanted.min(rest.height / 2)
            } else {
                5.min(rest.height / 3)
            }
        });
        if let Some(split) = self.frame_text.split {
            if (split.rest, split.inventory_h) == (rest, inventory_h) {
                return split.rects;
            }
        }
        let rects = match inventory_h {
            None => Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
                .areas(rest),
            Some(height) => {
                Layout::vertical([Constraint::Min(0), Constraint::Length(height)]).areas(rest)
            }
        };
        self.frame_text.split = Some(StatusSplit {
            rest,
            inventory_h,
            rects,
        });
        rects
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
        let mut title = std::mem::take(&mut self.frame_text.scratch);
        title.clear();
        title.push_str(" LOG ");
        self.log.write_header(&mut title, self.focused_str());
        title.push(' ');
        let inner = bordered(buf, area, &title);
        self.frame_text.scratch = title;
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
            let mut text = std::mem::take(&mut self.frame_text.scratch);
            text.clear();
            let _ = write!(
                text,
                "logs: {unread} new, {loud} warn/error · F9 opens Log · "
            );
            self.log.write_header(&mut text, self.focused_str());
            let mut x = area.x;
            put(buf, &mut x, y, right, &text, dim());
            self.frame_text.scratch = text;
        }
    }
}
