use super::copy::CopyQueue;
use super::restart::RestartPrompt;
use super::{OTHER_CARD, UNASSIGNED};
use crate::operations::OperationId;
use crate::session::NativeCopyCancellation;

/// Result of one applied sync. Counts fill in as member writes settle.
#[derive(Debug, PartialEq, Eq)]
pub struct SyncReport {
    pub(crate) op: OperationId,
    pub(crate) source: String,
    pub(crate) card: String,
    pub(crate) card_name: String,
    pub(super) selection: script::ScriptSel,
    pub(crate) skipped: Vec<(String, String)>,
    pub(crate) saved: usize,
    /// A newer edit of this card's parameters on the member (on a failed
    /// save, a newer write of the member) owns its value.
    pub(crate) superseded: usize,
    pub(crate) failed: Vec<(String, String)>,
    pub(crate) delivered: usize,
    pub(crate) unchanged: usize,
    pub(crate) stale: usize,
    pub(crate) not_running: usize,
    pub(crate) applied: usize,
    pub(crate) pending_boundary: usize,
    pub(crate) restart_required: usize,
    pub(super) restart_profiles: Vec<String>,
    pub(crate) live_rejected: Vec<(String, String)>,
    pub(crate) excluded: Vec<(String, Vec<String>)>,
    /// Marked-scope syncs: the unmarked members left unchanged.
    pub(crate) unmarked: Option<usize>,
    /// Member writes not yet settled: (write operation, member).
    pub(super) pending: Vec<(OperationId, String)>,
    /// A native copy's targets still waiting for room.
    pub(super) queued: Option<Box<CopyQueue>>,
    pub(super) copy_cancellation: Option<NativeCopyCancellation>,
    /// Applied by a planned fleet action: its text stays off the banner
    /// (the plan's result line reports it).
    pub(super) quiet: bool,
    pub(super) text: String,
}

impl SyncReport {
    /// The write operation this report belongs to.
    pub fn op(&self) -> OperationId {
        self.op
    }

    /// Profile whose parameters were copied.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Canonical card identity.
    pub fn card(&self) -> &str {
        &self.card
    }

    /// Display name of the card.
    pub fn card_name(&self) -> &str {
        &self.card_name
    }

    /// Members skipped, with reasons.
    pub fn skipped(&self) -> &[(String, String)] {
        &self.skipped
    }

    /// How many member writes saved.
    pub fn saved(&self) -> usize {
        self.saved
    }

    /// How many member writes were superseded.
    pub fn superseded(&self) -> usize {
        self.superseded
    }

    /// Member writes that failed, with reasons.
    pub fn failed(&self) -> &[(String, String)] {
        &self.failed
    }

    /// How many runs received the bag.
    pub fn delivered(&self) -> usize {
        self.delivered
    }

    /// How many members were unchanged.
    pub fn unchanged(&self) -> usize {
        self.unchanged
    }

    /// How many captured runs were stale.
    pub fn stale(&self) -> usize {
        self.stale
    }

    /// How many members were not running the card.
    pub fn not_running(&self) -> usize {
        self.not_running
    }

    /// How many live deliveries applied.
    pub fn applied(&self) -> usize {
        self.applied
    }

    /// How many live deliveries waited on a boundary.
    pub fn pending_boundary(&self) -> usize {
        self.pending_boundary
    }

    /// How many live deliveries require a restart.
    pub fn restart_required(&self) -> usize {
        self.restart_required
    }

    /// Live deliveries rejected, with reasons.
    pub fn live_rejected(&self) -> &[(String, String)] {
        &self.live_rejected
    }

    /// Per-target fields kept locally.
    pub fn excluded(&self) -> &[(String, Vec<String>)] {
        &self.excluded
    }

    /// Unmarked members left unchanged, when the scope was marked-only.
    pub fn unmarked(&self) -> Option<usize> {
        self.unmarked
    }

    /// Member writes not settled yet, queued targets included.
    pub fn pending(&self) -> usize {
        self.pending.len()
            + self
                .queued
                .as_ref()
                .map_or(0, |queue| queue.remaining.len())
    }

    pub fn is_settled(&self) -> bool {
        self.pending.is_empty() && self.queued.is_none()
    }

    /// One line for the operator: persistence and live delivery counted
    /// separately. Rebuilt only when a member settles.
    pub fn summary(&self) -> &str {
        &self.text
    }

    pub(super) fn restart_prompt(&self) -> Option<RestartPrompt> {
        RestartPrompt::new(
            self.op,
            self.selection.clone(),
            self.card_name.clone(),
            self.restart_profiles.clone(),
        )
    }

    pub(super) fn refresh(&mut self) {
        let mut text = format!(
            "Apply to {} {}: saved {}",
            if self.unmarked.is_some() {
                "marked"
            } else {
                "all"
            },
            self.card_name,
            self.saved
        );
        let counts = [
            (self.failed.len(), "failed"),
            (self.superseded, "superseded"),
            (self.pending(), "saving"),
        ];
        for (n, label) in counts {
            if n > 0 {
                text.push_str(&format!(", {label} {n}"));
            }
        }
        if let Some(skipped) = self.skipped_summary() {
            text.push_str(&skipped);
        }
        text.push_str(&self.live_summary());
        self.refresh_details(&mut text);
        self.text = text;
    }

    fn skipped_summary(&self) -> Option<String> {
        if self.skipped.is_empty() {
            return None;
        }
        let mut kinds: Vec<(&str, usize)> = Vec::new();
        for (_, reason) in &self.skipped {
            let label = match reason.as_str() {
                OTHER_CARD => "other card",
                UNASSIGNED => "unassigned",
                other => other,
            };
            match kinds.iter_mut().find(|(kind, _)| *kind == label) {
                Some((_, n)) => *n += 1,
                None => kinds.push((label, 1)),
            }
        }
        let kinds = kinds
            .iter()
            .map(|(kind, n)| format!("{n} {kind}"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(", skipped {} ({kinds})", self.skipped.len()))
    }

    fn live_summary(&self) -> String {
        let live = [
            (self.delivered, "delivered"),
            (self.unchanged, "unchanged"),
            (self.stale, "stale (restarted)"),
            (self.not_running, "not running"),
            (self.applied, "applied"),
            (self.pending_boundary, "pending boundary"),
            (self.restart_required, "restart required"),
            (self.live_rejected.len(), "rejected"),
        ];
        let mut text = String::new();
        let mut first = true;
        for (n, label) in live {
            if n > 0 {
                text.push_str(if first { "; live: " } else { ", " });
                text.push_str(&format!("{label} {n}"));
                first = false;
            }
        }
        text
    }

    fn refresh_details(&self, text: &mut String) {
        for (member, error) in self.failed.iter().take(4) {
            text.push_str(&format!("; {member}: {error} (not pushed)"));
        }
        if self.unmarked.is_some() {
            for (member, reason) in self.skipped.iter().take(4) {
                text.push_str(&format!("; {member}: skipped, {reason}"));
            }
        }
        if let Some(unmarked) = self.unmarked.filter(|n| *n > 0) {
            text.push_str(&format!("; {unmarked} unmarked unchanged"));
        }
        for (member, fields) in &self.excluded {
            text.push_str(&format!("; {member}: preserved {}", fields.join(", ")));
        }
        for (member, error) in &self.live_rejected {
            text.push_str(&format!("; {member}: saved, live rejected: {error}"));
        }
    }
}
