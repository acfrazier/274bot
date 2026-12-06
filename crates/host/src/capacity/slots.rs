//! Per-slot atomic records: the calm-delay ring, the late ring and the
//! newest game-tick mark. Written only by the slot's own thread.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
#[cfg(feature = "test-support")]
use std::sync::Mutex;

use super::{ServiceClass, WINDOW_MS};

/// Delays of `CALM` or more each slot keeps, for the p95 and the calm
/// timer. Each delay is time the thread spent waiting between its previous
/// service and this one, so the waits of successive services never
/// overlap: all but the oldest of the delays inside a window lie inside it,
/// and at most `WINDOW / CALM + 1` (34) fit. The ring holds every one.
pub(super) const RING: usize = (WINDOW_MS / super::CALM.as_millis() as u64) as usize + 1;
/// Delays of `LATE` or more each slot keeps, apart from `RING`, so no
/// shorter delay ever pushes one out: the newest `MIN_LATE_SERVICES` are
/// all a bot's count needs.
pub(super) const LATES: usize = super::MIN_LATE_SERVICES as usize;
/// Low bits of a packed sample: delay ms (or tick count).
pub(super) const LOW_BITS: u32 = 24;
pub(super) const LOW_MASK: u64 = (1 << LOW_BITS) - 1;

/// One slot's record, written only by its own slot thread.
pub(super) struct SlotCapacity {
    pub(super) class: AtomicU8,
    /// `(at_ms + 1) << 24 | delay_ms` per delay of `CALM` or more; 0 is
    /// empty.
    pub(super) samples: [AtomicU64; RING],
    /// The same, per delay of `LATE` or more.
    pub(super) lates: [AtomicU64; LATES],
    /// `(at_ms + 1) << 24 | ticks mod 2^24` at the newest game tick; 0 none.
    pub(super) tick: AtomicU64,
    /// Every counted service's delay, for live receipts.
    #[cfg(feature = "test-support")]
    pub(super) receipt: Mutex<std::collections::VecDeque<(u64, u64)>>,
}

impl SlotCapacity {
    pub(super) fn new() -> Self {
        Self {
            class: AtomicU8::new(ServiceClass::Parked as u8),
            samples: std::array::from_fn(|_| AtomicU64::new(0)),
            lates: std::array::from_fn(|_| AtomicU64::new(0)),
            tick: AtomicU64::new(0),
            #[cfg(feature = "test-support")]
            receipt: Mutex::default(),
        }
    }

    pub(super) fn class(&self) -> ServiceClass {
        ServiceClass::from_u8(self.class.load(Ordering::Relaxed))
    }

    pub(super) fn clear(&self) {
        for cell in self.samples.iter().chain(&self.lates) {
            cell.store(0, Ordering::Relaxed);
        }
        #[cfg(feature = "test-support")]
        self.receipt
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

pub(super) fn pack(at_ms: u64, low: u64) -> u64 {
    ((at_ms + 1) << LOW_BITS) | low.min(LOW_MASK)
}

pub(super) fn unpack(packed: u64) -> Option<(u64, u64)> {
    (packed != 0).then(|| ((packed >> LOW_BITS) - 1, packed & LOW_MASK))
}
