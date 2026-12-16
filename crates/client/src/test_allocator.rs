//! The unit-test binary's one global allocator. A binary has a single
//! `#[global_allocator]`, so the counters of every allocation gate live here.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

pub(crate) struct Counting;

thread_local! {
    /// Outbound-packet gate (`io::packet`): counts every allocation event,
    /// including zeroed allocations and reallocations.
    pub(crate) static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
    /// Render budget gates (`render::world`): counts plain `alloc` calls.
    pub(crate) static ALLOCATION_CALLS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn bump(counter: &'static std::thread::LocalKey<Cell<Option<usize>>>) {
    let _ = counter.try_with(|count| {
        if let Some(n) = count.get() {
            count.set(Some(n + 1));
        }
    });
}

// SAFETY: Every call is forwarded unchanged to `System`; only thread-local
// event counters are updated while a measurement is active, and they never
// allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump(&COUNT);
        bump(&ALLOCATION_CALLS);
        // SAFETY: The caller supplies a valid layout that is forwarded intact.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump(&COUNT);
        // SAFETY: The caller supplies a valid layout that is forwarded intact.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump(&COUNT);
        // SAFETY: The pointer and original layout are forwarded unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The pointer and original layout are forwarded unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;
