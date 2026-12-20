#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
use super::super::capture::CaptureGeometry;
use super::super::readback::ReadbackError;
use std::num::NonZeroUsize;
#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, OnceLock};
#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
use std::time::{Duration, Instant};

/// Default process-wide maximum number of retained-present resources.
pub const RETAINED_PRESENT_CAP: usize = 50;

/// Process-wide bounded count of registered or draining retained textures.
pub struct RetainedPresentBudget {
    live_resources: AtomicUsize,
    cap: OnceLock<NonZeroUsize>,
}

impl RetainedPresentBudget {
    pub(super) fn process() -> &'static Self {
        static PROCESS: LazyLock<RetainedPresentBudget> = LazyLock::new(|| RetainedPresentBudget {
            live_resources: AtomicUsize::new(0),
            cap: OnceLock::new(),
        });
        &PROCESS
    }

    pub(super) fn try_acquire(&'static self) -> Result<RetainedPresentPermit, ReadbackError> {
        let cap = self.cap().get();
        let mut live = self.live_resources.load(Ordering::Relaxed);
        loop {
            if live >= cap {
                return Err(ReadbackError::Limit);
            }
            let next = live.checked_add(1).ok_or(ReadbackError::Limit)?;
            match self.live_resources.compare_exchange_weak(
                live,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    return Ok(RetainedPresentPermit {
                        budget: self,
                        #[cfg(any(
                            feature = "render-diagnostics",
                            feature = "draw-memory-profile"
                        ))]
                        logical_bytes: 0,
                    });
                }
                Err(observed) => live = observed,
            }
        }
    }

    fn cap(&self) -> NonZeroUsize {
        *self.cap.get_or_init(|| {
            NonZeroUsize::new(RETAINED_PRESENT_CAP)
                .expect("retained-present default cap is nonzero")
        })
    }
}

/// Number of retained textures whose registration or held frame has not
/// released the process permit. This includes resources draining after their
/// producer gate is retired.
pub fn process_retained_present_resource_count() -> usize {
    RetainedPresentBudget::process()
        .live_resources
        .load(Ordering::Acquire)
}

#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
#[derive(Default)]
pub(super) struct RetainedPresentCounters {
    logical_bytes: AtomicUsize,
    allocations: AtomicU64,
    copies: AtomicU64,
    copied_bytes: AtomicU64,
    copy_encode_ns: AtomicU64,
    present_submit_ns: AtomicU64,
}

#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
static PRESENT_COUNTERS: LazyLock<RetainedPresentCounters> =
    LazyLock::new(RetainedPresentCounters::default);

/// Measurement-only process counters for actual retained-present resources.
/// Durations measure CPU command encoding and submission, not GPU execution.
#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetainedPresentStats {
    live_resources: usize,
    logical_bytes: usize,
    allocations: u64,
    copies: u64,
    copied_bytes: u64,
    copy_encode_time: Duration,
    present_submit_time: Duration,
}

#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
impl RetainedPresentStats {
    pub const fn live_resources(self) -> usize {
        self.live_resources
    }

    pub const fn logical_bytes(self) -> usize {
        self.logical_bytes
    }

    pub const fn allocations(self) -> u64 {
        self.allocations
    }

    pub const fn copies(self) -> u64 {
        self.copies
    }

    pub const fn copied_bytes(self) -> u64 {
        self.copied_bytes
    }

    pub const fn copy_encode_time(self) -> Duration {
        self.copy_encode_time
    }

    pub const fn present_submit_time(self) -> Duration {
        self.present_submit_time
    }
}

/// Read cumulative allocation/copy totals and current live resource totals.
/// Concurrent changes can appear between fields; phase-boundary memory
/// receipts must quiesce their producers before comparing live totals.
#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
pub fn retained_present_stats() -> RetainedPresentStats {
    RetainedPresentStats {
        live_resources: process_retained_present_resource_count(),
        logical_bytes: PRESENT_COUNTERS.logical_bytes.load(Ordering::Acquire),
        allocations: PRESENT_COUNTERS.allocations.load(Ordering::Acquire),
        copies: PRESENT_COUNTERS.copies.load(Ordering::Acquire),
        copied_bytes: PRESENT_COUNTERS.copied_bytes.load(Ordering::Acquire),
        copy_encode_time: Duration::from_nanos(
            PRESENT_COUNTERS.copy_encode_ns.load(Ordering::Acquire),
        ),
        present_submit_time: Duration::from_nanos(
            PRESENT_COUNTERS.present_submit_ns.load(Ordering::Acquire),
        ),
    }
}

#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
fn elapsed_ns(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
pub(super) fn record_copy_encode(started: Instant, geometry: CaptureGeometry) {
    PRESENT_COUNTERS
        .copy_encode_ns
        .fetch_add(elapsed_ns(started), Ordering::Relaxed);
    PRESENT_COUNTERS.copies.fetch_add(1, Ordering::Relaxed);
    let bytes = geometry
        .checked_layout()
        .expect("retained present geometry was checked before allocation")
        .0;
    PRESENT_COUNTERS
        .copied_bytes
        .fetch_add(bytes as u64, Ordering::Relaxed);
}

pub(super) fn submit_present_encoder(queue: &wgpu::Queue, encoder: wgpu::CommandEncoder) {
    #[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
    let submit_started = Instant::now();
    queue.submit([encoder.finish()]);
    #[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
    PRESENT_COUNTERS
        .present_submit_ns
        .fetch_add(elapsed_ns(submit_started), Ordering::Relaxed);
}

/// Configure the sole process retained-present cap before the first consumer
/// registration. A second configuration is rejected, including an identical
/// one, so tests cannot silently replace process state.
pub fn configure_retained_present_budget(cap: NonZeroUsize) -> Result<(), ReadbackError> {
    RetainedPresentBudget::process()
        .cap
        .set(cap)
        .map_err(|_| ReadbackError::Limit)
}

pub(super) struct RetainedPresentPermit {
    budget: &'static RetainedPresentBudget,
    #[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
    logical_bytes: usize,
}

#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
impl RetainedPresentPermit {
    pub(super) fn record_allocation(mut self, bytes: usize) -> Self {
        self.logical_bytes = bytes;
        PRESENT_COUNTERS
            .logical_bytes
            .fetch_add(bytes, Ordering::AcqRel);
        PRESENT_COUNTERS.allocations.fetch_add(1, Ordering::Relaxed);
        self
    }
}

impl Drop for RetainedPresentPermit {
    fn drop(&mut self) {
        #[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
        PRESENT_COUNTERS
            .logical_bytes
            .fetch_sub(self.logical_bytes, Ordering::AcqRel);
        self.budget.live_resources.fetch_sub(1, Ordering::AcqRel);
    }
}
