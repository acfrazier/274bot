//! Responsive shell geometry: the size class, the pane rectangles for one
//! terminal size ([`geometry`]), and the hit regions the last draw
//! recorded. Pure layout; no app state and no drawing. Mouse routing reads
//! [`Regions`] only, so a resize takes effect with the next draw and never
//! reuses stale rects.

use ratatui::layout::{Position, Rect};

use crate::commands::Command;
use crate::fleet::HeaderPart;

mod geometry;
#[cfg(test)]
mod geometry_tests;

pub use geometry::{
    fleet_width, inspector_default, inspector_width, shell_rects, LayoutSpec, ShellRects, Zoom,
    FLEET_DRAWER_W, MINIMAP_H,
};

/// Terminal size class. Compact below 100x30 (80x24 is the floor the shell
/// is designed for), Standard from 100x30 (120x40 is the reference), Large
/// from 160x45.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SizeClass {
    #[default]
    Compact,
    Standard,
    Large,
}

impl SizeClass {
    pub fn of(area: Rect) -> Self {
        if area.width >= 160 && area.height >= 45 {
            Self::Large
        } else if area.width >= 100 && area.height >= 30 {
            Self::Standard
        } else {
            Self::Compact
        }
    }
}

/// The Inspector tabs of the selected bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Bot,
    Script,
    Map,
    Chat,
    Config,
    Logs,
}

impl Screen {
    pub const ALL: [Screen; 6] = [
        Screen::Bot,
        Screen::Script,
        Screen::Map,
        Screen::Chat,
        Screen::Config,
        Screen::Logs,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Screen::Bot => "Bot",
            Screen::Script => "Script",
            Screen::Map => "Map",
            Screen::Chat => "Chat",
            Screen::Config => "Config",
            Screen::Logs => "Log",
        }
    }

    /// The function key that shows this tab.
    pub fn key(self) -> &'static str {
        match self {
            Screen::Bot => "F4",
            Screen::Script => "F5",
            Screen::Map => "F6",
            Screen::Chat => "F7",
            Screen::Config => "F8",
            Screen::Logs => "F9",
        }
    }
}

/// Which pane receives keys. The selected bot is separate (core state);
/// this is only where the keyboard points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pane {
    Fleet,
    /// The View pane in the centre (full layout only).
    View,
    /// The Inspector: the active tab.
    #[default]
    Detail,
    /// The log drawer under the panes (Standard and Large only).
    Drawer,
}

/// A header tab: the fleet, the view or one Inspector tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Fleet,
    View,
    Screen(Screen),
}

/// Clickable targets recorded by the last draw. Every draw starts from
/// [`Regions::begin`], so a resize or a hidden pane never leaves a stale
/// target behind.
#[derive(Debug, Default)]
pub struct Regions {
    pub area: Rect,
    pub class: SizeClass,
    pub rects: ShellRects,
    pub tabs: Vec<(Rect, Tab)>,
    /// Command buttons drawn this frame (header, fleet, bot, map, drawer).
    pub buttons: Vec<(Rect, Command)>,
    /// Fleet body rows and the member index shown on its first row.
    pub fleet_rows: Rect,
    pub fleet_first: usize,
    /// The clickable parts of the fleet header (`card: …`, `sort: …`); a
    /// part that wraps has one cell run per header row.
    pub fleet_header: Vec<(Rect, HeaderPart)>,
    /// Map cells (click selects a tile).
    pub map: Rect,
    /// Log rows (drawer or Logs tab); the wheel scrolls them.
    pub log_rows: Rect,
    /// The message line; a click opens the full text.
    pub message: Rect,
    /// The park reason rows the Status and Script panes cut; a click opens
    /// the whole reason.
    pub reasons: Vec<Rect>,
    /// The open overlay's box and its clickable rows (`index` into the
    /// overlay's own list).
    pub modal: Rect,
    pub modal_items: Vec<(Rect, usize)>,
    /// The open Script popup's picker rows (Load, catalog folder) and their
    /// row index.
    pub picker: Vec<(Rect, usize)>,
}

impl Regions {
    pub fn begin(&mut self, area: Rect, class: SizeClass, rects: ShellRects) {
        self.area = area;
        self.class = class;
        self.rects = rects;
        self.tabs.clear();
        self.buttons.clear();
        self.fleet_rows = Rect::default();
        self.fleet_first = 0;
        self.fleet_header.clear();
        self.map = Rect::default();
        self.log_rows = Rect::default();
        self.message = Rect::default();
        self.reasons.clear();
        self.modal = Rect::default();
        self.modal_items.clear();
        self.picker.clear();
    }

    pub fn button_at(&self, col: u16, row: u16) -> Option<Command> {
        let at = Position::new(col, row);
        self.buttons
            .iter()
            .find(|(rect, _)| rect.contains(at))
            .map(|(_, command)| *command)
    }

    /// The fleet header part under a cell.
    pub fn header_part_at(&self, col: u16, row: u16) -> Option<HeaderPart> {
        let at = Position::new(col, row);
        self.fleet_header
            .iter()
            .find(|(rect, _)| rect.contains(at))
            .map(|(_, part)| *part)
    }

    pub fn tab_at(&self, col: u16, row: u16) -> Option<Tab> {
        let at = Position::new(col, row);
        self.tabs
            .iter()
            .find(|(rect, _)| rect.contains(at))
            .map(|(_, tab)| *tab)
    }

    pub fn modal_item_at(&self, col: u16, row: u16) -> Option<usize> {
        let at = Position::new(col, row);
        self.modal_items
            .iter()
            .find(|(rect, _)| rect.contains(at))
            .map(|(_, index)| *index)
    }
}

pub fn contains(rect: Rect, col: u16, row: u16) -> bool {
    rect.contains(Position::new(col, row))
}

/// `width`×`height` centered inside `area`, shrunk to fit the area first.
pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}
