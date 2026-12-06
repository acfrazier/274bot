//! A front end's filtered copy of one scope, refreshed incrementally from
//! the [`super::LogStore`].

use std::collections::VecDeque;

use super::entry::{
    LogEntry, LogScope, LogScopeKind, ALL_VIEW_CAP, PROCESS_RING_CAP, SLOT_RING_CAP,
};
use super::filter::{text_fingerprint, LogFilter};

/// A front end's filtered copy of one scope. [`super::LogStore::refresh`]
/// brings it up to date: nothing happens (no lock, no allocation) while the
/// store and the filter are unchanged; new matching lines are appended; a
/// scope or filter change rebuilds.
#[derive(Debug)]
pub struct LogView {
    pub(super) scope: LogScope,
    pub(super) filter: LogFilter,
    pub(super) rows: VecDeque<LogEntry>,
    pub(super) cap: usize,
    pub(super) seen_generation: u64,
    pub(super) last_seq: u64,
    pub(super) rebuild: bool,
    pub(super) dropped: u64,
    /// Scratch for merging rings in [`LogScope::All`].
    pub(super) merge: Vec<(u64, usize, usize)>,
    /// Renderer hint: keep the newest row in view.
    pub(super) follow: bool,
}

impl LogView {
    pub fn new(scope: LogScope) -> Self {
        let cap = scope_cap(&scope);
        Self {
            scope,
            filter: LogFilter::default(),
            rows: VecDeque::new(),
            cap,
            seen_generation: 0,
            last_seq: 0,
            rebuild: true,
            dropped: 0,
            merge: Vec::new(),
            follow: true,
        }
    }

    pub fn scope(&self) -> &LogScope {
        &self.scope
    }

    /// Point the view at `slot` (or the process ring for `None`), including
    /// when it showed every bot. Allocates only when the slot actually
    /// changes.
    pub fn follow_slot(&mut self, slot: Option<&str>) {
        let same = match (self.scope.slot_name(), slot) {
            (Some(current), Some(slot)) => current == slot,
            (None, None) => self.scope.is_process(),
            _ => false,
        };
        if !same {
            self.set_scope(slot.map_or(LogScope::Process, LogScope::slot));
        }
    }

    pub fn set_scope(&mut self, scope: LogScope) {
        if self.scope != scope {
            self.cap = scope_cap(&scope);
            self.scope = scope;
            self.rebuild = true;
        }
    }

    pub fn filter(&self) -> &LogFilter {
        &self.filter
    }

    /// Edit the filter; a change rebuilds on the next refresh.
    pub fn edit_filter(&mut self, edit: impl FnOnce(&mut LogFilter)) {
        let min_level = self.filter.min_level;
        let sources = self.filter.sources;
        let text = text_fingerprint(&self.filter.text);
        edit(&mut self.filter);
        if self.filter.min_level != min_level
            || self.filter.sources != sources
            || text_fingerprint(&self.filter.text) != text
        {
            self.rebuild = true;
        }
    }

    pub fn rows(&self) -> &VecDeque<LogEntry> {
        &self.rows
    }

    /// Whether the view should keep the newest row in sight.
    pub fn follow(&self) -> bool {
        self.follow
    }

    /// Set whether the view should keep the newest row in sight.
    pub fn set_follow(&mut self, follow: bool) {
        self.follow = follow;
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Lines the scope's ring(s) evicted (oldest first) since they started.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The visible rows as text, one [`LogEntry::write_line`] per row (Copy
    /// and Save log…).
    pub fn to_text(&self) -> String {
        let mut out = String::with_capacity(self.rows.len() * 96);
        for row in &self.rows {
            row.write_line(&mut out);
            out.push('\n');
        }
        out
    }

    pub(super) fn push_row(&mut self, entry: &LogEntry) {
        if self.rows.len() == self.cap {
            self.rows.pop_front();
        }
        self.rows.push_back(entry.duplicate());
    }
}

fn scope_cap(scope: &LogScope) -> usize {
    match &scope.0 {
        LogScopeKind::Slot { .. } => SLOT_RING_CAP,
        LogScopeKind::Process => PROCESS_RING_CAP,
        LogScopeKind::All => ALL_VIEW_CAP,
    }
}
