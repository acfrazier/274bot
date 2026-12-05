#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReloadOutcomeKind {
    NothingChanged,
    NeedsConfirm,
    Applied,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReloadOutcome {
    kind: ReloadOutcomeKind,
    restarted: usize,
    stopped_paused: usize,
    failed: usize,
    error: Option<String>,
}

impl ReloadOutcome {
    pub const NOTHING_CHANGED: Self = Self {
        kind: ReloadOutcomeKind::NothingChanged,
        restarted: 0,
        stopped_paused: 0,
        failed: 0,
        error: None,
    };
    pub const NEEDS_CONFIRM: Self = Self {
        kind: ReloadOutcomeKind::NeedsConfirm,
        restarted: 0,
        stopped_paused: 0,
        failed: 0,
        error: None,
    };

    pub fn applied(restarted: usize, stopped_paused: usize, failed: usize) -> Self {
        Self {
            kind: ReloadOutcomeKind::Applied,
            restarted,
            stopped_paused,
            failed,
            error: None,
        }
    }

    /// Apply failed with `error`.
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            kind: ReloadOutcomeKind::Failed,
            restarted: 0,
            stopped_paused: 0,
            failed: 0,
            error: Some(error.into()),
        }
    }

    /// Whether nothing on disk changed.
    pub fn is_nothing_changed(&self) -> bool {
        self.kind == ReloadOutcomeKind::NothingChanged
    }

    /// Whether a confirm is required before apply.
    pub fn is_needs_confirm(&self) -> bool {
        self.kind == ReloadOutcomeKind::NeedsConfirm
    }

    /// Failure text, when this outcome failed.
    pub fn failure(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Applied counts: restarted, stopped-paused, failed.
    pub fn applied_counts(&self) -> Option<(usize, usize, usize)> {
        match self.kind {
            ReloadOutcomeKind::Applied => Some((self.restarted, self.stopped_paused, self.failed)),
            _ => None,
        }
    }
}
