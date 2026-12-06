//! The log's value types: the inline wall clock, one structured line, the
//! scope a view reads from, and the ring caps that bound them.

use std::fmt::Write as _;
use std::sync::Arc;

use api::hostlog::{Level, Source};

use super::time::LocalTime;

/// Entries kept per slot ring.
pub const SLOT_RING_CAP: usize = 500;
/// Entries kept in the process ring (lines no slot owns).
pub const PROCESS_RING_CAP: usize = 500;
/// Longest stored message in bytes; longer lines keep their head and end
/// in `…`. [`api::hostlog::pack`] keeps its lines under it.
pub const MESSAGE_CAP: usize = api::hostlog::LINE_BYTES;
/// Rows a [`LogScope::All`] view keeps (the newest across every ring).
pub const ALL_VIEW_CAP: usize = 1_000;

/// Local wall time `HH:MM:SS.mmm`, stored inline so rendering allocates
/// nothing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Clock([u8; 12]);

impl Clock {
    pub fn as_str(&self) -> &str {
        // Only ASCII digits, ':' and '.' are ever written.
        std::str::from_utf8(&self.0).unwrap_or("??:??:??.???")
    }

    pub(super) fn from_local(t: &LocalTime) -> Self {
        let mut b = *b"00:00:00.000";
        put2(&mut b[0..2], t.hour);
        put2(&mut b[3..5], t.minute);
        put2(&mut b[6..8], t.second);
        b[9] = b'0' + (t.millis / 100 % 10) as u8;
        b[10] = b'0' + (t.millis / 10 % 10) as u8;
        b[11] = b'0' + (t.millis % 10) as u8;
        Clock(b)
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

fn put2(out: &mut [u8], v: u32) {
    out[0] = b'0' + (v / 10 % 10) as u8;
    out[1] = b'0' + (v % 10) as u8;
}

/// One structured log line.
#[derive(Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// Process-wide order; strictly increasing across every ring.
    pub(super) seq: u64,
    pub(super) clock: Clock,
    /// Game tick the slot had observed, when the line came from a slot
    /// thread or a status poll that knows it.
    pub(super) tick: Option<u32>,
    pub(super) level: Level,
    pub(super) source: Source,
    /// `None` for process lines.
    pub(super) slot: Option<Arc<str>>,
    pub(super) message: Box<str>,
}

impl LogEntry {
    /// Process-wide order; strictly increasing across every ring.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Local wall time `HH:MM:SS.mmm`.
    pub fn clock(&self) -> Clock {
        self.clock
    }

    /// Game tick the slot had observed, when known.
    pub fn tick(&self) -> Option<u32> {
        self.tick
    }

    /// Severity of this line.
    pub fn level(&self) -> Level {
        self.level
    }

    /// Which subsystem produced this line.
    pub fn source(&self) -> Source {
        self.source
    }

    /// Slot name, or `None` for process lines.
    pub fn slot(&self) -> Option<&str> {
        self.slot.as_deref()
    }

    /// The redacted message text.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// A retained copy of this line for a [`super::LogView`]. Not [`Clone`].
    pub(crate) fn duplicate(&self) -> Self {
        Self {
            seq: self.seq,
            clock: self.clock,
            tick: self.tick,
            level: self.level,
            source: self.source,
            slot: self.slot.clone(),
            message: self.message.clone(),
        }
    }

    /// Heap plus inline bytes this entry holds (the slot name is shared by
    /// every entry of its ring and counted once per ring).
    pub(super) fn heap_bytes(&self) -> usize {
        self.message.len()
    }

    /// `HH:MM:SS.mmm t=<tick> <slot> <level> <source> <message>`.
    pub fn write_line(&self, out: &mut String) {
        out.push_str(self.clock.as_str());
        match self.tick {
            Some(tick) => {
                let _ = write!(out, " t={tick:<6}");
            }
            None => out.push_str(" t=-     "),
        }
        let _ = write!(
            out,
            " {:<12} {:<5} {:<8} {}",
            self.slot.as_deref().unwrap_or("*"),
            self.level.label(),
            self.source.label(),
            self.message
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum LogScopeKind {
    Slot { name: String },
    Process,
    All,
}

/// Where a view reads from.
#[derive(Debug, PartialEq, Eq)]
pub struct LogScope(pub(super) LogScopeKind);

#[expect(
    non_upper_case_globals,
    reason = "the scope constants read as enum variants at call sites (`LogScope::Process`)"
)]
impl LogScope {
    /// Lines no slot owns (vault, catalog, process-wide errors).
    pub const Process: Self = Self(LogScopeKind::Process);
    /// Every ring, newest [`ALL_VIEW_CAP`] rows in order.
    pub const All: Self = Self(LogScopeKind::All);

    /// One slot's ring.
    pub fn slot(name: impl AsRef<str>) -> Self {
        Self(LogScopeKind::Slot {
            name: name.as_ref().to_string(),
        })
    }

    /// The slot name when this scope is one slot.
    pub fn slot_name(&self) -> Option<&str> {
        match &self.0 {
            LogScopeKind::Slot { name } => Some(name.as_str()),
            LogScopeKind::Process | LogScopeKind::All => None,
        }
    }

    /// Whether this scope is every ring.
    pub fn is_all(&self) -> bool {
        matches!(self.0, LogScopeKind::All)
    }

    /// Whether this scope is the process ring.
    pub fn is_process(&self) -> bool {
        matches!(self.0, LogScopeKind::Process)
    }
}
