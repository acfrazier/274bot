//! Test-only counters for submitted paints and recording-busy drops.

use std::sync::atomic::{AtomicU64, Ordering};

static SUBMITTED_PAINTS: AtomicU64 = AtomicU64::new(0);
static RECORDING_BUSY_DROPS: AtomicU64 = AtomicU64::new(0);

/// Actual submitted window paints, not redraw requests or hook callbacks.
pub fn submitted_paints() -> u64 {
    SUBMITTED_PAINTS.load(Ordering::Acquire)
}

/// Actual recording opportunities refused by the process readback budget.
pub fn recording_busy_drops() -> u64 {
    RECORDING_BUSY_DROPS.load(Ordering::Acquire)
}

pub(super) fn note_recording_busy() {
    let _ = RECORDING_BUSY_DROPS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
        count.checked_add(1)
    });
}

pub(super) fn note_submitted_paint() {
    let _ = SUBMITTED_PAINTS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
        count.checked_add(1)
    });
}
