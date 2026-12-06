//! Bounded walk recovery counters and return-stall state.

use super::*;

/// One fresh plan from the observed position is the supported recovery.
pub(super) const MAX_RETURN_RECOVERY_ATTEMPTS: u8 = 2;

/// Shared bounded-recovery policy, not a content timer: one initial route plus two fresh replans.
pub(crate) const QUEST_WALK_MAX_ATTEMPTS: u8 = 3;

/// The bounded next-tick retry of the survival retreat walks, and the classification of the
/// receipts a walk owner that keeps its own counter may plan again after
/// ([`WalkRetryState::retryable_receipt`]). Quester's approach walks recover through
/// [`WalkRecovery`].
pub(crate) struct WalkRetryState {
    pub(super) recovery: ReturnStallRecovery,
    // Read only while recovery is pending.
    pub(super) retry_after_tick: u64,
}

impl Default for WalkRetryState {
    fn default() -> Self {
        Self {
            recovery: ReturnStallRecovery::with_max_attempts(QUEST_WALK_MAX_ATTEMPTS),
            retry_after_tick: 0,
        }
    }
}

impl WalkRetryState {
    pub(crate) fn observe_failure(&mut self, receipt: &WalkReceipt, tick: u64) -> bool {
        if self.recovery.observe_receipt(receipt) {
            self.retry_after_tick = tick;
            true
        } else {
            false
        }
    }

    /// Whether an approach or walk owner may plan again toward the same goal; a relocation is
    /// never retryable here because the goal belonged to the old position.
    pub(crate) fn retryable_receipt(receipt: &WalkReceipt) -> bool {
        let has_blocked_zones = receipt
            .blocked
            .as_deref()
            .is_some_and(|blocked| !blocked.is_empty());
        receipt.refusal.is_none()
            && !has_blocked_zones
            && matches!(
                &receipt.end,
                WalkEnd::NoPath | WalkEnd::RouteEnded | WalkEnd::Stalled(_) | WalkEnd::Failed
            )
    }

    pub(crate) fn pending(&self) -> bool {
        self.recovery.pending()
    }

    pub(crate) fn waiting_for_next_tick(&self, tick: u64) -> bool {
        self.pending() && tick <= self.retry_after_tick
    }

    pub(crate) fn action_submitted(&mut self) {
        self.recovery.action_submitted();
        self.retry_after_tick = 0;
    }

    pub(crate) fn retry_attempt_number(&self) -> u8 {
        self.recovery.retry_attempt_number()
    }
}

/// Counts recovery submissions separately; `max_attempts` includes the initial action.
pub(crate) struct ReturnStallRecovery {
    pub(super) actions: u8,
    pub(super) max_attempts: u8,
    pub(super) pending: bool,
}

impl Default for ReturnStallRecovery {
    fn default() -> Self {
        Self {
            actions: 0,
            max_attempts: MAX_RETURN_RECOVERY_ATTEMPTS,
            pending: false,
        }
    }
}

impl ReturnStallRecovery {
    /// Set a total request limit, including the initial request.
    pub(crate) fn with_max_attempts(max_attempts: u8) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            ..Self::default()
        }
    }

    pub(crate) fn observe_receipt(&mut self, receipt: &WalkReceipt) -> bool {
        self.observe_retryable(WalkRetryState::retryable_receipt(receipt))
    }

    /// Dialogue also retries expired assessments, which have no walk receipt.
    pub(crate) fn observe_retryable(&mut self, retryable: bool) -> bool {
        retryable && self.admit(self.max_attempts.saturating_sub(1))
    }

    pub(super) fn admit(&mut self, budget: u8) -> bool {
        if self.actions < budget && !self.pending {
            self.pending = true;
            true
        } else {
            false
        }
    }

    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    pub(crate) fn action_submitted(&mut self) {
        if self.pending {
            self.actions = self.actions.saturating_add(1);
            self.pending = false;
        }
    }

    pub(crate) fn reset(&mut self) {
        self.actions = 0;
        self.pending = false;
    }

    /// Number of the next request after the initial request.
    pub(crate) fn retry_attempt_number(&self) -> u8 {
        self.actions.saturating_add(2)
    }
}


