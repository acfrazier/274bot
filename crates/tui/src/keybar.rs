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

/// The ordered pairs of the pane the keyboard points at, `None` when the
/// scope is a text field, popup or overlay (its own hint text is used).
pub fn pane_items(app: &TuiApp) -> Option<Vec<Item>> {
    use crate::layout::Pane;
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
    let mut items = base.to_vec();
    adjust_items(app, &mut items);
    Some(items)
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

/// Pairs that depend on state: reorder only in Load order, relog only when
/// the memory notice offers it.
fn adjust_items(app: &TuiApp, items: &mut Vec<Item>) {
    use crate::layout::{Pane, Screen};
    use frontend_core::{FleetOrder, MemoryNotice};
    if app.key_focus == Pane::Fleet && app.fleet_model.order() != FleetOrder::LoadOrder {
        items.retain(|item| item.key != "Alt-↑↓");
    }
    if app.key_focus == Pane::Detail
        && app.screen == Screen::Bot
        && app.memory.is_some_and(MemoryNotice::can_relog)
    {
        items.insert(2, RELOG);
    }
}

/// The right end of the keybar: the global chords that fit, ending in
/// `? help`.
fn tail_text(width: u16, mouse_capture: bool) -> String {
    let mouse = if mouse_capture { "on" } else { "off" };
    if width >= WIDE {
        format!("Tab pane · ^P cmd · mouse {mouse} · ? help")
    } else if width >= MID && mouse_capture {
        "^P cmd · ? help".to_owned()
    } else if width >= MID {
        "mouse off · ^P cmd · ? help".to_owned()
    } else if mouse_capture {
        "? help".to_owned()
    } else {
        "mouse off · ? help".to_owned()
    }
}

/// Which pairs of `texts` fit in `room` cells (with the separators between
/// them and a `…` after the last one when some were dropped).
fn pairs_fitting(texts: &[String], room: usize) -> usize {
    let more_w = cells(MORE_MARK) + 1;
    let sep_w = cells(PAIR_SEP);
    let mut used = 0;
    let mut fitting = 0;
    for text in texts {
        let w = cells(text) + if fitting > 0 { sep_w } else { 0 };
        if used + w > room {
            break;
        }
        used += w;
        fitting += 1;
    }
    if fitting == texts.len() {
        return fitting;
    }
    while fitting > 0 && used + more_w > room {
        fitting -= 1;
        let w = cells(&texts[fitting]) + if fitting > 0 { sep_w } else { 0 };
        used -= w;
    }
    fitting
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
        let tail_x = right.saturating_sub(cells(&tail) as u16).max(area.x);
        let left_right = tail_x.saturating_sub(cells(TAIL_SEP) as u16).max(area.x);
        let mut x = area.x;
        put(
            buf,
            &mut x,
            area.y,
            left_right,
            &self.keybar_scope(area.width),
            accent,
        );
        match pane_items(self) {
            Some(items) => self.draw_pairs(buf, area.y, x, left_right, &items),
            None => {
                let hints = self.key_hints();
                self.draw_hint_pairs(buf, area.y, x, left_right, hints);
            }
        }
        self.draw_keybar_tail(buf, area.y, (left_right, right), &tail);
    }

    /// The keybar's scope: `KEYS Fleet ▸ ` from the wide class, `Fleet ▸ `
    /// below it.
    fn keybar_scope(&self, width: u16) -> String {
        if width >= WIDE {
            format!("KEYS {} ▸ ", self.key_scope())
        } else {
            format!("{} ▸ ", self.key_scope())
        }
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

    fn draw_pairs(&mut self, buf: &mut Buffer, y: u16, mut x: u16, right: u16, items: &[Item]) {
        let texts: Vec<String> = items
            .iter()
            .map(|item| format!("{} {}", item.key, item.label))
            .collect();
        let fitting = pairs_fitting(&texts, usize::from(right.saturating_sub(x)));
        let key_style = Style::default().add_modifier(Modifier::BOLD);
        for (index, (item, text)) in items.iter().zip(&texts).take(fitting).enumerate() {
            if index > 0 {
                put(buf, &mut x, y, right, PAIR_SEP, Style::default());
            }
            let start = x;
            put(buf, &mut x, y, right, item.key, key_style);
            put(
                buf,
                &mut x,
                y,
                right,
                &text[item.key.len()..],
                Style::default(),
            );
            if let Some(command) = item.command {
                self.regions
                    .buttons
                    .push((Rect::new(start, y, x - start, 1), command));
            }
        }
        if fitting < items.len() {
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
        let texts: Vec<String> = hints.split(PAIR_SEP).map(str::to_owned).collect();
        let fitting = pairs_fitting(&texts, usize::from(right.saturating_sub(x)));
        for (index, text) in texts.iter().take(fitting).enumerate() {
            if index > 0 {
                put(buf, &mut x, y, right, PAIR_SEP, Style::default());
            }
            put(buf, &mut x, y, right, text, Style::default());
        }
        if fitting < texts.len() {
            put(buf, &mut x, y, right, " ", Style::default());
            put(buf, &mut x, y, right, MORE_MARK, Style::default());
        }
    }

    /// The width of `[Label k]` for `command`.
    pub(crate) fn button_width(&self, command: Command) -> u16 {
        cells(&self.button_text(command)) as u16
    }

    /// `[Label k]`, or `[Label]` for a command with no key.
    pub(crate) fn button_text(&self, command: Command) -> String {
        let label = command.button(self);
        match shortcut(command) {
            Some(key) => format!("[{label} {key}]"),
            None => format!("[{label}]"),
        }
    }

    /// The buttons of `buttons` that fit `width` in at most `max_rows`
    /// rows; the last of `buttons` is always kept (`[More .]`) and what
    /// does not fit ahead of it is left to its menu.
    pub(crate) fn fit_bar(&self, width: u16, buttons: &[Command], max_rows: u16) -> Vec<Command> {
        let Some((&last, head)) = buttons.split_last() else {
            return Vec::new();
        };
        let widths: Vec<u16> = head.iter().map(|c| self.button_width(*c)).collect();
        let last_w = self.button_width(last);
        let mut keep = head.len();
        loop {
            if bar_rows(&widths[..keep], last_w, width) <= max_rows.max(1) || keep == 0 {
                let mut out = head[..keep].to_vec();
                out.push(last);
                return out;
            }
            keep -= 1;
        }
    }

    /// Rows the fitted bar takes.
    pub(crate) fn bar_height(&self, width: u16, buttons: &[Command]) -> u16 {
        let fitted = self.fit_bar(width, buttons, BAR_MAX_ROWS);
        let widths: Vec<u16> = fitted.iter().map(|c| self.button_width(*c)).collect();
        bar_rows(&widths, 0, width)
    }
}

/// Rows `widths` (then `extra`, when non-zero) take when wrapped into `width`
/// cells, one cell between buttons.
fn bar_rows(widths: &[u16], extra: u16, width: u16) -> u16 {
    let mut rows = 1u16;
    let mut used = 0u16;
    for &w in widths.iter().chain((extra > 0).then_some(&extra)) {
        if used > 0 && used + w > width {
            rows += 1;
            used = 0;
        }
        used += w + 1;
    }
    rows
}
