//! The process-wide structured log: one bounded ring per slot plus a process
//! ring, secret redaction on the way in, and the incremental refresh that
//! brings a [`super::LogView`] up to date.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Once};

use api::hostlog::{Level, Record, Source};
use parking_lot::Mutex;

use crate::log_file::SessionLogFile;

use super::entry::{LogEntry, LogScopeKind, MESSAGE_CAP, PROCESS_RING_CAP, SLOT_RING_CAP};
use super::view::LogView;

#[derive(Debug, Default)]
struct Ring {
    entries: VecDeque<LogEntry>,
    /// Entries evicted from the front since the ring was created.
    dropped: u64,
}

impl Ring {
    fn push(&mut self, entry: LogEntry, cap: usize) {
        if self.entries.len() == cap {
            self.entries.pop_front();
            self.dropped += 1;
        }
        self.entries.push_back(entry);
    }
}

#[derive(Default)]
struct Inner {
    next_seq: u64,
    process: Ring,
    slots: HashMap<Arc<str>, Ring>,
    file: Option<SessionLogFile>,
    /// Reused line buffer for the session file.
    line: String,
}

/// Process-wide structured log. See the module docs.
pub struct LogStore {
    inner: Mutex<Inner>,
    /// Bumped after every push; a view compares it before locking.
    generation: AtomicU64,
    /// Whether a session file is open, readable without the lock.
    file_open: AtomicBool,
}

impl Default for LogStore {
    fn default() -> Self {
        Self::new()
    }
}

static GLOBAL: LazyLock<LogStore> = LazyLock::new(LogStore::new);
static INSTALL: Once = Once::new();

/// The process store, installed as the `api::hostlog` sink on first use.
pub fn global() -> &'static LogStore {
    let store = &*GLOBAL;
    INSTALL.call_once(|| {
        api::hostlog::install_sink(store);
    });
    store
}

/// Stderr lines dropped by the process-owned bounded host-log writer.
pub fn stderr_dropped() -> u64 {
    api::hostlog::stderr_dropped()
}

impl api::hostlog::Sink for LogStore {
    fn record(&self, record: &Record<'_>) {
        self.push(record);
    }
}

impl LogStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            generation: AtomicU64::new(0),
            file_open: AtomicBool::new(false),
        }
    }

    /// Store one line: redact secrets, flatten control characters, cap the
    /// length, stamp wall time, order and (when the record has none) the
    /// slot's current game tick, then forward it to the session file when
    /// one is open. Never blocks on I/O.
    pub fn push(&self, record: &Record<'_>) {
        let local = super::time::LocalTime::now();
        let message = clean_message(record.message);
        let tick = record
            .tick
            .or_else(|| record.slot.and_then(api::hostlog::slot_tick));
        let mut inner = self.inner.lock();
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let slot = record
            .slot
            .map(|name| match inner.slots.get_key_value(name) {
                Some((key, _)) => Arc::clone(key),
                None => Arc::from(name),
            });
        let entry = LogEntry {
            seq,
            clock: super::entry::Clock::from_local(&local),
            tick,
            level: record.level,
            source: record.source,
            slot: slot.clone(),
            message,
        };
        if inner.file.is_some() {
            let Inner { file, line, .. } = &mut *inner;
            line.clear();
            entry.write_line(line);
            if let Some(file) = file.as_ref() {
                file.send(line);
            }
        }
        match slot {
            Some(slot) => inner
                .slots
                .entry(slot)
                .or_default()
                .push(entry, SLOT_RING_CAP),
            None => inner.process.push(entry, PROCESS_RING_CAP),
        }
        drop(inner);
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// A line for `slot` from a front end or the operator session.
    pub fn slot_line(&self, slot: &str, source: Source, level: Level, message: &str) {
        self.push(&Record {
            slot: Some(slot),
            tick: None,
            source,
            level,
            message,
        });
    }

    /// A line no slot owns.
    pub fn process_line(&self, source: Source, level: Level, message: &str) {
        self.push(&Record {
            slot: None,
            tick: None,
            source,
            level,
            message,
        });
    }

    /// Whether a per-session file is open (one atomic load).
    pub fn file_open(&self) -> bool {
        self.file_open.load(Ordering::Relaxed)
    }

    /// Current store generation; changes after every push.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Bring `view` up to date. Returns whether its rows changed.
    pub fn refresh(&self, view: &mut LogView) -> bool {
        let generation = self.generation();
        if !view.rebuild && view.seen_generation == generation {
            return false;
        }
        let inner = self.inner.lock();
        let rebuilt = view.rebuild;
        if rebuilt {
            view.rows.clear();
            view.last_seq = 0;
            view.rebuild = false;
        }
        let before = view.rows.back().map(|e| e.seq);
        let after = view.last_seq;
        let single = match &view.scope.0 {
            LogScopeKind::Slot { name } => Some(inner.slots.get(name.as_str())),
            LogScopeKind::Process => Some(Some(&inner.process)),
            LogScopeKind::All => None,
        };
        match single {
            Some(Some(ring)) => {
                view.dropped = ring.dropped;
                append_ring(view, ring, after);
            }
            Some(None) => view.dropped = 0,
            None => merge_all_rings(view, &inner, after),
        }
        view.seen_generation = generation;
        rebuilt || view.rows.back().map(|e| e.seq) != before
    }

    /// Bytes held by `slot`'s ring: the ring buffer itself plus message
    /// heap and the shared slot name.
    pub fn slot_bytes(&self, slot: &str) -> usize {
        let inner = self.inner.lock();
        inner.slots.get_key_value(slot).map_or(0, |(name, ring)| {
            ring.entries.capacity() * std::mem::size_of::<LogEntry>()
                + ring.entries.iter().map(LogEntry::heap_bytes).sum::<usize>()
                + name.len()
        })
    }

    /// Entries currently held for `slot` (0 when it never logged).
    pub fn slot_len(&self, slot: &str) -> usize {
        self.inner
            .lock()
            .slots
            .get(slot)
            .map_or(0, |r| r.entries.len())
    }

    /// Copy `slot`'s newest line into `out` (replacing its content). Returns
    /// whether the slot has one. The caller reuses `out`, so a Fleet row
    /// costs no allocation when its line fits.
    pub fn slot_last_message(&self, slot: &str, out: &mut String) -> bool {
        out.clear();
        let inner = self.inner.lock();
        match inner.slots.get(slot).and_then(|ring| ring.entries.back()) {
            Some(entry) => {
                out.push_str(&entry.message);
                true
            }
            None => false,
        }
    }

    /// Turn the per-session file on (`Some`) or off (`None`). Closing drops
    /// the sender; the writer thread flushes what it has and exits on its
    /// own, so neither direction blocks the caller on I/O.
    pub fn set_file(&self, file: Option<SessionLogFile>) {
        let open = file.is_some();
        let old = std::mem::replace(&mut self.inner.lock().file, file);
        self.file_open.store(open, Ordering::Relaxed);
        drop(old);
    }

    /// Path of the open session file, if any.
    pub fn file_path(&self) -> Option<PathBuf> {
        self.inner
            .lock()
            .file
            .as_ref()
            .map(|f| f.path().to_path_buf())
    }

    /// The open session file's path and where its writer stands, if a file
    /// is open.
    pub(crate) fn file_state(&self) -> Option<(PathBuf, crate::log_file::SinkState)> {
        self.inner
            .lock()
            .file
            .as_ref()
            .map(|f| (f.path().to_path_buf(), f.state()))
    }

    /// Where the open session file's writer stands (`None` while no file is
    /// open). Copies nothing: a front end asks this every frame.
    pub(crate) fn file_phase(&self) -> Option<crate::log_file::SessionFilePhase> {
        self.inner.lock().file.as_ref().map(|f| f.phase())
    }

    /// Fixture seam: the open session file's writer failed with `cause`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn fail_file_for_test(&self, cause: &str) {
        if let Some(file) = self.inner.lock().file.as_ref() {
            file.fail_for_test(cause);
        }
    }

    /// The cause the open session file's writer failed with, if it failed
    /// (allocates only then).
    pub fn file_failure(&self) -> Option<String> {
        let state = self.inner.lock().file.as_ref()?.state();
        match state {
            crate::log_file::SinkState::Failed(cause) => Some(cause),
            crate::log_file::SinkState::Opening | crate::log_file::SinkState::Open => None,
        }
    }
}

fn append_ring(view: &mut LogView, ring: &Ring, after: u64) {
    let start = ring.entries.partition_point(|e| e.seq <= after);
    for entry in ring.entries.range(start..) {
        if view.filter.matches(entry) {
            view.push_row(entry);
        }
    }
    if let Some(last) = ring.entries.back() {
        view.last_seq = view.last_seq.max(last.seq);
    }
}

/// Merge every ring into `view` for [`super::LogScope::All`]: append the
/// rows newer than `after` across all rings in seq order, reusing the
/// view's merge scratch.
fn merge_all_rings(view: &mut LogView, inner: &Inner, after: u64) {
    let mut rings: Vec<&Ring> = Vec::with_capacity(inner.slots.len() + 1);
    rings.push(&inner.process);
    rings.extend(inner.slots.values());
    view.dropped = rings.iter().map(|r| r.dropped).sum();
    let mut merge = std::mem::take(&mut view.merge);
    merge.clear();
    for (ring_index, ring) in rings.iter().enumerate() {
        let start = ring.entries.partition_point(|e| e.seq <= after);
        for i in start..ring.entries.len() {
            merge.push((ring.entries[i].seq, ring_index, i));
        }
    }
    merge.sort_unstable_by_key(|&(seq, ..)| seq);
    for &(_, ring_index, i) in &merge {
        let entry = &rings[ring_index].entries[i];
        if view.filter.matches(entry) {
            view.push_row(entry);
        }
    }
    if let Some(&(seq, ..)) = merge.last() {
        view.last_seq = seq;
    }
    merge.clear();
    view.merge = merge;
}

/// Redact secrets, flatten newlines/tabs to spaces and cap the length.
fn clean_message(message: &str) -> Box<str> {
    let redacted = api::hostlog::redact(message);
    let current = &*redacted;
    let needs_flatten = current.contains(['\n', '\r', '\t']);
    if !needs_flatten && current.len() <= MESSAGE_CAP {
        return match redacted {
            std::borrow::Cow::Owned(s) => s.into_boxed_str(),
            std::borrow::Cow::Borrowed(s) => s.into(),
        };
    }
    let mut out = String::with_capacity(current.len().min(MESSAGE_CAP));
    for ch in current.chars() {
        let ch = if matches!(ch, '\n' | '\r' | '\t') {
            ' '
        } else {
            ch
        };
        if out.len() + ch.len_utf8() > MESSAGE_CAP - '…'.len_utf8() {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out.into_boxed_str()
}

/// Map a script line (isolate `this.log`, lifecycle errors staged by the
/// slot) onto the log's source/level.
pub fn classify_script_line(line: &str) -> (Source, Level) {
    if line.starts_with("watchdog") {
        return (Source::Watchdog, Level::Warn);
    }
    if line.starts_with("slow tick") || line.starts_with("skipped stale ticks") {
        return (Source::Script, Level::Debug);
    }
    let error = line.starts_with("script panic")
        || line.starts_with("script stopped")
        || line.contains("Error:")
        || line.contains(" threw")
        || line.contains("error:");
    (
        Source::Script,
        if error { Level::Error } else { Level::Info },
    )
}
