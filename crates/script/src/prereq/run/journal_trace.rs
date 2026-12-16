//! Bounded journal-owner attempt receipts for live proof. Without test hooks the trace records nothing.
use std::sync::Arc;

#[cfg(feature = "test-hooks")]
const JOURNAL_TRACE_ATTEMPTS: usize = super::JOURNAL_TIMEOUT_RETRIES as usize + 1;

#[cfg(feature = "test-hooks")]
#[derive(Default)]
struct JournalAttemptTrace {
    started_tick: u64,
    terminal_tick: Option<u64>,
    failure: Option<Arc<str>>,
}

#[cfg(feature = "test-hooks")]
fn journal_attempt_receipt(
    index: usize,
    attempt: &Option<JournalAttemptTrace>,
) -> Option<(u8, u64, Option<u64>, Option<&str>)> {
    let attempt = attempt.as_ref()?;
    Some((
        index as u8 + 1,
        attempt.started_tick,
        attempt.terminal_tick,
        attempt.failure.as_deref(),
    ))
}

#[derive(Default)]
pub(super) struct JournalTrace {
    #[cfg(feature = "test-hooks")]
    attempts: [Option<JournalAttemptTrace>; JOURNAL_TRACE_ATTEMPTS],
    #[cfg(feature = "test-hooks")]
    attempts_len: usize,
}

impl JournalTrace {
    #[cfg(feature = "test-hooks")]
    pub(super) fn receipts(
        &self,
    ) -> impl Iterator<Item = (u8, u64, Option<u64>, Option<&str>)> + '_ {
        self.attempts
            .iter()
            .take(self.attempts_len)
            .enumerate()
            .filter_map(|(index, attempt)| journal_attempt_receipt(index, attempt))
    }

    #[cfg(feature = "test-hooks")]
    pub(super) fn started(&mut self, tick: u64) {
        let index = self.attempts_len;
        assert!(
            index < self.attempts.len(),
            "journal retry bound exceeds trace capacity"
        );
        self.attempts[index] = Some(JournalAttemptTrace {
            started_tick: tick,
            ..JournalAttemptTrace::default()
        });
        self.attempts_len += 1;
    }

    #[cfg(not(feature = "test-hooks"))]
    pub(super) fn started(&mut self, _tick: u64) {}

    #[cfg(feature = "test-hooks")]
    pub(super) fn succeeded(&mut self, tick: u64) {
        self.finish(tick, None);
    }

    #[cfg(not(feature = "test-hooks"))]
    pub(super) fn succeeded(&mut self, _tick: u64) {}

    #[cfg(feature = "test-hooks")]
    pub(super) fn failed(&mut self, tick: u64, failure: impl FnOnce() -> Arc<str>) {
        self.finish(tick, Some(failure()));
    }

    #[cfg(not(feature = "test-hooks"))]
    pub(super) fn failed(&mut self, _tick: u64, _failure: impl FnOnce() -> Arc<str>) {}

    #[cfg(feature = "test-hooks")]
    fn finish(&mut self, tick: u64, failure: Option<Arc<str>>) {
        let attempt = self
            .attempts
            .get_mut(
                self.attempts_len
                    .checked_sub(1)
                    .expect("journal attempt started"),
            )
            .and_then(Option::as_mut)
            .expect("journal attempt trace exists");
        attempt.terminal_tick = Some(tick);
        attempt.failure = failure;
    }
}
