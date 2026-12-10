//! The keybar (the last row) and the action bars (a pane's top rows), drawn
//! from one ordered list per pane with fit rules instead of hand-written
//! hint strings.
//!
//! * **Keybar**: `<scope> ▸ k label · k label …`, in the list's priority
//!   order. Pairs that do not fit are dropped from the right and replaced by
//!   one `…`; the right end always reads `? help`. A pair that names a
//!   command is clickable.
//! * **Action bar**: `[Label k]` buttons that wrap into at most two rows;
//!   what does not fit is left to the trailing `[More .]`, which opens the
//!   pane's menu.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::app::TuiApp;
use crate::commands::{shortcut, Command};
use crate::text::{cells, put};

/// Between pairs of the keybar.
const PAIR_SEP: &str = " · ";
/// Between the pairs and the global chords at the right end.
const TAIL_SEP: &str = " │ ";
/// Shown where pairs were dropped.
const MORE_MARK: &str = "…";
/// Most rows an action bar takes.
pub const BAR_MAX_ROWS: u16 = 2;
/// From this width the scope is introduced by `KEYS` and the tail names
/// every global chord.
const WIDE: u16 = 120;
/// From this width the tail names the command palette.
const MID: u16 = 100;

/// One pair of the keybar: a key, what it does and, when it runs a command,
/// that command (so a click on the pair runs it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Item {
    pub key: &'static str,
    pub label: &'static str,
    pub command: Option<Command>,
}

const fn pair(key: &'static str, label: &'static str, command: Option<Command>) -> Item {
    Item {
        key,
        label,
        command,
    }
}

const FLEET: &[Item] = &[
    pair("↑↓", "move", None),
    pair("Space", "mark", None),
    pair("Enter", "show", None),
    pair("N", "new", Some(Command::NewProfile)),
    pair(
        "m",
        "log in",
        Some(Command::Fleet(frontend_core::FleetAction::Login)),
    ),
    pair(
        "U",
        "log out",
        Some(Command::Fleet(frontend_core::FleetAction::Logout)),
    ),
    pair(
        "T",
        "start",
        Some(Command::Fleet(frontend_core::FleetAction::Start)),
    ),
    pair(
        "E",
        "stop",
        Some(Command::Fleet(frontend_core::FleetAction::Stop)),
    ),
    pair("/", "filter", Some(Command::FilterFleet)),
    pair("c", "card", Some(Command::PickFleetCard)),
    pair("s", "sort", Some(Command::CycleFleetSort)),
    pair("W", "world", Some(Command::PickWorld)),
    pair("Alt-↑↓", "reorder", None),
    pair(".", "more", Some(Command::PaneMenu)),
];

const BOT: &[Item] = &[
    pair("i", "log in", Some(Command::Login)),
    pair("u", "log out", Some(Command::Logout)),
    pair("x", "remove", Some(Command::Remove)),
    pair("o", "settings", Some(Command::Settings)),
    pair("l", "loadouts", Some(Command::Loadouts)),
    pair("w", "walk", Some(Command::ManualWalk)),
    pair("S", "servers", Some(Command::Servers)),
    pair(".", "more", Some(Command::PaneMenu)),
];

const VIEW: &[Item] = &[
    pair("v", "view mode", Some(Command::CycleView)),
    pair("M", "minimap", Some(Command::ToggleMinimap)),
    pair("F3", "zoom", None),
    pair("[ ]", "side panes", None),
    pair(".", "more", Some(Command::PaneMenu)),
];

const VIEW_3D: &[Item] = &[
    pair("←↑↓→", "orbit", None),
    pair("+/-", "zoom", None),
    pair("v", "view mode", Some(Command::CycleView)),
    pair("M", "minimap", Some(Command::ToggleMinimap)),
    pair(", .", "target", None),
    pair("Enter", "menu", None),
    pair("g", "control", None),
    pair("w a s d", "step", None),
    pair("0", "reset", None),
    pair("x", "x-ray", None),
    pair("F3", "zoom pane", None),
    pair("[ ]", "side panes", None),
    pair(":", "more", Some(Command::Palette)),
];

const VIEW_MAP: &[Item] = &[
    pair("←↑↓→", "pan", None),
    pair("+/-", "zoom", None),
    pair("v", "view mode", Some(Command::CycleView)),
    pair("Enter", "select/walk", None),
    pair("/", "search", Some(Command::MapSearch)),
    pair("V", "map style", None),
    pair("g", "group", Some(Command::MapGroup)),
    pair("t", "teleport", Some(Command::MapTeleport)),
    pair("M", "minimap", Some(Command::ToggleMinimap)),
    pair(".", "more", Some(Command::PaneMenu)),
];

const CONFIG: &[Item] = &[
    pair("o", "settings", Some(Command::Settings)),
    pair("l", "loadouts", Some(Command::Loadouts)),
    pair("S", "servers", Some(Command::Servers)),
    pair("L", "layout", Some(Command::ToggleSimpleMode)),
    pair("c", "theme", Some(Command::CycleTheme)),
    pair(".", "more", Some(Command::PaneMenu)),
];

const RELOG: Item = pair("r", "relog now", None);
/// The Fleet's reorder pair, shown only in Load order.
const REORDER_KEY: &str = "Alt-↑↓";

const MAP: &[Item] = &[
    pair("←↑↓→", "pan", None),
    pair("+/-", "zoom", None),
    pair("v", "view", None),
    pair("Enter", "select/walk", None),
    pair("/", "search", Some(Command::MapSearch)),
    pair("g", "group", Some(Command::MapGroup)),
    pair("t", "teleport", Some(Command::MapTeleport)),
    pair("Esc", "back", None),
    pair(".", "more", Some(Command::PaneMenu)),
];

const CHAT_DIALOGUE: &[Item] = &[
    pair("↑↓", "choose", None),
    pair("Space", "answer", None),
    pair("p", "paint/chat", Some(Command::ToggleGameChat)),
    pair(".", "more", Some(Command::PaneMenu)),
];

const CHAT: &[Item] = &[
    pair("p", "paint/chat", Some(Command::ToggleGameChat)),
    pair("1-9", "paint button", None),
    pair("↑↓", "paint button", None),
    pair(".", "more", Some(Command::PaneMenu)),
];

const SCRIPT: &[Item] = &[
    pair("b", "browse", Some(Command::ScriptBrowse)),
    pair("t", "start", Some(Command::ScriptStart)),
    pair("P", "pause", Some(Command::ScriptPause)),
    pair("e", "stop", Some(Command::ScriptStop)),
    #[cfg(any(feature = "js", feature = "luau"))]
    pair("f", "load", Some(Command::ScriptLoad)),
    pair("v", "params", Some(Command::ScriptParams)),
    #[cfg(feature = "js")]
    pair("R", "reload", Some(Command::ScriptReload)),
    pair("T/E", "start/stop all", None),
    pair(".", "more", Some(Command::PaneMenu)),
];

const LOG: &[Item] = &[
    pair("/", "search", None),
    pair("v", "level", None),
    pair("s", "source", None),
    pair("b", "scope", None),
    pair("f", "follow", None),
    pair("↑↓", "scroll", None),
    pair("w", "save", Some(Command::LogSave)),
    pair(".", "more", Some(Command::PaneMenu)),
];

/// The pairs of one pane's keybar: its list with the changes its state makes.
#[derive(Debug, Clone, Copy)]
pub struct PaneItems {
    base: &'static [Item],
    /// Outside Load order the Fleet has no reorder pair.
    reorder: bool,
    /// `r relog now` goes third while the memory notice offers it.
    relog: bool,
}

impl PaneItems {
    /// The pairs in order.
    pub fn iter(self) -> impl Iterator<Item = Item> + Clone {
        let kept = self
            .base
            .iter()
            .copied()
            .filter(move |item| self.reorder || item.key != REORDER_KEY);
        let relog = self.relog.then_some(RELOG);
        kept.clone().take(2).chain(relog).chain(kept.skip(2))
    }
}

/// The ordered pairs of the pane the keyboard points at, `None` when the
/// scope is a text field, popup or overlay (its own hint text is used).
pub fn pane_items(app: &TuiApp) -> Option<PaneItems> {
    use crate::layout::{Pane, Screen};
    use frontend_core::{FleetOrder, MemoryNotice};
    if app.key_scope_is_popup() || app.table.editing {
        return None;
    }
    let base: &[Item] = match app.key_focus {
        Pane::Fleet => FLEET,
        Pane::Drawer if app.log.editing => return None,
        Pane::Drawer => LOG,
        Pane::View if app.map_search_open => return None,
        Pane::View if app.view_hosts_map() => VIEW_MAP,
        Pane::View if app.view_shows_scene() => VIEW_3D,
        Pane::View => VIEW,
        Pane::Detail => detail_items(app)?,
    };
    Some(PaneItems {
        base,
        reorder: app.key_focus != Pane::Fleet || app.fleet_model.order() == FleetOrder::LoadOrder,
        relog: app.key_focus == Pane::Detail
            && app.screen == Screen::Bot
            && app.memory.is_some_and(MemoryNotice::can_relog),
    })
}

/// The pairs of the detail tab, `None` while it has a text field open.
fn detail_items(app: &TuiApp) -> Option<&'static [Item]> {
    use crate::layout::Screen;
    Some(match app.screen {
        Screen::Bot => BOT,
        Screen::Map if app.map_search_open => return None,
        Screen::Map => MAP,
        Screen::Chat if app.chat_data.is_modal_open() => CHAT_DIALOGUE,
        Screen::Chat => CHAT,
        Screen::Script => SCRIPT,
        Screen::Config => CONFIG,
        Screen::Logs if app.log.editing => return None,
        Screen::Logs => LOG,
    })
}

/// The right end of the keybar: the global chords that fit, ending in
/// `? help`.
fn tail_text(width: u16, mouse_capture: bool) -> &'static str {
    match (width >= WIDE, width >= MID, mouse_capture) {
        (true, _, true) => "Tab pane · ^P cmd · mouse on · ? help",
        (true, _, false) => "Tab pane · ^P cmd · mouse off · ? help",
        (false, true, true) => "^P cmd · ? help",
        (false, true, false) => "mouse off · ^P cmd · ? help",
        (false, false, true) => "? help",
        (false, false, false) => "mouse off · ? help",
    }
}

/// How many of the pairs `widths` (display cells each) fit in `room` cells,
/// with the separators between them and a `…` after the last one when some
/// were dropped.
fn pairs_fitting(widths: impl Iterator<Item = usize>, room: usize) -> usize {
    let more_w = cells(MORE_MARK) + 1;
    let sep_w = cells(PAIR_SEP);
    let mut used = 0;
    let mut with_more = 0;
    let mut count = 0;
    for (index, width) in widths.enumerate() {
        if used + more_w <= room {
            with_more = index;
        }
        used += width + if index > 0 { sep_w } else { 0 };
        if used > room {
            return with_more;
        }
        count = index + 1;
    }
    count
}

impl TuiApp {
    /// Draw the keybar into `area` and record its clickable pairs.
    pub(crate) fn draw_keybar(&mut self, buf: &mut Buffer, area: Rect) {
        if area.height == 0 {
            return;
        }
        let right = area.x + area.width;
        let accent = Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD);
        let tail = tail_text(area.width, self.mouse_capture);
        let tail_x = right.saturating_sub(cells(tail) as u16).max(area.x);
        let left_right = tail_x.saturating_sub(cells(TAIL_SEP) as u16).max(area.x);
        let mut x = area.x;
        self.put_keybar_scope(buf, (&mut x, area.y), (left_right, area.width), accent);
        match pane_items(self) {
            Some(items) => self.draw_pairs(buf, area.y, x, left_right, items),
            None => {
                let hints = self.key_hints();
                self.draw_hint_pairs(buf, area.y, x, left_right, hints);
            }
        }
        self.draw_keybar_tail(buf, area.y, (left_right, right), tail);
    }

    /// The keybar's scope: `KEYS Fleet ▸ ` from the wide class, `Fleet ▸ `
    /// below it.
    fn put_keybar_scope(
        &self,
        buf: &mut Buffer,
        (x, y): (&mut u16, u16),
        (right, width): (u16, u16),
        style: Style,
    ) {
        if width >= WIDE {
            put(buf, x, y, right, "KEYS ", style);
        }
        put(buf, x, y, right, self.key_scope(), style);
        put(buf, x, y, right, " ▸ ", style);
    }

    /// The separator and the global chords at the right end, with `? help`
    /// clickable.
    fn draw_keybar_tail(&mut self, buf: &mut Buffer, y: u16, span: (u16, u16), tail: &str) {
        let (left_right, right) = span;
        let dim = Style::default().add_modifier(Modifier::DIM);
        let mut sx = left_right;
        put(buf, &mut sx, y, right, TAIL_SEP, dim);
        let mut tx = right.saturating_sub(cells(tail) as u16).max(sx);
        let start = tx;
        put(buf, &mut tx, y, right, tail, dim);
        let help_w = cells("? help") as u16;
        if tx > start && tx - start >= help_w {
            self.regions
                .buttons
                .push((Rect::new(tx - help_w, y, help_w, 1), Command::Help));
        }
    }

    fn draw_pairs(&mut self, buf: &mut Buffer, y: u16, mut x: u16, right: u16, items: PaneItems) {
        let pair_width = |item: Item| cells(item.key) + 1 + cells(item.label);
        let room = usize::from(right.saturating_sub(x));
        let fitting = pairs_fitting(items.iter().map(pair_width), room);
        let key_style = Style::default().add_modifier(Modifier::BOLD);
        for (index, item) in items.iter().take(fitting).enumerate() {
            if index > 0 {
                put(buf, &mut x, y, right, PAIR_SEP, Style::default());
            }
            let start = x;
            put(buf, &mut x, y, right, item.key, key_style);
            put(buf, &mut x, y, right, " ", Style::default());
            put(buf, &mut x, y, right, item.label, Style::default());
            if let Some(command) = item.command {
                self.regions
                    .buttons
                    .push((Rect::new(start, y, x - start, 1), command));
            }
        }
        if fitting < items.iter().count() {
            put(buf, &mut x, y, right, " ", Style::default());
            let start = x;
            put(buf, &mut x, y, right, MORE_MARK, Style::default());
            if x > start {
                self.regions
                    .buttons
                    .push((Rect::new(start, y, x - start, 1), Command::PaneMenu));
            }
        }
    }

    /// The hint text of a popup, overlay or text field as pairs: the same
    /// fit rule, no clicks.
    fn draw_hint_pairs(&mut self, buf: &mut Buffer, y: u16, mut x: u16, right: u16, hints: &str) {
        let room = usize::from(right.saturating_sub(x));
        let fitting = pairs_fitting(hints.split(PAIR_SEP).map(cells), room);
        for (index, text) in hints.split(PAIR_SEP).take(fitting).enumerate() {
            if index > 0 {
                put(buf, &mut x, y, right, PAIR_SEP, Style::default());
            }
            put(buf, &mut x, y, right, text, Style::default());
        }
        if fitting < hints.split(PAIR_SEP).count() {
            put(buf, &mut x, y, right, " ", Style::default());
            put(buf, &mut x, y, right, MORE_MARK, Style::default());
        }
    }

    /// The width of `[Label k]` for `command`.
    pub(crate) fn button_width(&self, command: Command) -> u16 {
        self.button_text(command).width()
    }

    /// `[Label k]`, or `[Label]` for a command with no key.
    pub(crate) fn button_text(&self, command: Command) -> ButtonText {
        ButtonText {
            label: command.button(self),
            key: shortcut(command),
        }
    }

    /// The buttons of `buttons` that fit `width` in at most `max_rows`
    /// rows; the last of `buttons` is always kept (`[More .]`) and what
    /// does not fit ahead of it is left to its menu.
    pub(crate) fn fit_bar<'b>(
        &self,
        width: u16,
        buttons: &'b [Command],
        max_rows: u16,
    ) -> impl Iterator<Item = Command> + 'b {
        let (head, last) = match buttons.split_last() {
            Some((last, head)) => (head, Some(*last)),
            None => (buttons, None),
        };
        let last_w = last.map_or(0, |last| self.button_width(last));
        let mut keep = head.len();
        while keep > 0 {
            let widths = head[..keep].iter().map(|c| self.button_width(*c));
            if bar_rows(widths.chain(Some(last_w)), width) <= max_rows.max(1) {
                break;
            }
            keep -= 1;
        }
        head[..keep].iter().copied().chain(last)
    }

    /// Rows the fitted bar takes.
    pub(crate) fn bar_height(&self, width: u16, buttons: &[Command]) -> u16 {
        let fitted = self.fit_bar(width, buttons, BAR_MAX_ROWS);
        bar_rows(fitted.map(|c| self.button_width(c)), width)
    }
}

/// An action bar button's text, `[Label k]` or `[Label]`, written without
/// building a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ButtonText {
    label: &'static str,
    key: Option<char>,
}

impl ButtonText {
    /// Display cells.
    pub(crate) fn width(self) -> u16 {
        let key = self
            .key
            .map_or(0, |key| 1 + cells(key.encode_utf8(&mut [0; 4])));
        (cells(self.label) + 2 + key) as u16
    }

    /// Characters.
    pub(crate) fn chars(self) -> u16 {
        let key = if self.key.is_some() { 2 } else { 0 };
        (self.label.chars().count() + 2 + key) as u16
    }

    /// Write the text at column `*x` of row `y` like [`put`].
    pub(crate) fn put(self, buf: &mut Buffer, x: &mut u16, y: u16, right: u16, style: Style) {
        put(buf, x, y, right, "[", style);
        put(buf, x, y, right, self.label, style);
        if let Some(key) = self.key {
            put(buf, x, y, right, " ", style);
            put(buf, x, y, right, key.encode_utf8(&mut [0; 4]), style);
        }
        put(buf, x, y, right, "]", style);
    }
}

impl std::fmt::Display for ButtonText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.key {
            Some(key) => write!(f, "[{} {key}]", self.label),
            None => write!(f, "[{}]", self.label),
        }
    }
}

/// Rows the buttons of `widths` take when wrapped into `width` cells, one
/// cell between buttons.
fn bar_rows(widths: impl Iterator<Item = u16>, width: u16) -> u16 {
    let mut rows = 1u16;
    let mut used = 0u16;
    for w in widths {
        if used > 0 && used + w > width {
            rows += 1;
            used = 0;
        }
        used += w + 1;
    }
    rows
}
