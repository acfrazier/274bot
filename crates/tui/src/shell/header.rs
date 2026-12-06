use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::app::TuiApp;
use crate::commands::Command;
use crate::layout::{Pane, Screen, SizeClass, Tab};
use crate::text::put;

use super::dim;

impl TuiApp {
    pub(super) fn draw_header(&mut self, buf: &mut Buffer, area: Rect, class: SizeClass) {
        if area.height == 0 {
            return;
        }
        let right = area.x + area.width;
        let compact = class == SizeClass::Compact;
        self.draw_title_row(buf, area, right, compact);
        if area.height < 2 {
            return;
        }
        let y = area.y + 1;
        let mut x = area.x;
        if compact {
            let bold = Style::default().add_modifier(Modifier::BOLD);
            put(buf, &mut x, y, right, &self.bot_line(true), bold);
            put(buf, &mut x, y, right, " │", dim());
        }
        x = self.draw_tabs(buf, y, right, x, compact);
        self.draw_header_buttons(buf, y, right, x);
    }

    fn draw_title_row(&mut self, buf: &mut Buffer, area: Rect, right: u16, compact: bool) {
        let counts = self.counts;
        let tail = self.header_tail(counts, compact);
        let tail_w = tail.chars().count() as u16;
        let title_w = area.width.saturating_sub(tail_w).max(area.width.min(12));
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mut x = area.x;
        let title = self.title();
        if title.chars().count() as u16 > title_w {
            let cut: String = title
                .chars()
                .take(usize::from(title_w.saturating_sub(1)))
                .collect();
            put(buf, &mut x, area.y, right, &cut, bold);
            put(buf, &mut x, area.y, right, "…", bold);
        } else {
            put(buf, &mut x, area.y, right, title, bold);
        }
        put(buf, &mut x, area.y, right, &tail, Style::default());
    }

    fn header_tail(&self, counts: frontend_core::FleetCounts, compact: bool) -> String {
        if compact {
            format!(
                " │ {}/{} ready Q:{} Err:{} │ {}",
                counts.ready,
                counts.loaded,
                counts.queued,
                counts.failed,
                self.resources.brief()
            )
        } else {
            format!(
                " │ loaded {} ready {} queued {} failed {} │ {}",
                counts.loaded,
                counts.ready,
                counts.queued,
                counts.failed,
                self.resources.brief()
            )
        }
    }

    fn tab_info(&self, tab: Tab, fleet_shown: bool) -> (&'static str, &'static str, bool) {
        match tab {
            Tab::Fleet => ("Fleet", "F2", fleet_shown),
            Tab::Screen(screen) => {
                let label = if screen == Screen::Chat && self.chat_data.is_modal_open() {
                    "Chat!"
                } else {
                    screen.label()
                };
                (label, screen.key(), !fleet_shown && self.screen == screen)
            }
        }
    }

    fn draw_tabs(
        &mut self,
        buf: &mut Buffer,
        y: u16,
        right: u16,
        mut x: u16,
        compact: bool,
    ) -> u16 {
        let fleet_shown = compact && self.key_focus == Pane::Fleet;
        let tabs = std::iter::once(Tab::Fleet).chain(Screen::ALL.iter().map(|s| Tab::Screen(*s)));
        for tab in tabs {
            let (label, key, active) = self.tab_info(tab, fleet_shown);
            let text = match (active, compact) {
                (true, true) => format!("[{label}]"),
                (false, true) => format!(" {label} "),
                (true, false) => format!("[{label} {key}]"),
                (false, false) => format!(" {label} {key} "),
            };
            let style = if active {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default()
            };
            let start = x;
            put(buf, &mut x, y, right, &text, style);
            if x > start {
                self.regions
                    .tabs
                    .push((Rect::new(start, y, x - start, 1), tab));
            }
        }
        x
    }

    fn draw_header_buttons(&mut self, buf: &mut Buffer, y: u16, right: u16, x: u16) {
        let help = "[? help]";
        let palette = "[: cmd]";
        let needed = (help.len() + palette.len() + 1) as u16;
        if x + needed < right {
            let mut bx = right - needed;
            let start = bx;
            put(buf, &mut bx, y, right, palette, Style::default());
            self.regions
                .buttons
                .push((Rect::new(start, y, bx - start, 1), Command::Palette));
            bx += 1;
            let start = bx;
            put(buf, &mut bx, y, right, help, Style::default());
            self.regions
                .buttons
                .push((Rect::new(start, y, bx - start, 1), Command::Help));
        }
    }
}
