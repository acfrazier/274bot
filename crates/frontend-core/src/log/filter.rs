//! The view's filter: a minimum level, a [`Source`] bit mask and an ASCII
//! case-insensitive text search over the message and slot name.

use api::hostlog::{Level, Source};

use super::entry::LogEntry;

/// Which rows a view shows. Text search is ASCII case-insensitive over the
/// message and the slot name.
#[derive(Debug, PartialEq, Eq)]
pub struct LogFilter {
    pub(super) min_level: Level,
    /// [`Source::bit`] mask; all bits set shows every source.
    pub(super) sources: u8,
    pub(super) text: String,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self {
            min_level: Level::Info,
            sources: ALL_SOURCES,
            text: String::new(),
        }
    }
}

/// Every [`Source`] bit.
pub const ALL_SOURCES: u8 = {
    let mut mask = 0;
    let mut i = 0;
    while i < Source::ALL.len() {
        mask |= Source::ALL[i].bit();
        i += 1;
    }
    mask
};

impl LogFilter {
    /// Lowest severity shown.
    pub fn min_level(&self) -> Level {
        self.min_level
    }

    /// Set the lowest severity shown.
    pub fn set_min_level(&mut self, min_level: Level) {
        self.min_level = min_level;
    }

    /// [`Source::bit`] mask; all bits set shows every source.
    pub fn sources(&self) -> u8 {
        self.sources
    }

    /// Set the source mask.
    pub fn set_sources(&mut self, sources: u8) {
        self.sources = sources;
    }

    /// Text search, ASCII case-insensitive over the message and slot name.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replace the search text.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
    }

    pub fn matches(&self, entry: &LogEntry) -> bool {
        entry.level >= self.min_level
            && self.sources & entry.source.bit() != 0
            && (self.text.is_empty()
                || contains_ignore_ascii_case(&entry.message, &self.text)
                || entry
                    .slot
                    .as_deref()
                    .is_some_and(|slot| contains_ignore_ascii_case(slot, &self.text)))
    }

    /// Only this source, or every source when `source` is `None`.
    pub fn set_source(&mut self, source: Option<Source>) {
        self.sources = source.map_or(ALL_SOURCES, Source::bit);
    }

    /// The single selected source, `None` when all (or several) are shown.
    pub fn single_source(&self) -> Option<Source> {
        Source::ALL.into_iter().find(|s| s.bit() == self.sources)
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    n.is_empty() || h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// Length and hash of the filter text, so `edit_filter` notices an in-place
/// edit of the same length without keeping a second copy of the text.
pub(super) fn text_fingerprint(text: &str) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    (text.len(), hasher.finish())
}
