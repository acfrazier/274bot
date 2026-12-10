use std::fmt::Write as _;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::app::TuiApp;
use crate::commands::Command;
use crate::layout::{Pane, Screen, SizeClass, Tab};
use crate::text::put;

use super::dim;

/// Between the tab bar's segments.
const TAB_SEP: &str = " │ ";
/// Columns the header buttons need (`[: cmd] [? help]`).
const BUTTONS_W: u16 = 16;
/// Narrowest BOT line worth drawing beside the buttons.
const BOT_LINE_MIN: u16 = 24;

/// Every tab segment, left to right; the View segment is left out of the
/// simple layout.
const TABS: [Tab; 8] = [
    Tab::Fleet,
    Tab::View,
    Tab::Screen(Screen::Bot),
    Tab::Screen(Screen::Script),
    Tab::Screen(Screen::Map),
    Tab::Screen(Screen::Chat),
    Tab::Screen(Screen::Config),
    Tab::Screen(Screen::Logs),
];

/// How one tab segment is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabState {
    /// The pane has the keys: reversed.
    Keys,
    /// The Inspector's current tab while the keys are elsewhere: underlined.
    Current,
    Idle,
}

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
        let x = self.draw_tabs(buf, y, right, area.x);
        if !compact {
            self.draw_bot_and_buttons(buf, y, right, x);
        }
    }

    fn draw_title_row(&mut self, buf: &mut Buffer, area: Rect, right: u16, compact: bool) {
        let mut tail = std::mem::take(&mut self.frame_text.scratch);
        tail.clear();
        self.write_header_tail(&mut tail, compact);
        let tail_w = tail.chars().count() as u16;
        let title_w = area.width.saturating_sub(tail_w).max(area.width.min(12));
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mut x = area.x;
        let title = self.title();
        if title.chars().count() as u16 > title_w {
            let keep = usize::from(title_w.saturating_sub(1));
            let end = title
                .char_indices()
                .nth(keep)
                .map_or(title.len(), |(at, _)| at);
            put(buf, &mut x, area.y, right, &title[..end], bold);
            put(buf, &mut x, area.y, right, "…", bold);
        } else {
            put(buf, &mut x, area.y, right, title, bold);
        }
        put(buf, &mut x, area.y, right, &tail, Style::default());
        self.frame_text.scratch = tail;
    }

    /// The counts after the title, appended to `out`. Compact also names the
    /// selected bot (its row 2 is the tab bar); the others show the BOT line
    /// beside the tabs.
    fn write_header_tail(&self, out: &mut String, compact: bool) {
        let counts = self.counts;
        if compact {
            let _ = write!(
                out,
                " │ {}/{} ready Q:{} Err:{} │ ",
                counts.ready, counts.loaded, counts.queued, counts.failed,
            );
            self.write_bot_line(out, true);
        } else {
            let _ = write!(
                out,
                " │ loaded {} ready {} queued {} failed {} │ {}",
                counts.loaded,
                counts.ready,
                counts.queued,
                counts.failed,
                self.resources.brief()
            );
        }
    }

    fn tab_state(&self, tab: Tab) -> TabState {
        let (keys, current) = match tab {
            Tab::Fleet => (self.key_focus == Pane::Fleet, false),
            Tab::View => (self.key_focus == Pane::View, false),
            Tab::Screen(screen) => (
                (self.key_focus == Pane::Detail && self.screen == screen)
                    || (self.key_focus == Pane::Drawer && screen == Screen::Logs),
                self.screen == screen,
            ),
        };
        match (keys, current) {
            (true, _) => TabState::Keys,
            (false, true) => TabState::Current,
            (false, false) => TabState::Idle,
        }
    }

    fn tab_label(&self, tab: Tab) -> (&'static str, &'static str) {
        match tab {
            Tab::Fleet => ("Fleet", "F2"),
            Tab::View => ("View", "F3"),
            Tab::Screen(Screen::Chat) if self.chat_data.is_modal_open() => ("Chat!", "F7"),
            Tab::Screen(screen) => (screen.label(), screen.key()),
        }
    }

    /// The one tab bar, at every size: `F2 Fleet │ F3 View │ … │ F9 Log`,
    /// each segment clickable. Returns the column after it.
    fn draw_tabs(&mut self, buf: &mut Buffer, y: u16, right: u16, mut x: u16) -> u16 {
        let simple = self.look.simple_mode;
        let mut first = true;
        for tab in TABS {
            if simple && tab == Tab::View {
                continue;
            }
            if !first {
                put(buf, &mut x, y, right, TAB_SEP, dim());
            }
            first = false;
            let (label, key) = self.tab_label(tab);
            let style = match self.tab_state(tab) {
                TabState::Keys => {
                    Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
                }
                TabState::Current => Style::default().add_modifier(Modifier::UNDERLINED),
                TabState::Idle => Style::default(),
            };
            let start = x;
            put(buf, &mut x, y, right, key, style);
            put(buf, &mut x, y, right, " ", style);
            put(buf, &mut x, y, right, label, style);
            if x > start {
                self.regions
                    .tabs
                    .push((Rect::new(start, y, x - start, 1), tab));
            }
        }
        x
    }

    /// Standard and Large: the BOT line after the tabs, and `[: cmd]
    /// [? help]` at the right end while both fit.
    fn draw_bot_and_buttons(&mut self, buf: &mut Buffer, y: u16, right: u16, mut x: u16) {
        let room = right.saturating_sub(x);
        let buttons = room >= BUTTONS_W + TAB_SEP.chars().count() as u16 + BOT_LINE_MIN;
        let line_right = if buttons { right - BUTTONS_W } else { right };
        let bold = Style::default().add_modifier(Modifier::BOLD);
        put(buf, &mut x, y, line_right, TAB_SEP, dim());
        let mut bot = std::mem::take(&mut self.frame_text.scratch);
        bot.clear();
        self.write_bot_line(&mut bot, false);
        let line = crate::text::ellipsize(&bot, usize::from(line_right.saturating_sub(x)));
        put(buf, &mut x, y, line_right, &line, bold);
        self.frame_text.scratch = bot;
        if buttons {
            self.draw_header_buttons(buf, y, right);
        }
    }

    fn draw_header_buttons(&mut self, buf: &mut Buffer, y: u16, right: u16) {
        let help = "[? help]";
        let palette = "[: cmd]";
        let mut bx = right - BUTTONS_W;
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
