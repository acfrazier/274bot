//! Saving the visible log to a file: the in-flight ticket, the pane scope
//! cycle, and the off-thread write the `SaveLog` command issues.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;

use super::entry::LogEntry;
use super::view::LogView;
use super::{global, LogScope};

/// A Save log… in flight on its own thread; poll it from the UI.
#[derive(Debug, Default)]
pub struct SaveTicket(Arc<Mutex<Option<Result<PathBuf, String>>>>);

impl SaveTicket {
    /// Share the in-flight handle with the writer thread. Not [`Clone`].
    pub(crate) fn share(&self) -> Self {
        Self(Arc::clone(&self.0))
    }

    /// The outcome once the write finished; `None` while it runs. Every
    /// handle on the save sees it (the session settles the `SaveLog`
    /// command from its own handle).
    pub fn poll(&self) -> Option<Result<PathBuf, String>> {
        self.0.lock().clone()
    }
}

/// Which rows a log pane reads; `Bot` follows the focused bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneScope {
    Bot,
    Process,
    All,
}

impl PaneScope {
    /// The next choice in the cycle Bot, Process, All.
    pub fn next(self) -> Self {
        match self {
            Self::Bot => Self::Process,
            Self::Process => Self::All,
            Self::All => Self::Bot,
        }
    }

    /// The scope's name; the focused bot's for `Bot`. Borrows, never builds.
    pub fn label(self, focused: Option<&str>) -> &str {
        match self {
            Self::Bot => focused.unwrap_or("process"),
            Self::Process => "process",
            Self::All => "all",
        }
    }

    /// Point `view` at this scope (the focused bot for `Bot`) and pull new
    /// rows from the store. With `count_appended`, returns how many rows were
    /// appended after the newest the view held (a paused view keeps its
    /// place by that many); otherwise, and when nothing changed, `0`
    /// without scanning rows (one atomic load, no allocation).
    pub fn refresh(self, view: &mut LogView, focused: Option<&str>, count_appended: bool) -> usize {
        match self {
            Self::Bot => view.follow_slot(focused),
            Self::Process => view.set_scope(LogScope::Process),
            Self::All => view.set_scope(LogScope::All),
        }
        let newest = view.rows().back().map(LogEntry::seq);
        if !global().refresh(view) || !count_appended {
            return 0;
        }
        count_appended_rows(view, newest)
    }
}

/// Rows newer than `newest` (the newest the view held before a refresh),
/// scanned from the back; `None` counts nothing.
fn count_appended_rows(view: &LogView, newest: Option<u64>) -> usize {
    view.rows()
        .iter()
        .rev()
        .take_while(|e| match newest {
            Some(seq) => e.seq() > seq,
            None => false,
        })
        .count()
}

/// The Save log… a pane waits on: at most one write in flight.
#[derive(Debug, Default)]
pub struct PendingSave(Option<SaveTicket>);

impl PendingSave {
    /// Whether a write is in flight.
    pub fn is_pending(&self) -> bool {
        self.0.is_some()
    }

    /// Follow the write the `SaveLog` command started; `None` clears.
    pub fn follow(&mut self, ticket: Option<SaveTicket>) {
        self.0 = ticket;
    }

    /// The saved file or the failure once the write finished.
    pub fn finished(&mut self) -> Option<Result<PathBuf, String>> {
        let result = self.0.as_ref()?.poll()?;
        self.0 = None;
        Some(result)
    }
}

/// Write `text` to `path` off the caller's thread (private file and
/// directory permissions). Issued by the `SaveLog` command.
pub(crate) fn save_text(path: PathBuf, text: String) -> SaveTicket {
    let ticket = SaveTicket::default();
    let out = ticket.share();
    std::thread::spawn(move || {
        *out.0.lock() = Some(save_outcome(&path, &text));
    });
    ticket
}

/// The write result for `path`: the saved path on success, the formatted
/// failure otherwise.
fn save_outcome(path: &Path, text: &str) -> Result<PathBuf, String> {
    write_text(path, text)
        .map(|()| path.to_path_buf())
        .map_err(|e| format!("save log {}: {e}", path.display()))
}

fn write_text(path: &Path, text: &str) -> std::io::Result<()> {
    vault::write_private_file(path, text.as_bytes())
}
