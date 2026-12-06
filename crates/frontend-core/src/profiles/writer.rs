//! The writer thread's job loop: queue jobs into batches, commit each
//! segment in submission order, and stop when the session closes the queue.

use std::sync::mpsc::Receiver;
use std::sync::mpsc::Sender;
#[cfg(any(test, feature = "test-support"))]
use std::sync::{Mutex, PoisonError};

use host_play::profile_vault::ProfileStore;

use super::commit::commit_segment;
use super::{rename_of, Job, Written};

/// Gather jobs into batches and commit them until the queue closes. Test
/// builds hold `gate` while a batch is gathered and committed, so tests can
/// queue several jobs into one batch.
pub(super) fn run_writer(
    mut store: ProfileStore,
    inbox: Receiver<Job>,
    report: Sender<Written>,
    #[cfg(any(test, feature = "test-support"))] gate: std::sync::Arc<Mutex<()>>,
) {
    while let Ok(first) = inbox.recv() {
        #[cfg(any(test, feature = "test-support"))]
        let _batch = gate.lock().unwrap_or_else(PoisonError::into_inner);
        let mut batch = vec![first];
        batch.extend(inbox.try_iter());
        // Renames commit alone; the jobs between them commit as
        // one write, in submission order.
        let mut start = 0;
        while start < batch.len() {
            let end = next_segment_end(&batch, start);
            if !commit_segment(&mut store, &batch[start..end], &report) {
                return;
            }
            start = end;
        }
    }
}

/// The end of the segment starting at `start`: a rename commits alone,
/// otherwise the jobs up to the next rename (or the batch end).
fn next_segment_end(batch: &[Job], start: usize) -> usize {
    if rename_of(&batch[start]).is_some() {
        return start + 1;
    }
    batch[start..]
        .iter()
        .position(|job| rename_of(job).is_some())
        .map_or(batch.len(), |at| start + at)
}
