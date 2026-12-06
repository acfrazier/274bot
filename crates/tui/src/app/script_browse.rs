#[cfg(feature = "js")]
use crossterm::event::KeyModifiers;
#[cfg(any(feature = "js", feature = "luau"))]
use crossterm::event::{KeyCode, KeyEvent};
#[cfg(feature = "js")]
use ratatui::layout::Rect;
#[cfg(any(feature = "js", feature = "luau"))]
use ratatui::widgets::{Block, Borders};

#[cfg(any(feature = "js", feature = "luau"))]
use frontend_core::scripts::paths::{load_browse_entries, LoadBrowseEntry, LoadRuntimes};

#[cfg(feature = "js")]
use crate::script_shape::rs2b0t_root_has_index;

#[cfg(any(feature = "js", feature = "luau"))]
use super::construct::default_load_browse_dir;

#[cfg(any(feature = "js", feature = "luau"))]
use super::types::AppAction;
#[cfg(feature = "js")]
use super::types::CatalogEntry;
use super::types::TuiApp;

#[cfg(feature = "js")]
fn is_dir_entry(entry: &std::fs::DirEntry) -> bool {
    entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
}

impl TuiApp {
    /// The Load rows: the shared directory listing; `[Cancel]` is the row
    /// after the last entry.
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn load_entries(&self) -> Vec<LoadBrowseEntry> {
        let runtimes = LoadRuntimes {
            js: cfg!(feature = "js"),
            luau: cfg!(feature = "luau") && self.luau_setting.enabled(),
        };
        load_browse_entries(&self.script_load_dir, runtimes)
    }

    /// Activate the selected Load row of `entries` (the listing the caller
    /// already read): descend, go up, pick a file, or close on `[Cancel]`.
    #[cfg(any(feature = "js", feature = "luau"))]
    fn load_enter(&mut self, entries: &[LoadBrowseEntry]) -> AppAction {
        match entries.get(self.script_load_sel) {
            None if self.script_load_sel == entries.len() => {
                self.script_load_open = false;
                AppAction::None
            }
            Some(LoadBrowseEntry::Up) => {
                if let Some(parent) = self.script_load_dir.parent() {
                    self.script_load_dir = parent.to_path_buf();
                    self.script_load_sel = 0;
                }
                AppAction::None
            }
            Some(LoadBrowseEntry::Subdir(name)) => {
                self.script_load_dir.push(name.clone());
                self.script_load_sel = 0;
                AppAction::None
            }
            Some(LoadBrowseEntry::File(name)) => {
                let path = self.script_load_dir.join(name);
                self.script_load_open = false;
                AppAction::ScriptLoad(path)
            }
            _ => AppAction::None,
        }
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn load_on_key(&mut self, key: KeyEvent) -> AppAction {
        let entries = self.load_entries();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.script_load_sel > 0 {
                    self.script_load_sel -= 1;
                }
                AppAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.script_load_sel < entries.len() {
                    self.script_load_sel += 1;
                }
                AppAction::None
            }
            KeyCode::Esc => {
                self.script_load_open = false;
                AppAction::None
            }
            KeyCode::Enter => self.load_enter(&entries),
            _ => AppAction::None,
        }
    }

    /// Keys while the load-failure list is open: Up/Down pick a failure,
    /// PageUp/PageDown scroll its text, Esc or Enter close the list.
    #[cfg(feature = "js")]
    pub(crate) fn failures_on_key(&mut self, key: KeyEvent) -> AppAction {
        let text_rows = self.failure_text_rows();
        let page = text_rows.saturating_sub(1).max(1) as isize;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.step_failure(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step_failure(1),
            KeyCode::PageUp => self.scroll_failure_text(-page),
            KeyCode::PageDown => self.scroll_failure_text(page),
            KeyCode::Esc | KeyCode::Enter => self.script_failures_open = false,
            _ => {}
        }
        AppAction::None
    }

    /// The inner rectangle of the script pane, where the list draws.
    #[cfg(feature = "js")]
    fn failure_inner(&self) -> Rect {
        Block::default()
            .borders(Borders::ALL)
            .inner(self.script_area)
    }

    /// Rows the selected failure's text has.
    #[cfg(feature = "js")]
    fn failure_text_rows(&self) -> u16 {
        crate::script_failures::layout(self.failure_inner(), self.script_failures.len())
            .text
            .height
    }

    /// Open the load-failure list on the failure with `identity_key`: its
    /// whole diagnostic wraps in the text area and scrolls with PgUp/PgDn.
    /// `false` when no such failure is listed.
    #[cfg(feature = "js")]
    pub fn show_load_failure(&mut self, identity_key: &str) -> bool {
        let Some(index) = self
            .script_failures
            .iter()
            .position(|row| row.identity_key == identity_key)
        else {
            return false;
        };
        self.script_load_open = false;
        self.script_browse_open = false;
        self.script_failures_open = true;
        self.failure_sel = index;
        self.failure_scroll = 0;
        true
    }

    /// Select the failure `delta` rows away; the text starts at the top.
    #[cfg(feature = "js")]
    pub(crate) fn step_failure(&mut self, delta: isize) {
        let last = self.script_failures.len().saturating_sub(1);
        let next = self.failure_sel.saturating_add_signed(delta).min(last);
        if next != self.failure_sel {
            self.failure_sel = next;
            self.failure_scroll = 0;
        }
    }

    /// Scroll the selected failure's text by `delta` rows.
    #[cfg(feature = "js")]
    fn scroll_failure_text(&mut self, delta: isize) {
        let text =
            crate::script_failures::layout(self.failure_inner(), self.script_failures.len()).text;
        let max =
            crate::script_failures::max_text_scroll(&self.script_failures, self.failure_sel, text);
        self.failure_scroll = self
            .failure_scroll
            .saturating_add_signed(delta as i16)
            .min(max);
    }

    /// A click in the load-failure list: a row picks that failure.
    #[cfg(feature = "js")]
    pub(crate) fn failures_click(&mut self, col: u16, row: u16) -> AppAction {
        let parts =
            crate::script_failures::layout(self.failure_inner(), self.script_failures.len());
        if crate::layout::contains(parts.list, col, row) {
            let offset = crate::script_failures::list_offset(self.failure_sel, parts.list.height);
            let index = offset + usize::from(row - parts.list.y);
            if index < self.script_failures.len() && index != self.failure_sel {
                self.failure_sel = index;
                self.failure_scroll = 0;
            }
        }
        AppAction::None
    }

    /// Open the out-of-tree Load file browser.
    #[cfg(any(feature = "js", feature = "luau"))]
    pub fn open_script_load_browser(&mut self, last_dir: Option<&std::path::Path>) {
        self.script_load_dir = default_load_browse_dir(last_dir);
        self.script_load_sel = 0;
        self.script_load_open = true;
    }

    /// First-run catalog folder browser keys.
    #[cfg(feature = "js")]
    pub(crate) fn catalog_on_key(&mut self, key: KeyEvent) -> AppAction {
        let entries = self.catalog_entries();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.catalog_move(-1, entries.len()),
            KeyCode::Down | KeyCode::Char('j') => self.catalog_move(1, entries.len()),
            KeyCode::Esc => return AppAction::ScriptDeferCatalog,
            KeyCode::Enter => return self.catalog_activate(&entries),
            _ => {}
        }
        AppAction::None
    }

    #[cfg(feature = "js")]
    fn catalog_move(&mut self, delta: i32, len: usize) {
        if delta < 0 {
            if self.catalog_sel > 0 {
                self.catalog_sel -= 1;
            }
        } else if (self.catalog_sel + 1) < len {
            self.catalog_sel += 1;
        }
    }

    #[cfg(feature = "js")]
    fn catalog_activate(&mut self, entries: &[CatalogEntry]) -> AppAction {
        match entries.get(self.catalog_sel) {
            Some(CatalogEntry::Up) => {
                if let Some(parent) = self.rs2b0t_catalog_dir.parent() {
                    self.rs2b0t_catalog_dir = parent.to_path_buf();
                    self.catalog_sel = 0;
                }
                AppAction::None
            }
            Some(CatalogEntry::Subdir(name)) => {
                self.rs2b0t_catalog_dir.push(name.clone());
                self.catalog_sel = 0;
                AppAction::None
            }
            Some(CatalogEntry::UseFolder) => AppAction::ScriptUseCatalog,
            Some(CatalogEntry::NotNow) => AppAction::ScriptDeferCatalog,
            None => AppAction::None,
        }
    }

    #[cfg(feature = "js")]
    pub(crate) fn catalog_entries(&self) -> Vec<CatalogEntry> {
        let mut out = vec![CatalogEntry::Up];
        if let Ok(read) = std::fs::read_dir(&self.rs2b0t_catalog_dir) {
            let mut subdirs: Vec<String> = read
                .flatten()
                .filter(is_dir_entry)
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|name| !name.starts_with('.'))
                .collect();
            subdirs.sort();
            for name in subdirs {
                out.push(CatalogEntry::Subdir(name));
            }
        }
        if rs2b0t_root_has_index(&self.rs2b0t_catalog_dir) {
            out.push(CatalogEntry::UseFolder);
        }
        out.push(CatalogEntry::NotNow);
        out
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn load_click(&mut self, col: u16, row: u16) -> AppAction {
        let inner = Block::default()
            .borders(Borders::ALL)
            .inner(self.script_area);
        if row < inner.y + 2 {
            return AppAction::None;
        }
        let line = row - (inner.y + 2);
        let entries = self.load_entries();
        if usize::from(line) == self.script_load_sel && self.script_load_sel <= entries.len() {
            self.script_load_sel = usize::from(line);
            return self.load_enter(&entries);
        }
        if usize::from(line) <= entries.len() {
            self.script_load_sel = usize::from(line);
        }
        let _ = col;
        AppAction::None
    }

    #[cfg(feature = "js")]
    pub(crate) fn catalog_click(&mut self, col: u16, row: u16) -> AppAction {
        let inner = Block::default()
            .borders(Borders::ALL)
            .inner(self.script_area);
        if row < inner.y + 2 {
            return AppAction::None;
        }
        let line = row - (inner.y + 2);
        let entries = self.catalog_entries();
        if usize::from(line) == self.catalog_sel && entries.get(self.catalog_sel).is_some() {
            self.catalog_sel = usize::from(line);
            return self.catalog_on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        if usize::from(line) < entries.len() {
            self.catalog_sel = usize::from(line);
        }
        let _ = col;
        AppAction::None
    }
}
