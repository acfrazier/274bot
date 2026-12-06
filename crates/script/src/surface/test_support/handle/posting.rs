//! Handle controls for snapshot posts, paint, probes, memory and retirement.

use super::*;

impl StubSurfaceHandle {
    /// Set the result returned by [`SurfaceRun::probe`].
    pub fn set_probe_response(&self, response: Result<serde_json::Value, String>) {
        *self
            .state
            .probe_response
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = response;
    }

    /// Set facts returned by [`SurfaceRun::posted_snapshot_facts`].
    pub fn set_posted_facts(&self, facts: Option<PostedSnapshotFacts>) {
        *self
            .state
            .reports
            .posted_facts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = facts;
    }

    /// Return how many allocation-free fact reads the run has served.
    pub fn posted_facts_reads(&self) -> usize {
        self.state.posted_facts_reads.load(Ordering::Relaxed)
    }

    /// Set the acceptance result for delta and wake snapshot posts.
    pub fn set_snapshot_acceptance(&self, acceptance: SnapshotAcceptance) {
        self.state
            .snapshot_delta_accepts
            .store(acceptance.delta, Ordering::Release);
        self.state
            .snapshot_wake_accepts
            .store(acceptance.wake, Ordering::Release);
    }

    /// Set the acceptance result for channel-event posts.
    pub fn set_channel_events_acceptance(&self, accepted: bool) {
        self.state
            .channel_events_accept
            .store(accepted, Ordering::Release);
    }

    /// Set the acceptance result for seat page dispatches.
    pub fn set_seat_page_acceptance(&self, accepted: bool) {
        self.state
            .seat_page_accept
            .store(accepted, Ordering::Release);
    }

    /// Set the paint frame returned by [`SurfaceRun::paint`].
    pub fn set_paint(&self, paint: Option<Arc<ScriptPaint>>) {
        *self
            .state
            .reports
            .paint
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = paint;
    }

    /// Set the result returned by [`SurfaceRun::journal_paint_hidden`].
    pub fn set_journal_paint_hidden(&self, hidden: bool) {
        self.state
            .journal_paint_hidden
            .store(hidden, Ordering::Release);
    }

    /// Set the result returned by [`SurfaceRun::journal_wait`].
    pub fn set_journal_wait(&self, wait: Option<super::super::super::JournalWait>) {
        *self
            .state
            .reports
            .journal_wait
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = wait;
    }

    /// Set the result returned by [`SurfaceRun::expired_hold_owners`].
    pub fn set_expired_hold_owners(&self, owners: [Option<api::identity::RequestId>; 2]) {
        *self
            .state
            .reports
            .expired_hold_owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = owners;
    }

    /// Replace the queued log lines used by `stop`'s retirement completion.
    pub fn set_retirement_logs(&self, lines: impl IntoIterator<Item = String>) {
        *self
            .state
            .queues
            .retirement_logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = lines.into_iter().collect();
    }

    /// Set a typed hook failure for the next retirement completion.
    pub fn set_retirement_hook_failure(&self, failure: crate::native::ScriptFailure) {
        *self
            .state
            .reports
            .retirement_hook_failure
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(failure);
    }

    /// Replace the names returned by [`SurfaceRun::ignored_randoms`].
    pub fn set_ignored_randoms(&self, names: Vec<String>) {
        *self
            .state
            .queues
            .ignored_randoms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = names;
    }

    /// Set the optional result returned by [`SurfaceRun::memory_metrics`].
    pub fn set_memory_metrics(&self, metrics: Option<serde_json::Value>) {
        *self
            .state
            .reports
            .memory_metrics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = metrics;
    }

    /// Set the value returned by [`SurfaceRun::memory_progress`].
    pub fn set_memory_progress(&self, progress: serde_json::Value) {
        *self
            .state
            .memory_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = progress;
    }
}
