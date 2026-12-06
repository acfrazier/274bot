//! The report of a command run on marked bots (group walk, Assign, log in
//! and out, ...). Every marked row appears exactly once, with one outcome:
//! done, skipped (it could not take the command) or failed (it took the
//! command and the command was refused). Failed rows come first, then
//! skipped, then done, so a one-line banner cut at the terminal width keeps
//! the failures.

use std::fmt::{self, Write as _};

use crate::Brief;

/// Names listed per outcome kind in the summary; the counts cover the rest.
const LISTED: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BulkOutcomeKind {
    Done,
    Skipped,
    Pending,
    Failed,
}

/// What a command came to for one marked bot.
#[derive(Debug, PartialEq, Eq)]
pub struct BulkOutcome {
    kind: BulkOutcomeKind,
    reason: Option<String>,
}

impl BulkOutcome {
    /// The command took effect (the report's `done` verb).
    pub const DONE: Self = Self {
        kind: BulkOutcomeKind::Done,
        reason: None,
    };

    /// The command is retained for completion after an asynchronous
    /// prerequisite.
    pub const PENDING: Self = Self {
        kind: BulkOutcomeKind::Pending,
        reason: None,
    };

    fn rank(&self) -> u8 {
        match self.kind {
            BulkOutcomeKind::Failed => 0,
            BulkOutcomeKind::Skipped => 1,
            BulkOutcomeKind::Pending => 2,
            BulkOutcomeKind::Done => 3,
        }
    }

    pub fn skipped(reason: impl Into<String>) -> Self {
        Self {
            kind: BulkOutcomeKind::Skipped,
            reason: Some(reason.into()),
        }
    }

    pub fn failed(reason: impl Into<String>) -> Self {
        Self {
            kind: BulkOutcomeKind::Failed,
            reason: Some(reason.into()),
        }
    }

    /// Whether the command took effect.
    pub fn is_done(&self) -> bool {
        self.kind == BulkOutcomeKind::Done
    }

    /// Whether the bot was not eligible.
    pub fn is_skipped(&self) -> bool {
        self.kind == BulkOutcomeKind::Skipped
    }

    /// Whether the command is retained for an asynchronous prerequisite.
    pub fn is_pending(&self) -> bool {
        self.kind == BulkOutcomeKind::Pending
    }

    /// Whether the command was refused.
    pub fn is_failed(&self) -> bool {
        self.kind == BulkOutcomeKind::Failed
    }

    /// Skip or failure text, when this outcome carries one.
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
}

/// One marked row's outcome.
#[derive(Debug, PartialEq, Eq)]
pub struct BulkRow {
    profile: String,
    outcome: BulkOutcome,
    /// Host detail carries zone labels or the legacy-grid note through row
    /// inspection and summary rendering without changing the short outcome.
    detail: Option<String>,
}

impl BulkRow {
    pub fn new(profile: impl Into<String>, outcome: BulkOutcome) -> Self {
        Self {
            profile: profile.into(),
            outcome,
            detail: None,
        }
    }
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// The marked profile this row is for.
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// What the command came to for this profile.
    pub fn outcome(&self) -> &BulkOutcome {
        &self.outcome
    }

    /// Host detail, when the short outcome is not enough.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}

fn write_row_reason(text: &mut String, row: &BulkRow, reason: &str) {
    let _ = write!(text, "{}: ", row.profile);
    if let Some(detail) = row.detail.as_deref() {
        let detail_includes_reason = detail == reason
            || detail
                .strip_prefix(reason)
                .is_some_and(|suffix| suffix.starts_with(':'));
        if detail_includes_reason {
            text.push_str(detail);
        } else {
            let _ = write!(text, "{reason} — {detail}");
        }
    } else {
        text.push_str(reason);
    }
}

/// Failed rows first, then skipped, then pending, then done; profiles by
/// name within one rank.
fn row_rank(a: &BulkRow, b: &BulkRow) -> std::cmp::Ordering {
    a.outcome
        .rank()
        .cmp(&b.outcome.rank())
        .then_with(|| a.profile.cmp(&b.profile))
}

/// The report of one command on the marked rows.
#[derive(Debug, PartialEq, Eq)]
pub struct BulkReport {
    label: &'static str,
    done_verb: &'static str,
    rows: Vec<BulkRow>,
    /// Set when the whole command was refused before any bot was asked
    /// (for a walk: no destination, stale map binding, no navigation).
    refusal: Option<String>,
    /// The producer wrote each failed row's detail to the log (a walk
    /// refusal: the host logs it once per bot), so the brief may point there.
    detail_logged: bool,
}

impl BulkReport {
    /// `label` heads the summary (`Walk marked`); `done_verb` names the
    /// bots the command took effect on (`walking`).
    pub fn new(
        label: &'static str,
        done_verb: &'static str,
        mut rows: Vec<BulkRow>,
        refusal: Option<String>,
    ) -> Self {
        rows.sort_by(row_rank);
        Self {
            label,
            done_verb,
            rows,
            refusal,
            detail_logged: false,
        }
    }

    /// The producer wrote each failed row's detail to the log, so
    /// [`Self::brief`] points at the log.
    #[must_use]
    pub fn with_detail_logged(mut self) -> Self {
        self.detail_logged = true;
        self
    }

    /// A report for a click with nothing marked.
    pub fn none_marked(label: &'static str, done_verb: &'static str) -> Self {
        Self::new(label, done_verb, Vec::new(), None)
    }

    pub fn rows(&self) -> &[BulkRow] {
        &self.rows
    }

    /// The reason the whole command was refused, when it was.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// Names of the bots the command took effect on, in report order.
    pub fn done(&self) -> impl Iterator<Item = &str> + '_ {
        self.rows
            .iter()
            .filter_map(|row| row.outcome.is_done().then_some(row.profile.as_str()))
    }

    pub fn done_count(&self) -> usize {
        self.count(BulkOutcome::is_done)
    }

    pub fn skipped_count(&self) -> usize {
        self.count(BulkOutcome::is_skipped)
    }

    pub fn failed_count(&self) -> usize {
        self.count(BulkOutcome::is_failed)
    }

    pub fn pending_count(&self) -> usize {
        self.count(BulkOutcome::is_pending)
    }

    fn count(&self, pick: impl Fn(&BulkOutcome) -> bool) -> usize {
        self.rows.iter().filter(|row| pick(&row.outcome)).count()
    }

    /// `Label: verb D, skipped K[, pending P][, failed F]`, then each
    /// failure, skip and retained pending reason. Successful detailed rows
    /// are also named. A refused command names its one cause instead.
    pub fn summary(&self) -> String {
        if let Some(reason) = &self.refusal {
            return format!(
                "{}: {reason} ({} marked bots not sent)",
                self.label,
                self.rows.len()
            );
        }
        if self.rows.is_empty() {
            return format!("{}: no bots marked", self.label);
        }
        let (done, skipped, pending, failed) = (
            self.done_count(),
            self.skipped_count(),
            self.pending_count(),
            self.failed_count(),
        );
        let mut text = format!(
            "{}: {} {done}, skipped {skipped}",
            self.label, self.done_verb
        );
        if pending > 0 {
            let _ = write!(text, ", pending {pending}");
        }
        if failed > 0 {
            let _ = write!(text, ", failed {failed}");
        }
        append_failed_rows(&mut text, &self.rows);
        let skipped_sep = if failed > 0 { "; skipped " } else { ": " };
        append_skipped_rows(&mut text, &self.rows, skipped_sep);
        if pending > 0 {
            let pending_sep = if failed > 0 || skipped > 0 {
                "; "
            } else {
                ": "
            };
            append_pending_rows(&mut text, &self.rows, pending_sep);
        }
        let detail_sep = if failed > 0 || skipped > 0 || pending > 0 {
            "; "
        } else {
            ": "
        };
        append_done_details(&mut text, &self.rows, detail_sep);
        text
    }
}

/// Up to [`LISTED`] failed rows, each `name: reason`; the banner keeps the
/// failures first.
fn append_failed_rows(text: &mut String, rows: &[BulkRow]) {
    let mut sep = ": ";
    for row in rows
        .iter()
        .filter(|row| row.outcome.is_failed())
        .take(LISTED)
    {
        let Some(reason) = row.outcome.reason() else {
            continue;
        };
        let _ = write!(text, "{sep}");
        write_row_reason(text, row, reason);
        sep = "; ";
    }
}

/// Up to [`LISTED`] skipped rows; `first_sep` carries the "; skipped"
/// lead-in when failures were listed before them.
fn append_skipped_rows(text: &mut String, rows: &[BulkRow], first_sep: &str) {
    let mut sep = first_sep;
    for row in rows
        .iter()
        .filter(|row| row.outcome.is_skipped())
        .take(LISTED)
    {
        let Some(reason) = row.outcome.reason() else {
            continue;
        };
        let _ = write!(text, "{sep}");
        write_row_reason(text, row, reason);
        sep = ", ";
    }
}

/// Up to [`LISTED`] pending rows, each `name: detail` (or `pending`).
fn append_pending_rows(text: &mut String, rows: &[BulkRow], first_sep: &str) {
    let mut sep = first_sep;
    for row in rows
        .iter()
        .filter(|row| row.outcome.is_pending())
        .take(LISTED)
    {
        let _ = write!(
            text,
            "{sep}{}: {}",
            row.profile,
            row.detail.as_deref().unwrap_or("pending")
        );
        sep = ", ";
    }
}

/// Up to [`LISTED`] done rows that carry host detail.
fn append_done_details(text: &mut String, rows: &[BulkRow], first_sep: &str) {
    let mut sep = first_sep;
    for row in rows
        .iter()
        .filter(|row| row.outcome.is_done() && row.detail.is_some())
        .take(LISTED)
    {
        let detail = row.detail.as_deref().unwrap_or_default();
        let _ = write!(text, "{sep}{}: {detail}", row.profile);
        sep = "; ";
    }
}

impl BulkReport {
    /// The one line a front end shows: the counts, the first failed (else
    /// skipped) bot by name with its short reason, and the log pointer when
    /// the producer logged the detail. `summary()` keeps the whole text with
    /// up to six names per kind; this line does not carry it.
    ///
    /// The parts are added in priority order and the last ones that do not
    /// fit [`crate::SUMMARY_MAX`] characters are dropped: the label and
    /// counts, then the bot's name (cut to 16 characters), then its reason.
    pub fn brief(&self) -> Brief {
        if self.refusal.is_none() && self.rows.is_empty() {
            return Brief::new(format!("{}: no bots marked", self.label));
        }
        let mut brief = match &self.refusal {
            Some(reason) => Brief::new(format!(
                "{}: {reason} ({} marked bots not sent)",
                self.label,
                self.rows.len()
            )),
            None => self.counts_brief(),
        };
        if self.detail_logged {
            if self.refusal.is_some() || self.failed_count() > 0 {
                brief = brief.logged_by_producer();
            }
        } else if self.summary() != brief.summary() {
            // Nobody logged the rest: [`Brief::publish`] writes the whole
            // summary once, with every name and reason.
            brief = brief.with_detail([self.summary()]);
        }
        brief
    }

    /// The counts line with the first failed (else skipped) bot, added in
    /// priority order until [`crate::SUMMARY_MAX`] characters run out.
    fn counts_brief(&self) -> Brief {
        const NAME_CHARS: usize = 16;
        let (done, skipped, pending, failed) = (
            self.done_count(),
            self.skipped_count(),
            self.pending_count(),
            self.failed_count(),
        );
        let mut text = format!(
            "{}: {} {done}, skipped {skipped}",
            self.label, self.done_verb
        );
        if pending > 0 {
            let _ = write!(text, ", pending {pending}");
        }
        if failed > 0 {
            let _ = write!(text, ", failed {failed}");
        }
        self.append_first_problem(&mut text, NAME_CHARS);
        Brief::new(text)
    }

    /// The first failed (else skipped) row's clause and its short reason,
    /// appended while they fit [`crate::SUMMARY_MAX`].
    fn append_first_problem(&self, text: &mut String, name_chars: usize) {
        // Rows sort failed, skipped, pending, done: the first row is the
        // first failure, else the first skip.
        let first = self
            .rows
            .first()
            .filter(|row| row.outcome.is_failed() || row.outcome.is_skipped());
        let Some(row) = first else {
            return;
        };
        let kind = if row.outcome.is_failed() {
            "failed"
        } else {
            "skipped"
        };
        let name = api::hostlog::cut_chars(&row.profile, name_chars);
        let clause = format!(" — first {kind}: {name}");
        if (text.chars().count() + clause.chars().count()) > crate::SUMMARY_MAX {
            return;
        }
        text.push_str(&clause);
        let Some(reason) = row.outcome.reason() else {
            return;
        };
        let reason = format!(" ({reason})");
        if (text.chars().count() + reason.chars().count()) <= crate::SUMMARY_MAX {
            text.push_str(&reason);
        }
    }
}

impl fmt::Display for BulkReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary())
    }
}
