//! The two formatting passes of one stderr entry: a counting pass that
//! allocates nothing, and a writing pass into storage its plan covers.
//!
//! Split from `hostlog` with the queue in `hostlog_stderr`; both passes are
//! pure over their inputs, and the caller owns reservation and counting.

use super::hostlog_stderr::{Entry, Plan, STDERR_ENTRY_LINES, STDERR_LINE_BYTES};
use super::hostlog_stderr::{STDERR_MARKER_BYTES, STDERR_PIECE_BYTES};
use std::fmt;

/// Largest prefix of `value` that fits `room` bytes and ends at a character
/// boundary.
fn fit(value: &str, room: usize) -> usize {
    let mut end = room.min(value.len());
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// The first pass over an entry: counts bytes and the pieces of
/// [`STDERR_PIECE_BYTES`] it splits into, and allocates nothing.
struct Measure {
    piece: usize,
    pieces: usize,
    len: usize,
}

impl fmt::Write for Measure {
    fn write_str(&mut self, mut value: &str) -> fmt::Result {
        self.len += value.len();
        while !value.is_empty() {
            self.pieces = self.pieces.max(1);
            let take = fit(value, STDERR_PIECE_BYTES - self.piece);
            if take == 0 {
                if self.pieces == STDERR_ENTRY_LINES {
                    return Err(fmt::Error);
                }
                self.pieces += 1;
                self.piece = 0;
                continue;
            }
            self.piece += take;
            value = &value[take..];
        }
        Ok(())
    }
}

/// What `line` needs, or `None` when it needs more than
/// [`STDERR_ENTRY_LINES`] lines (a formatting error counts the same way): the
/// caller counts the whole entry as dropped. A text that fits one line is one
/// line; a longer one is split at character boundaries into numbered lines.
pub(crate) fn measure_entry(line: fmt::Arguments<'_>) -> Option<Plan> {
    let mut measure = Measure {
        piece: 0,
        pieces: 0,
        len: 0,
    };
    fmt::write(&mut measure, line).ok()?;
    let lines = if measure.len <= STDERR_LINE_BYTES {
        1
    } else {
        measure.pieces
    };
    Some(Plan {
        len: measure.len,
        lines,
    })
}

/// The second pass: writes the entry into one buffer sized by its [`Plan`], so
/// the allocation never exceeds the reserved lines. A formatter that yields
/// another text the second time ends the pass.
struct EntryWriter {
    plan: Plan,
    out: String,
    piece: usize,
    piece_cap: usize,
    started: usize,
    written: usize,
}

impl EntryWriter {
    fn new(plan: Plan) -> Self {
        // A marker and the newline before it: at most STDERR_MARKER_BYTES + 1.
        let capacity = if plan.lines == 1 {
            plan.len
        } else {
            plan.len + plan.lines * (STDERR_MARKER_BYTES + 1)
        };
        Self {
            plan,
            out: String::with_capacity(capacity),
            piece: 0,
            piece_cap: if plan.lines == 1 {
                STDERR_LINE_BYTES
            } else {
                STDERR_PIECE_BYTES
            },
            started: 0,
            written: 0,
        }
    }

    fn start_piece(&mut self) -> fmt::Result {
        if self.started == self.plan.lines {
            return Err(fmt::Error);
        }
        self.started += 1;
        self.piece = 0;
        if self.plan.lines > 1 {
            if self.started > 1 {
                self.out.push('\n');
            }
            fmt::Write::write_fmt(
                &mut self.out,
                format_args!("[{}/{}] ", self.started, self.plan.lines),
            )?;
        }
        Ok(())
    }
}

impl fmt::Write for EntryWriter {
    fn write_str(&mut self, mut value: &str) -> fmt::Result {
        if self.written + value.len() > self.plan.len {
            return Err(fmt::Error);
        }
        self.written += value.len();
        while !value.is_empty() {
            if self.started == 0 {
                self.start_piece()?;
            }
            let take = fit(value, self.piece_cap - self.piece);
            if take == 0 {
                self.start_piece()?;
                continue;
            }
            self.out.push_str(&value[..take]);
            self.piece += take;
            value = &value[take..];
        }
        Ok(())
    }
}

/// Format `line` as the entry that `plan` describes. `None`: the second pass
/// did not match the first, and the caller counts the entry as dropped.
pub(crate) fn format_entry(line: fmt::Arguments<'_>, plan: Plan) -> Option<Entry> {
    let mut writer = EntryWriter::new(plan);
    fmt::write(&mut writer, line).ok()?;
    let matched = writer.written == plan.len && (plan.len == 0 || writer.started == plan.lines);
    matched.then_some(Entry {
        text: writer.out,
        lines: plan.lines,
    })
}
