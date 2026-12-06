//! Bounded per-run trace: distinct-line digests, repeat folding and root events.

use super::*;

/// One distinct trace line: two independent 64-bit digests and its repeat
/// count. Only a repeated entry keeps its text, in `RunTrace::repeated`.
struct TraceEntry {
    hash: u64,
    /// An FNV-1a digest where `hash` is SipHash-1-3: two functions, so one
    /// collision does not repeat in the other.
    check: u64,
    repeats: u32,
}

/// The text of a trace entry that repeated, kept so `flush_repeats` can print
/// the line with its count. A stage of distinct lines keeps none.
struct RepeatedLine {
    entry: usize,
    line: Box<str>,
}

pub(super) struct RunTrace {
    entries: Vec<TraceEntry>,
    /// Texts of the current stage's entries that repeated; see `TraceEntry`.
    repeated: Vec<RepeatedLine>,
    /// Distinct lines the current stage keeps; see `stage_event_limit`.
    limit: usize,
    pub(super) started: bool,
    truncated: bool,
    pub(super) terminal_logged: bool,
}

impl Default for RunTrace {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            repeated: Vec::new(),
            limit: RUN_TRACE_EVENT_MIN,
            started: false,
            truncated: false,
            terminal_logged: false,
        }
    }
}

struct TraceLineWriter<'a> {
    line: &'a mut String,
    remaining: usize,
    truncated: bool,
}

impl fmt::Write for TraceLineWriter<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut end = 0;
        for (index, character) in text.char_indices() {
            let next = index + character.len_utf8();
            if next > self.remaining {
                break;
            }
            end = next;
        }
        self.line.push_str(&text[..end]);
        self.remaining -= end;
        if end == text.len() {
            Ok(())
        } else {
            self.truncated = true;
            Err(fmt::Error)
        }
    }
}

fn trace_line(args: fmt::Arguments<'_>, limit: usize) -> (String, bool) {
    let mut line = String::new();
    let mut writer = TraceLineWriter {
        line: &mut line,
        remaining: limit.saturating_sub(3),
        truncated: false,
    };
    let _ = writer.write_fmt(args);
    let truncated = writer.truncated;
    if truncated {
        line.push_str("...");
    }
    (line, truncated)
}

/// The table's identity for one trace line. `DefaultHasher` is deterministic
/// for a run, so equal lines always meet the same entry.
fn trace_hash(line: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}

/// The second, independent digest of a trace line: 64-bit FNV-1a, where
/// `trace_hash` is SipHash-1-3. A repeat needs both to match, so neither
/// function's collision alone can hide a different line.
fn trace_check(line: &str) -> u64 {
    let mut check: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in line.bytes() {
        check ^= u64::from(byte);
        check = check.wrapping_mul(0x0000_0100_0000_01b3);
    }
    check
}

impl RunTrace {
    pub(super) fn record(
        &mut self,
        output: &mut dyn NativeOutput,
        level: api::hostlog::Level,
        args: fmt::Arguments<'_>,
    ) {
        let (line, truncated) = trace_line(args, RUN_TRACE_LINE_LIMIT);
        self.truncated |= truncated;
        let hash = trace_hash(&line);
        let check = trace_check(&line);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.hash == hash && entry.check == check)
        {
            let repeats = self.entries[index].repeats.saturating_add(1);
            self.entries[index].repeats = repeats;
            if repeats == 1 {
                // The first repeat keeps the line text this log call already
                // built; both digests matched, so it is the first line's text,
                // and `flush_repeats` prints it with the count.
                self.repeated.push(RepeatedLine {
                    entry: index,
                    line: line.into_boxed_str(),
                });
            }
            return;
        }
        if self.entries.len() >= self.limit {
            self.truncated = true;
            return;
        }
        output.log(level, &line);
        self.entries.push(TraceEntry {
            hash,
            check,
            repeats: 0,
        });
    }

    /// Start a stage's fresh budget, sized from its compiled trace units. The
    /// ending stage's folded repeats and truncation warning are emitted first;
    /// then its lines are dropped, so one bot's memory stays bounded by its
    /// largest stage and a later stage logs its lines even when an earlier
    /// one was truncated.
    pub(super) fn begin_stage(&mut self, output: &mut dyn NativeOutput, units: usize) {
        self.flush_repeats(output);
        self.entries.clear();
        self.limit = stage_event_limit(units);
    }

    pub(super) fn flush_repeats(&mut self, output: &mut dyn NativeOutput) {
        self.repeated
            .sort_unstable_by_key(|repeated| repeated.entry);
        for repeated in std::mem::take(&mut self.repeated) {
            let Some(entry) = self.entries.get_mut(repeated.entry) else {
                continue;
            };
            if entry.repeats == 0 {
                continue;
            }
            let (line, _) = trace_line(
                format_args!(
                    "{} (repeated {} additional times)",
                    repeated.line, entry.repeats
                ),
                RUN_TRACE_LINE_LIMIT + 64,
            );
            output.log(api::hostlog::Level::Warn, &line);
            entry.repeats = 0;
        }
        if self.truncated {
            output.log(
                api::hostlog::Level::Warn,
                "quester trace truncated after the event limit",
            );
            self.truncated = false;
        }
    }

    pub(super) fn terminal(
        &mut self,
        output: &mut dyn NativeOutput,
        level: api::hostlog::Level,
        args: fmt::Arguments<'_>,
    ) {
        let (line, truncated) = trace_line(args, RUN_TRACE_LINE_LIMIT);
        output.log(level, &line);
        if truncated {
            output.log(
                api::hostlog::Level::Warn,
                "quester terminal trace event was truncated",
            );
        }
    }
}
/// Where a root trace line belongs: its quest, its stage and the step in flight.
pub(super) struct RootSite<'a> {
    pub(super) quest: &'a str,
    pub(super) stage: &'a str,
    pub(super) step: &'a CompiledStep,
}

pub(super) fn trace_root_event(
    trace: &mut RunTrace,
    output: &mut dyn NativeOutput,
    level: api::hostlog::Level,
    site: RootSite<'_>,
    event: fmt::Arguments<'_>,
) {
    trace.record(
        output,
        level,
        format_args!(
            "quester {}: stage {} step {} ({}) {event}",
            site.quest,
            site.stage,
            site.step.id.0.as_ref(),
            site.step.kind.as_ref()
        ),
    );
}
