//! Log view (the Logs tab, F7, and the log drawer): the shared
//! `frontend_core::log` store with the same level/source/scope filters,
//! text search and follow as the panel, plus Save log and the shared
//! session-file preference. Drawn straight into the frame buffer so a frame
//! allocates nothing per row; fits 80×24. The router owns Esc: a key the
//! view does not use is reported unconsumed.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use frontend_core::log::{
    default_save_path, global, Level, LogEntry, LogScope, LogView, PaneScope, PendingSave,
    SaveTicket, Source,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Widget};

/// What a key did in the log view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKey {
    /// Not a log key: the router handles it.
    Ignored,
    /// The view used it (search editing, a filter, the scope, follow or
    /// scrolling).
    Used,
    /// `w`: save the rows the view shows (the `SaveLog` command).
    Save,
    /// `F`: flip the session-file preference (the `SetSessionLog` command).
    ToggleSessionFile,
}

pub struct LogPaneState {
    pub view: LogView,
    pub scope: PaneScope,
    /// The search line is being edited (keys type into it).
    pub editing: bool,
    pub search: String,
    /// Rows scrolled up from the newest while not following.
    pub scroll: usize,
    /// Last Save / session-file outcome.
    pub status: Option<String>,
    save: PendingSave,
    /// Newest sequence the operator has seen on the Logs tab; newer rows
    /// count as unread in the compact drawer.
    seen: u64,
}

impl Default for LogPaneState {
    fn default() -> Self {
        Self {
            view: LogView::new(LogScope::Process),
            scope: PaneScope::Bot,
            editing: false,
            search: String::new(),
            scroll: 0,
            status: None,
            save: PendingSave::default(),
            seen: 0,
        }
    }
}

fn next_level(level: Level) -> Level {
    match level {
        Level::Debug => Level::Info,
        Level::Info => Level::Warn,
        Level::Warn => Level::Error,
        Level::Error => Level::Debug,
    }
}

fn next_source(source: Option<Source>) -> Option<Source> {
    match source {
        None => Some(Source::ALL[0]),
        Some(s) => Source::ALL
            .iter()
            .position(|x| *x == s)
            .and_then(|i| Source::ALL.get(i + 1).copied()),
    }
}

impl LogPaneState {
    /// Point the view at the selected bot and pull new lines (one atomic
    /// load when nothing changed).
    pub fn refresh(&mut self, focused: Option<&str>) {
        let paused = !self.view.follow();
        let added = self.scope.refresh(&mut self.view, focused, paused);
        if paused {
            self.scroll = (self.scroll + added).min(self.view.len().saturating_sub(1));
        }
        if let Some(result) = self.save.finished() {
            self.status = Some(match result {
                Ok(path) => format!("saved {}", path.display()),
                Err(e) => e,
            });
        }
        if self.view.follow() {
            self.scroll = 0;
        }
    }

    /// The operator is looking at the log: nothing shown is unread.
    pub fn mark_seen(&mut self) {
        if let Some(entry) = self.view.rows().back() {
            self.seen = self.seen.max(entry.seq());
        }
    }

    /// Rows newer than the last look: `(all, warnings and errors)`.
    pub fn unread(&self) -> (usize, usize) {
        let mut all = 0;
        let mut loud = 0;
        for entry in self.view.rows().iter().rev() {
            if entry.seq() <= self.seen {
                break;
            }
            all += 1;
            loud += usize::from(entry.level() >= Level::Warn);
        }
        (all, loud)
    }

    pub fn newest(&self) -> Option<&LogEntry> {
        self.view.rows().back()
    }

    /// One key while the view has keyboard focus. Esc outside the search
    /// line is left to the router. Save and the session-file toggle are
    /// operator commands: the key reports them ([`LogKey::Save`],
    /// [`LogKey::ToggleSessionFile`]) and the router submits them.
    pub fn on_key(&mut self, key: KeyEvent) -> LogKey {
        let text = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        if self.editing {
            return self.edit_key(key, text);
        }
        if let Some(key) = self.text_key(key.code, text) {
            return key;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll_up(1),
            KeyCode::PageUp => self.scroll_up(10),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_down(1),
            KeyCode::PageDown => self.scroll_down(10),
            KeyCode::Home => self.scroll_up(usize::MAX / 2),
            KeyCode::End => {
                self.scroll = 0;
                self.view.set_follow(true);
            }
            _ => return LogKey::Ignored,
        }
        LogKey::Used
    }

    /// The keys that act on plain text: search, the level and source
    /// filters, scope, follow and the two operator commands. Returns
    /// `None` for any other key.
    fn text_key(&mut self, code: KeyCode, text: bool) -> Option<LogKey> {
        if !text {
            return None;
        }
        match code {
            KeyCode::Char('/') => self.editing = true,
            KeyCode::Char('v') => {
                let next = next_level(self.view.filter().min_level());
                self.view.edit_filter(|f| f.set_min_level(next));
            }
            KeyCode::Char('s') => {
                let next = next_source(self.view.filter().single_source());
                self.view.edit_filter(|f| f.set_source(next));
            }
            KeyCode::Char('b') => self.scope = self.scope.next(),
            KeyCode::Char('f') => {
                self.view.set_follow(!self.view.follow());
                self.scroll = 0;
            }
            KeyCode::Char('w') => return Some(LogKey::Save),
            KeyCode::Char('F') => return Some(LogKey::ToggleSessionFile),
            _ => return None,
        }
        Some(LogKey::Used)
    }

    /// One key while the search line is edited: Enter or Esc closes it,
    /// Backspace and text keys edit the query.
    fn edit_key(&mut self, key: KeyEvent, text: bool) -> LogKey {
        match key.code {
            KeyCode::Enter | KeyCode::Esc => self.editing = false,
            KeyCode::Backspace => {
                self.search.pop();
                self.apply_search();
            }
            KeyCode::Char(c) if text => {
                self.search.push(c);
                self.apply_search();
            }
            _ => return LogKey::Ignored,
        }
        LogKey::Used
    }

    /// The file and the text a Save of the rows the view shows writes:
    /// what the `SaveLog` command is staged with.
    pub fn save_request(&self, focused: Option<&str>) -> (PathBuf, String) {
        (
            default_save_path(self.scope.label(focused)),
            self.view.to_text(),
        )
    }

    /// The write the `SaveLog` command started (off the UI thread): the
    /// status line follows it.
    pub fn saving(&mut self, ticket: SaveTicket) {
        self.save.follow(Some(ticket));
        self.status = Some("saving…".into());
    }

    /// The session-file preference the toggle sets: the opposite of what
    /// this process holds open now.
    pub fn session_file_toggled() -> bool {
        !global().file_open()
    }

    /// Wheel or keyboard scroll by `rows` (negative is up, toward older).
    pub fn scroll_by(&mut self, rows: isize) {
        if rows < 0 {
            self.scroll_up(rows.unsigned_abs());
        } else {
            self.scroll_down(rows.unsigned_abs());
        }
    }

    fn apply_search(&mut self) {
        let text = self.search.clone();
        self.view.edit_filter(|f| f.set_text(text));
        self.scroll = 0;
    }

    fn scroll_up(&mut self, rows: usize) {
        self.view.set_follow(false);
        self.scroll = self
            .scroll
            .saturating_add(rows)
            .min(self.view.len().saturating_sub(1));
    }

    fn scroll_down(&mut self, rows: usize) {
        self.scroll = self.scroll.saturating_sub(rows);
        if self.scroll == 0 {
            self.view.set_follow(true);
        }
    }

    /// Scope, level, source, follow and stderr drops as one short label.
    pub fn header(&self, focused: Option<&str>) -> String {
        let mut header = String::new();
        self.write_header(&mut header, focused);
        header
    }

    /// [`Self::header`], appended to `out`.
    pub fn write_header(&self, out: &mut String, focused: Option<&str>) {
        let scope = match self.scope {
            PaneScope::All => "all bots",
            other => other.label(focused),
        };
        let _ = write!(
            out,
            "{scope} ≥{} src:{} {}",
            self.view.filter().min_level().label(),
            self.view
                .filter()
                .single_source()
                .map_or("all", Source::label),
            if self.view.follow() {
                "follow"
            } else {
                "paused"
            }
        );
        let stderr_dropped = frontend_core::log::stderr_dropped();
        if stderr_dropped > 0 {
            let _ = write!(out, " stderr dropped:{stderr_dropped}");
        }
    }
}

fn level_style(level: Level) -> Style {
    match level {
        Level::Debug => Style::default().fg(Color::DarkGray),
        Level::Info => Style::default(),
        Level::Warn => Style::default().fg(Color::Yellow),
        Level::Error => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
    }
}

fn put(buf: &mut Buffer, right: u16, x: &mut u16, y: u16, text: &str, style: Style) {
    if *x < right {
        let (nx, _) = buf.set_stringn(*x, y, text, (right - *x) as usize, style);
        *x = nx;
    }
}

/// Draw the view's rows into `area`, newest at the bottom, `scroll` rows up
/// from the newest. Wide areas get the game-tick column; the all-bots
/// scope gets the slot column.
pub fn render_rows(state: &LogPaneState, area: Rect, buf: &mut Buffer, scroll: usize) {
    let dim = Style::default().fg(Color::DarkGray);
    let accent = Style::default().fg(Color::Yellow);
    let right = area.x + area.width;
    let rows = state.view.rows();
    let end = rows.len().saturating_sub(scroll);
    let start = end.saturating_sub(usize::from(area.height));
    let all = state.view.scope().is_all();
    let ticks = area.width >= 100;
    let mut tick = [0u8; 16];
    for (i, entry) in rows.range(start..end).enumerate() {
        let y = area.y + i as u16;
        let mut x = area.x;
        put(buf, right, &mut x, y, entry.clock().as_str(), dim);
        x += 1;
        if ticks {
            put(
                buf,
                right,
                &mut x,
                y,
                tick_text(entry.tick(), &mut tick),
                dim,
            );
            x += 1;
        }
        if all {
            slot_col(entry.slot(), &mut x, y, right, buf, accent);
        }
        put(buf, right, &mut x, y, entry.source().label(), dim);
        x += 1;
        put(
            buf,
            right,
            &mut x,
            y,
            entry.message(),
            level_style(entry.level()),
        );
    }
    if rows.is_empty() && area.height > 0 {
        no_lines(area, right, buf, dim);
    }
}

/// The "(no lines match)" notice over an empty view.
fn no_lines(area: Rect, right: u16, buf: &mut Buffer, dim: Style) {
    let mut x = area.x;
    put(buf, right, &mut x, area.y, "(no lines match)", dim);
}

/// The slot column's mark, or `*` when the entry has no slot.
fn slot_col(slot: Option<&str>, x: &mut u16, y: u16, right: u16, buf: &mut Buffer, accent: Style) {
    put(buf, right, x, y, slot.unwrap_or("*"), accent);
    *x += 1;
}

/// The tick column's text (`t123    ` or `t-`), written into `scratch`.
fn tick_text(tick: Option<u32>, scratch: &mut [u8; 16]) -> &str {
    let mut cursor = std::io::Cursor::new(&mut scratch[..]);
    let _ = match tick {
        Some(t) => write!(cursor, "t{t:<7}"),
        None => write!(cursor, "t-      "),
    };
    let len = cursor.position() as usize;
    std::str::from_utf8(&scratch[..len]).unwrap_or("")
}

/// The full log view (the Logs tab). Returns nothing; the caller records
/// [`LogPane::rows_area`] for wheel hits.
pub struct LogPane<'a> {
    pub state: &'a LogPaneState,
    pub focused: Option<&'a str>,
}

impl LogPane<'_> {
    /// Where the rows land inside `area` (below header and search, above
    /// the help line).
    pub fn rows_area(area: Rect) -> Rect {
        let inner = Block::default().borders(Borders::ALL).inner(area);
        Rect::new(
            inner.x,
            inner.y + 2,
            inner.width,
            inner.height.saturating_sub(3),
        )
    }

    /// The header line: scope, level, source, follow, the stderr-drop count
    /// and the session-file state.
    fn header_line(&self, buf: &mut Buffer, right: u16, inner: Rect, accent: Style, dim: Style) {
        let mut x = inner.x;
        let y = inner.y;
        put(
            buf,
            right,
            &mut x,
            y,
            &self.state.header(self.focused),
            accent,
        );
        if self.state.view.dropped() > 0 {
            put(buf, right, &mut x, y, " +rolled off", dim);
        }
        if global().file_open() {
            put(buf, right, &mut x, y, " file", dim);
        }
    }
}

impl Widget for LogPane<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let state = self.state;
        Clear.render(area, buf);
        let block = Block::default().borders(Borders::ALL).title(" Log ");
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height < 3 || inner.width < 20 {
            return;
        }
        let dim = Style::default().fg(Color::DarkGray);
        let accent = Style::default().fg(Color::Yellow);
        let right = inner.x + inner.width;
        self.header_line(buf, right, inner, accent, dim);
        let x = search_line(buf, right, inner, state, accent, dim);
        if let Some(status) = &state.status {
            let mut sx = x.saturating_add(2).max(inner.x + inner.width / 2);
            put(buf, right, &mut sx, inner.y + 1, status, dim);
        }
        render_rows(state, Self::rows_area(area), buf, state.scroll);
        let help_y = inner.y + inner.height - 1;
        let mut x = inner.x;
        put(
            buf,
            right,
            &mut x,
            help_y,
            "/ search v level s source b scope f follow ↑↓ scroll w save F file",
            dim,
        );
    }
}

/// The search line: the `/` prompt, the query and the cursor while
/// editing; returns the column after the query.
fn search_line(
    buf: &mut Buffer,
    right: u16,
    inner: Rect,
    state: &LogPaneState,
    accent: Style,
    dim: Style,
) -> u16 {
    let y = inner.y + 1;
    let mut x = inner.x;
    put(
        buf,
        right,
        &mut x,
        y,
        "/",
        if state.editing { accent } else { dim },
    );
    put(buf, right, &mut x, y, &state.search, Style::default());
    if state.editing {
        put(buf, right, &mut x, y, "_", accent);
    }
    x
}
