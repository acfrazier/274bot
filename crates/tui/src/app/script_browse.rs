#[cfg(any(feature = "js", feature = "luau"))]
use crate::app::{ScriptsAction, TerminalAction};
#[cfg(any(feature = "js", feature = "luau"))]
use crate::picker::{ListCursor, Row};
#[cfg(feature = "js")]
use crossterm::event::KeyModifiers;
#[cfg(any(feature = "js", feature = "luau"))]
use crossterm::event::{KeyCode, KeyEvent};
#[cfg(feature = "js")]
use ratatui::layout::Rect;
#[cfg(feature = "js")]
use ratatui::widgets::{Block, Borders};

#[cfg(any(feature = "js", feature = "luau"))]
use frontend_core::scripts::paths::{load_browse_entries, LoadBrowseEntry, LoadRuntimes};

#[cfg(feature = "js")]
use crate::script_shape::{rs2b0t_root_has_index, BrowseStop};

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
            luau: cfg!(feature = "luau"),
        };
        load_browse_entries(&self.script_load_dir, runtimes)
    }

    /// The Load picker's rows: the entries, then `[Cancel]`.
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn load_rows(entries: &[LoadBrowseEntry]) -> Vec<Row> {
        entries
            .iter()
            .map(|entry| {
                Row::stop(match entry {
                    LoadBrowseEntry::Up => "[Up]".to_owned(),
                    LoadBrowseEntry::Subdir(name) => format!("{name}/"),
                    LoadBrowseEntry::File(name) => name.clone(),
                })
            })
            .chain(std::iter::once(Row::stop("[Cancel]")))
            .collect()
    }

    /// Run the Load row under the cursor of `entries` (the listing the
    /// caller already read): descend, go up, pick a file, or close on
    /// `[Cancel]`.
    #[cfg(any(feature = "js", feature = "luau"))]
    fn load_enter(&mut self, entries: &[LoadBrowseEntry]) -> AppAction {
        let cursor = self.load_list.cursor;
        match entries.get(cursor) {
            None if cursor == entries.len() => {
                self.script_load_open = false;
                AppAction::Terminal(TerminalAction::None)
            }
            Some(LoadBrowseEntry::Up) => {
                if let Some(parent) = self.script_load_dir.parent() {
                    self.script_load_dir = parent.to_path_buf();
                    self.load_list = ListCursor::default();
                }
                AppAction::Terminal(TerminalAction::None)
            }
            Some(LoadBrowseEntry::Subdir(name)) => {
                self.script_load_dir.push(name.clone());
                self.load_list = ListCursor::default();
                AppAction::Terminal(TerminalAction::None)
            }
            Some(LoadBrowseEntry::File(name)) => {
                let path = self.script_load_dir.join(name);
                self.script_load_open = false;
                AppAction::Scripts(ScriptsAction::Catalog(
                    crate::app::ScriptCatalogAction::ScriptLoad(path),
                ))
            }
            _ => AppAction::Terminal(TerminalAction::None),
        }
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn load_on_key(&mut self, key: KeyEvent) -> AppAction {
        let entries = self.load_entries();
        let rows = Self::load_rows(&entries);
        match key.code {
            KeyCode::Esc => {
                self.script_load_open = false;
                AppAction::Terminal(TerminalAction::None)
            }
            KeyCode::Enter => self.load_enter(&entries),
            code => {
                move_list(&mut self.load_list, &rows, code);
                AppAction::Terminal(TerminalAction::None)
            }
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
        AppAction::Terminal(TerminalAction::None)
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
        AppAction::Terminal(TerminalAction::None)
    }

    /// Open the out-of-tree Load file browser.
    #[cfg(any(feature = "js", feature = "luau"))]
    pub fn open_script_load_browser(&mut self, last_dir: Option<&std::path::Path>) {
        self.script_load_dir = default_load_browse_dir(last_dir);
        self.load_list = ListCursor::default();
        self.script_load_open = true;
    }

    /// Whether the catalog import is running (the popup shows it, and
    /// ignores Enter so a second press cannot stage a second import).
    #[cfg(feature = "js")]
    pub(crate) fn catalog_importing(&self) -> bool {
        matches!(
            self.catalog_import,
            super::types::CatalogImport::Importing(_)
        )
    }

    /// First-run catalog folder browser keys. While the import runs only
    /// Esc is live: it hides the popup and the import continues.
    #[cfg(feature = "js")]
    pub(crate) fn catalog_on_key(&mut self, key: KeyEvent) -> AppAction {
        if self.catalog_importing() {
            return if key.code == KeyCode::Esc {
                AppAction::Scripts(ScriptsAction::Catalog(
                    crate::app::ScriptCatalogAction::ScriptHideCatalog,
                ))
            } else {
                AppAction::Terminal(TerminalAction::None)
            };
        }
        let entries = self.catalog_entries();
        let rows = Self::catalog_rows(&entries);
        match key.code {
            KeyCode::Esc => AppAction::Scripts(ScriptsAction::Catalog(
                crate::app::ScriptCatalogAction::ScriptDeferCatalog,
            )),
            KeyCode::Enter => self.catalog_activate(&entries),
            code => {
                move_list(&mut self.catalog_list, &rows, code);
                AppAction::Terminal(TerminalAction::None)
            }
        }
    }

    /// The catalog picker's rows.
    #[cfg(feature = "js")]
    pub(crate) fn catalog_rows(entries: &[CatalogEntry]) -> Vec<Row> {
        entries
            .iter()
            .map(|entry| {
                Row::stop(match entry {
                    CatalogEntry::Up => "[Up]".to_owned(),
                    CatalogEntry::Subdir(name) => format!("{name}/"),
                    CatalogEntry::UseFolder => "[Use this folder]".to_owned(),
                    CatalogEntry::NotNow => "[Not now]".to_owned(),
                })
            })
            .collect()
    }

    /// Run the catalog row under the cursor.
    #[cfg(feature = "js")]
    fn catalog_activate(&mut self, entries: &[CatalogEntry]) -> AppAction {
        match entries.get(self.catalog_list.cursor) {
            Some(CatalogEntry::Up) => {
                if let Some(parent) = self.rs2b0t_catalog_dir.parent() {
                    self.rs2b0t_catalog_dir = parent.to_path_buf();
                    self.catalog_list = ListCursor::default();
                    self.catalog_error = None;
                }
                AppAction::Terminal(TerminalAction::None)
            }
            Some(CatalogEntry::Subdir(name)) => {
                self.rs2b0t_catalog_dir.push(name.clone());
                self.catalog_list = ListCursor::default();
                self.catalog_error = None;
                AppAction::Terminal(TerminalAction::None)
            }
            Some(CatalogEntry::UseFolder) => self.begin_catalog_import(),
            Some(CatalogEntry::NotNow) => AppAction::Scripts(ScriptsAction::Catalog(
                crate::app::ScriptCatalogAction::ScriptDeferCatalog,
            )),
            None => AppAction::Terminal(TerminalAction::None),
        }
    }

    /// `[Use this folder]`: the popup shows the import running from now on
    /// (Enter is ignored), and the cards the library has now are
    /// remembered, so the first new card can be found when it finishes.
    #[cfg(feature = "js")]
    fn begin_catalog_import(&mut self) -> AppAction {
        self.catalog_import =
            super::types::CatalogImport::Importing(self.rs2b0t_catalog_dir.clone());
        self.catalog_error = None;
        self.catalog_known = self
            .script_cards
            .iter()
            .map(|card| card.identity().to_owned())
            .collect();
        AppAction::Scripts(ScriptsAction::Catalog(
            crate::app::ScriptCatalogAction::ScriptUseCatalog,
        ))
    }

    /// The import could not start or failed: the popup shows the reason
    /// and the folder list again.
    #[cfg(feature = "js")]
    pub(crate) fn catalog_import_failed(&mut self, reason: String) {
        self.catalog_import = super::types::CatalogImport::Choosing;
        self.catalog_error = Some(reason);
    }

    /// The import finished: the popup closes and, when it was showing,
    /// Browse opens on the first new card once the cards are listed.
    #[cfg(feature = "js")]
    pub(crate) fn catalog_import_done(&mut self, popup_was_open: bool) {
        self.catalog_import = super::types::CatalogImport::Choosing;
        self.catalog_error = None;
        let known = std::mem::take(&mut self.catalog_known);
        self.browse_after_import = popup_was_open.then_some(known);
    }

    /// After an import, open Browse with the cursor on the first card that
    /// was not listed before it; the cards are the freshly copied ones.
    #[cfg(feature = "js")]
    pub(crate) fn open_browse_after_import(&mut self) {
        let Some(known) = self.browse_after_import.take() else {
            return;
        };
        let first_new = self
            .script_cards
            .iter()
            .position(|card| card.filter_match && !known.contains(card.identity()));
        self.script_browse_open = true;
        self.browse_cursor = first_new
            .map(BrowseStop::Card)
            .or_else(|| self.browse_start_cursor());
        self.browse_scroll = 0;
    }

    /// The catalog rows in popup order: `[Use this folder]` first when the
    /// index is found (the cursor starts on it), then `[Up]`, the
    /// subfolders and `[Not now]`.
    #[cfg(feature = "js")]
    pub(crate) fn catalog_entries(&self) -> Vec<CatalogEntry> {
        let mut out = Vec::new();
        if rs2b0t_root_has_index(&self.rs2b0t_catalog_dir) {
            out.push(CatalogEntry::UseFolder);
        }
        out.push(CatalogEntry::Up);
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
        out.push(CatalogEntry::NotNow);
        out
    }

    /// The picker row under a cell of the last draw.
    #[cfg(any(feature = "js", feature = "luau"))]
    fn picker_row_at(&self, col: u16, row: u16) -> Option<usize> {
        self.regions
            .picker
            .iter()
            .find(|(rect, _)| crate::layout::contains(*rect, col, row))
            .map(|(_, index)| *index)
    }

    /// A click on a Load row moves the cursor; a click on the cursor row
    /// runs it.
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn load_click(&mut self, col: u16, row: u16) -> AppAction {
        let Some(index) = self.picker_row_at(col, row) else {
            return AppAction::Terminal(TerminalAction::None);
        };
        if index == self.load_list.cursor {
            let entries = self.load_entries();
            return self.load_enter(&entries);
        }
        let rows = Self::load_rows(&self.load_entries());
        self.load_list.put_on(&rows, index);
        AppAction::Terminal(TerminalAction::None)
    }

    /// A click on a catalog row moves the cursor; a click on the cursor
    /// row runs it.
    #[cfg(feature = "js")]
    pub(crate) fn catalog_click(&mut self, col: u16, row: u16) -> AppAction {
        let Some(index) = self.picker_row_at(col, row) else {
            return AppAction::Terminal(TerminalAction::None);
        };
        if self.catalog_importing() {
            return AppAction::Terminal(TerminalAction::None);
        }
        if index == self.catalog_list.cursor {
            return self.catalog_on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        let rows = Self::catalog_rows(&self.catalog_entries());
        self.catalog_list.put_on(&rows, index);
        AppAction::Terminal(TerminalAction::None)
    }
}

/// Move a picker's cursor for a navigation key: Up/Down (or `k`/`j`), a page,
/// the ends. Other keys do nothing.
#[cfg(any(feature = "js", feature = "luau"))]
fn move_list(list: &mut ListCursor, rows: &[Row], code: KeyCode) {
    match code {
        KeyCode::Up | KeyCode::Char('k') => list.step(rows, -1, false),
        KeyCode::Down | KeyCode::Char('j') => list.step(rows, 1, false),
        KeyCode::PageUp => list.step(rows, -10, false),
        KeyCode::PageDown => list.step(rows, 10, false),
        KeyCode::Home => list.jump(rows, false),
        KeyCode::End => list.jump(rows, true),
        _ => {}
    }
}
