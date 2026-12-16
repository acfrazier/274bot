//! The workspace's counting global allocator, shared by every allocation
//! test.
//!
//! Each test binary installs it with `#[global_allocator]`:
//!
//! ```ignore
//! use api::test_support::CountingAllocator;
//!
//! #[global_allocator]
//! static ALLOCATOR: CountingAllocator = CountingAllocator;
//! ```
//!
//! Every allocation forwards to [`std::alloc::System`]. The counters record
//! requested bytes, live bytes, allocation events, a live-byte high-water
//! mark, the largest single allocation, and an optional exempt block size.
//! Allocation events and bytes are also kept per thread, so a measurement
//! reads only what its own thread did while other test threads cannot
//! disturb it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

thread_local! {
    /// Allocation and reallocation events on this thread only.
    static EVENTS: Cell<usize> = const { Cell::new(0) };
    /// Requested bytes on this thread only.
    static BYTES: Cell<usize> = const { Cell::new(0) };
    /// Live bytes on this thread only.
    static LIVE_THREAD: Cell<isize> = const { Cell::new(0) };
    /// Size of the most recent allocation on this thread.
    static LAST_SIZE: Cell<usize> = const { Cell::new(0) };
    /// Block size exempt from [`CountingAllocator::events`].
    static EXEMPT_SIZE: Cell<usize> = const { Cell::new(0) };
    /// Exempt allocations recorded on this thread.
    static EXEMPT_EVENTS: Cell<usize> = const { Cell::new(0) };
}

/// Live bytes over every thread.
static LIVE: AtomicIsize = AtomicIsize::new(0);
/// High-water live bytes over every thread.
static PEAK: AtomicIsize = AtomicIsize::new(0);
/// Largest single allocation since the last reset.
static MAX_SINGLE: AtomicUsize = AtomicUsize::new(0);
/// Allocation events over every thread.
static ALL_EVENTS: AtomicUsize = AtomicUsize::new(0);

/// The counting allocator. Install it in a test binary with
/// `#[global_allocator]`; the [`CountingAllocator`] functions read the
/// counters it records.
pub struct CountingAllocator;

impl CountingAllocator {
    /// Allocation and reallocation events on the calling thread.
    #[inline]
    pub fn events() -> usize {
        EVENTS.with(Cell::get)
    }

    /// Requested bytes on the calling thread.
    #[inline]
    pub fn bytes() -> usize {
        BYTES.with(Cell::get)
    }

    /// Live bytes over every thread.
    #[inline]
    pub fn live() -> isize {
        LIVE.load(Ordering::Relaxed)
    }

    /// Live bytes on the calling thread only, so other test threads cannot
    /// disturb the balance.
    #[inline]
    pub fn live_thread() -> isize {
        LIVE_THREAD.with(Cell::get)
    }

    /// High-water live bytes over every thread.
    #[inline]
    pub fn peak() -> isize {
        PEAK.load(Ordering::Relaxed)
    }

    /// Largest single allocation since the last
    /// [`CountingAllocator::reset_max_single`].
    #[inline]
    pub fn max_single() -> usize {
        MAX_SINGLE.load(Ordering::Relaxed)
    }

    /// Allocation events over every thread.
    #[inline]
    pub fn all_events() -> usize {
        ALL_EVENTS.load(Ordering::Relaxed)
    }

    /// Reset the peak to the current live bytes.
    pub fn reset_peak() {
        PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    /// Reset the largest-single-allocation record.
    pub fn reset_max_single() {
        MAX_SINGLE.store(0, Ordering::Relaxed);
    }

    /// Route allocations of exactly `size` bytes into
    /// [`CountingAllocator::exempt_events`] instead of
    /// [`CountingAllocator::events`].
    pub fn set_exempt_size(size: usize) {
        EXEMPT_SIZE.with(|slot| slot.set(size));
    }

    /// Exempt allocations recorded on the calling thread.
    pub fn exempt_events() -> usize {
        EXEMPT_EVENTS.with(Cell::get)
    }

    /// Size of the most recent allocation on the calling thread.
    pub fn last_size() -> usize {
        LAST_SIZE.with(Cell::get)
    }

    #[inline]
    fn note(size: usize) {
        let _ = LAST_SIZE.try_with(|last| last.set(size));
        let _ = BYTES.try_with(|total| total.set(total.get() + size));
        ALL_EVENTS.fetch_add(1, Ordering::Relaxed);
        let exempt = EXEMPT_SIZE.try_with(Cell::get).unwrap_or(0);
        if size == exempt {
            let _ = EXEMPT_EVENTS.try_with(|events| events.set(events.get() + 1));
        } else {
            let _ = EVENTS.try_with(|events| events.set(events.get() + 1));
        }
    }

    #[inline]
    fn grow(size: usize) {
        LIVE.fetch_add(size as isize, Ordering::Relaxed);
        PEAK.fetch_max(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
        let _ = LIVE_THREAD.try_with(|live| live.set(live.get() + size as isize));
    }

    #[inline]
    fn shrink(size: usize) {
        LIVE.fetch_sub(size as isize, Ordering::Relaxed);
        let _ = LIVE_THREAD.try_with(|live| live.set(live.get() - size as isize));
    }

    #[inline]
    fn peak_single(size: usize) {
        let mut peak = MAX_SINGLE.load(Ordering::Relaxed);
        while size > peak {
            match MAX_SINGLE.compare_exchange_weak(peak, size, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(observed) => peak = observed,
            }
        }
    }
}

// SAFETY: every method forwards its arguments unchanged to `System`, which
// upholds the `GlobalAlloc` contract; the counters only touch thread-local
// cells and plain atomics, so no callback re-enters the allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::note(layout.size());
        Self::grow(layout.size());
        Self::peak_single(layout.size());
        // SAFETY: `layout` is the caller's live request, forwarded unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Self::note(layout.size());
        Self::grow(layout.size());
        Self::peak_single(layout.size());
        // SAFETY: `layout` is the caller's live request, forwarded unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        Self::note(new_size);
        Self::grow(new_size);
        Self::shrink(layout.size());
        Self::peak_single(new_size);
        // SAFETY: `ptr` and `layout` come from a prior allocation of ours.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        Self::shrink(layout.size());
        // SAFETY: `ptr` and `layout` come from a prior allocation of ours.
        unsafe { System.dealloc(ptr, layout) }
    }
}

/// Allocation events and bytes on the calling thread since the last call to
/// [`Allocs::now`], as the TUI frame-budget tests read them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allocs {
    /// Allocation and reallocation events.
    pub events: u64,
    /// Requested bytes.
    pub bytes: u64,
}

impl Allocs {
    /// The counters at this instant.
    pub fn now() -> Self {
        Self {
            events: CountingAllocator::events() as u64,
            bytes: CountingAllocator::bytes() as u64,
        }
    }

    /// What the calling thread allocated since `self`.
    pub fn since(self) -> Self {
        let now = Self::now();
        Self {
            events: now.events - self.events,
            bytes: now.bytes - self.bytes,
        }
    }
}
