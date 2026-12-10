//! Help overlay (F1 or `?`): the keys of the pane the keyboard points at
//! first, then the global keys and every other pane. Command keys come from
//! the same tables the router reads (`commands`), so help cannot drift from
//! routing. Typing filters the rows.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Widget};

use crate::app::TuiApp;
use crate::commands::{
    Command, BOT_KEYS, CHAT_KEYS, CONFIG_KEYS, FLEET_KEYS, INSPECTOR_KEYS, LOG_KEYS, MAP_KEYS,
    VIEW_KEYS,
};
use crate::script_shape::SCRIPT_KEYS;
use crate::text::contains_ci;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpState {
    pub query: String,
    pub scroll: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpRow {
    pub context: &'static str,
    pub keys: String,
    pub what: String,
}

const GLOBAL: &[(&str, &str)] = &[
    ("F1 / ?", "this help (type to search)"),
    (
        "Ctrl-P / :",
        "command palette: every command, its scope and why it is unavailable",
    ),
    ("F2", "Fleet (the fleet drawer at 80x24)"),
    ("F3", "the View pane (not in the simple layout)"),
    (
        "F4 F5 F6 F7 F8 F9",
        "Inspector tabs of the selected bot: Bot, Script, Map, Chat, Config, Log",
    ),
    (
        "the pane's F-key again",
        "zoom that pane to the whole body; Esc goes back (80x24: F2 again zooms the drawer)",
    ),
    (
        "[ ]",
        "hide / show the Fleet column and the Inspector (an F4-F9 key opens a hidden Inspector)",
    ),
    ("Tab / Shift-Tab", "move keyboard focus between panes"),
    ("Esc", "close or go back one level; never runs a command"),
    ("q / Ctrl-Q", "quit (asks first while bots are loaded)"),
];

const FLEET_NAV: &[(&str, &str)] = &[
    (
        "Up Down j k",
        "move the cursor (the selected bot does not change)",
    ),
    ("PgUp PgDn Home End", "move by a page / to the ends"),
    ("Enter", "select the bot under the cursor"),
    (
        "Space",
        "select / unselect the row for group actions (Map group walk)",
    ),
    (
        "/",
        "filter: name, wN or world:N, state (ready, queued, error…)",
    ),
    (
        "N",
        "New profile: add an account to the vault (the [+New N] button)",
    ),
    (
        "m U",
        "log in / log out the marked rows, else the loaded shown rows; asks first when nothing is marked",
    ),
    (
        "T E",
        "start / stop the script of the marked rows, else the loaded shown rows",
    ),
    (".", "the pane's menu: every command the bar had no room for"),
    (
        "Alt-Up Alt-Down",
        "move the cursor's profile up / down the saved Load order (Load order only)",
    ),
    (
        "palette",
        "Move marked to top: the marked profiles lead the Load order",
    ),
    (
        "palette",
        "Switch world of marked…: move the marked bots to another world",
    ),
];

const MAP_NAV: &[(&str, &str)] = &[
    ("arrows h j k l", "pan"),
    ("+ -", "zoom"),
    (
        "Enter / click",
        "select the centre (click: that tile); Enter again walks",
    ),
    ("PgUp PgDn 0-3", "plane"),
    ("d c r", "dots, collision and reach layers"),
    (
        "Space",
        "select / unselect the selected bot for a group walk",
    ),
    ("Esc", "clear the selection, then leave the map"),
];

#[cfg(feature = "js")]
const SCRIPT_NAV: &[(&str, &str)] = &[
    (
        "Up Down j k",
        "move the cursor (>) of the Browse / Load / catalog list; the pick (✓) does not change",
    ),
    (
        "Enter",
        "run the cursor row: pick a card, open a folder, [Import catalog…], [Use this folder]",
    ),
    (
        "Esc",
        "close Browse / Load (the pick stays); the catalog prompt means Not now, or hides the running import",
    ),
    (
        "other keys",
        "ignored while Browse, Load or the catalog prompt is open",
    ),
];

#[cfg(not(feature = "js"))]
const SCRIPT_NAV: &[(&str, &str)] = &[
    ("Up Down j k", "move the cursor (>) of the Browse list"),
    ("Enter", "pick the cursor card and close Browse"),
    ("Esc", "close Browse; the pick stays"),
    ("other keys", "ignored while Browse is open"),
];

const CHAT_NAV: &[(&str, &str)] = &[
    (
        "Up Down j k",
        "choose a dialogue option or a script paint button",
    ),
    (
        "Space / Enter",
        "continue or answer the dialogue; press the paint button",
    ),
    ("1-9", "press script paint button N"),
];

const VIEW_NAV: &[(&str, &str)] = &[
    ("Esc", "leave a zoomed pane or peeked Inspector; in 3D, clear the target and camera follow"),
    (
        "3D view",
        "arrows turn the bot's own camera (the one its scripts read), + and - zoom, 0 resets, x shows what walls hide (x-ray); drag and the wheel work too",
    ),
    (
        ", .",
        "3D view: step the target nearest-first (the pointer's hover works too); . is not the pane menu here, use :",
    ),
    (
        "Enter m",
        "3D view: Enter opens the minimenu in WATCH and runs the first action in CONTROL; m always opens it; right click too",
    ),
    (
        "g",
        "3D view: WATCH (○, sends nothing to the game) or CONTROL (●); back to WATCH when the BOT changes",
    ),
    (
        "left click",
        "3D view: WATCH selects the target; CONTROL runs its first action, or walks to the ground tile",
    ),
    (
        "w a s d  W",
        "3D view, CONTROL: step one tile relative to the camera; W arms a routed walk to the target",
    ),
    (
        "map keys",
        "while the View pane shows the map: the Map tab's keys (V is the map's cells / radar style)",
    ),
    ("simple layout", "no View pane and no minimap (Config: L)"),
];

const LOG_NAV: &[(&str, &str)] = &[
    ("/", "search the log"),
    (
        "v s b",
        "minimum level, source, scope (bot / process / all)",
    ),
    ("f", "follow on / off"),
    ("Up Down PgUp PgDn Home End", "scroll"),
];

const MANUAL: &[(&str, &str)] = &[
    (
        "W A S D / arrows",
        "walk the selected bot one tile, relative to the 3D camera (Manual walk only)",
    ),
    ("Esc", "disarm manual walking"),
];

const MOUSE: &[(&str, &str)] = &[
    (
        "left click",
        "focus a pane, select a row or bot, press a button or tab",
    ),
    (
        "click fleet header",
        "card: opens the card picker (c); sort: shows the next order (s)",
    ),
    (
        "right click",
        "context menu for the row or pane (never a left click)",
    ),
    (
        "wheel",
        "scroll the list, log or map under the pointer; zoom the 3D view",
    ),
    (
        "palette",
        "Mouse capture off lets the terminal select and copy text",
    ),
];

fn push_static(out: &mut Vec<HelpRow>, context: &'static str, rows: &[(&str, &str)]) {
    out.extend(rows.iter().map(|(keys, what)| HelpRow {
        context,
        keys: (*keys).to_string(),
        what: (*what).to_string(),
    }));
}

fn push_keys(
    out: &mut Vec<HelpRow>,
    app: &TuiApp,
    context: &'static str,
    table: &[(char, Command)],
) {
    out.extend(table.iter().map(|(key, command)| HelpRow {
        context,
        keys: key.to_string(),
        what: command.label(app).to_string(),
    }));
}

fn section(app: &TuiApp, context: &'static str) -> Vec<HelpRow> {
    let mut rows = Vec::new();
    match context {
        "Global" => push_static(&mut rows, context, GLOBAL),
        "Fleet" => {
            push_static(&mut rows, context, FLEET_NAV);
            push_keys(&mut rows, app, context, FLEET_KEYS);
        }
        "Manual walk" => push_static(&mut rows, context, MANUAL),
        _ => tab_section(&mut rows, app, context),
    }
    rows
}

/// The sections of the View pane and the Inspector tabs; anything else is
/// the mouse section.
fn tab_section(rows: &mut Vec<HelpRow>, app: &TuiApp, context: &'static str) {
    match context {
        "Bot" => {
            push_keys(rows, app, context, BOT_KEYS);
            push_keys(rows, app, context, INSPECTOR_KEYS);
        }
        "View" => {
            push_static(rows, context, VIEW_NAV);
            push_keys(rows, app, context, VIEW_KEYS);
        }
        "Config" => push_keys(rows, app, context, CONFIG_KEYS),
        "Map" => {
            push_static(rows, context, MAP_NAV);
            push_keys(rows, app, context, MAP_KEYS);
        }
        "Script" => {
            rows.extend(SCRIPT_KEYS.iter().map(|(name, key)| HelpRow {
                context,
                keys: key.to_string(),
                what: (*name).to_string(),
            }));
            push_static(rows, context, SCRIPT_NAV);
        }
        "Chat" => {
            push_static(rows, context, CHAT_NAV);
            push_keys(rows, app, context, CHAT_KEYS);
        }
        "Log" => {
            push_static(rows, context, LOG_NAV);
            push_keys(rows, app, context, LOG_KEYS);
        }
        _ => push_static(rows, context, MOUSE),
    }
}

const CONTEXTS: [&str; 11] = [
    "Global",
    "Fleet",
    "View",
    "Bot",
    "Map",
    "Script",
    "Chat",
    "Config",
    "Log",
    "Manual walk",
    "Mouse",
];

/// Every help row: the current pane's section, then Global, then the rest.
pub fn help_rows(app: &TuiApp) -> Vec<HelpRow> {
    let current = app.key_scope_context();
    let mut rows = section(app, current);
    for context in CONTEXTS {
        if context != current {
            rows.extend(section(app, context));
        }
    }
    rows
}

/// Rows matching every term of `query` (context, keys or description).
pub fn filter_rows(rows: Vec<HelpRow>, query: &str) -> Vec<HelpRow> {
    rows.into_iter()
        .filter(|row| row_matches(row, query))
        .collect()
}

/// Whether every term of `query` appears in the row's context, keys or
/// description.
fn row_matches(row: &HelpRow, query: &str) -> bool {
    query.split_whitespace().all(|term| {
        contains_ci(row.context, term)
            || contains_ci(&row.keys, term)
            || contains_ci(&row.what, term)
    })
}

pub fn help_rect(area: Rect) -> Rect {
    let width = area.width.saturating_sub(4).clamp(20, 110).min(area.width);
    let height = area.height.saturating_sub(2).max(4).min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

pub fn render_help(state: &mut HelpState, rows: &[HelpRow], area: Rect, buf: &mut Buffer) -> Rect {
    let popup = help_rect(area);
    Clear.render(popup, buf);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Help · type to search · Up/Down scroll · Esc close ");
    let inner = block.inner(popup);
    block.render(popup, buf);
    if inner.height < 2 || inner.width < 10 {
        return popup;
    }
    let dim = Style::default().add_modifier(Modifier::DIM);
    buf.set_stringn(
        inner.x,
        inner.y,
        search_line(state),
        usize::from(inner.width),
        dim,
    );
    let rows_h = usize::from(inner.height - 1);
    state.scroll = state.scroll.min(rows.len().saturating_sub(rows_h));
    draw_help_rows(rows, state.scroll, inner, buf);
    if rows.is_empty() {
        buf.set_stringn(
            inner.x,
            inner.y + 1,
            "no key matches",
            usize::from(inner.width),
            dim,
        );
    }
    popup
}

/// The key rows: the context headings and the rows themselves.
fn draw_help_rows(rows: &[HelpRow], scroll: usize, inner: Rect, buf: &mut Buffer) {
    let rows_h = usize::from(inner.height - 1);
    let keys_w = 26usize.min(usize::from(inner.width) / 3);
    let mut last_context = "";
    let text_x = inner.x + 12.min(inner.width);
    let text_w = usize::from(inner.x + inner.width - text_x);
    for (line, row) in rows.iter().skip(scroll).take(rows_h).enumerate() {
        let y = inner.y + 1 + line as u16;
        if row.context != last_context {
            context_heading(buf, inner, y, row);
        }
        last_context = row.context;
        let text = row_text(row, keys_w, text_w);
        buf.set_stringn(text_x, y, &text, text_w, Style::default());
    }
}

/// The search line: the prompt, the typed query and the cursor.
fn search_line(state: &HelpState) -> String {
    let mut query = String::from("search: ");
    query.push_str(&state.query);
    query.push('_');
    query
}

/// A row's context heading, bold, over the first column.
fn context_heading(buf: &mut Buffer, inner: Rect, y: u16, row: &HelpRow) {
    buf.set_stringn(
        inner.x,
        y,
        row.context,
        12.min(usize::from(inner.width)),
        Style::default().add_modifier(Modifier::BOLD),
    );
}

/// One row's text: its keys padded to `keys_w`, then its description.
fn row_text(row: &HelpRow, keys_w: usize, text_w: usize) -> String {
    let mut text = String::with_capacity(text_w);
    text.push_str(&row.keys);
    let used = text.chars().count();
    text.extend(std::iter::repeat_n(' ', keys_w.saturating_sub(used)));
    text.push(' ');
    text.push_str(&row.what);
    text
}
