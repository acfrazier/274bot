//! `CappedAllocator` must charge the aligned size the allocator really hands out.

use super::CappedAllocator;
use crate::js_engine::qjs::HeapLatch;
use rquickjs::allocator::Allocator;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn capped(limit: usize) -> (CappedAllocator, Arc<AtomicUsize>, HeapLatch) {
    let used = Arc::new(AtomicUsize::new(0));
    let heap = HeapLatch::new();
    let alloc = CappedAllocator::new(limit, Arc::clone(&used), heap.clone());
    (alloc, used, heap)
}

#[test]
fn alloc_is_refused_when_its_rounded_size_exceeds_the_cap() {
    let (mut alloc, used, heap) = capped(9);
    assert!(alloc.alloc(9).is_null());
    assert!(heap.is_exhausted());
    assert_eq!(used.load(Ordering::Relaxed), 0);
}

#[test]
fn realloc_growth_is_refused_when_its_rounded_size_exceeds_the_cap() {
    let (mut alloc, used, heap) = capped(15);
    let ptr = alloc.alloc(1);
    assert!(!ptr.is_null());
    assert_eq!(used.load(Ordering::Relaxed), 8);
    // SAFETY: `ptr` came from this allocator and is live.
    let grown = unsafe { alloc.realloc(ptr, 9) };
    assert!(grown.is_null());
    assert!(heap.is_exhausted());
    assert!(used.load(Ordering::Relaxed) <= 15);
    // SAFETY: a refused realloc leaves `ptr` allocated.
    unsafe { alloc.dealloc(ptr) };
    assert_eq!(used.load(Ordering::Relaxed), 0);
}

#[test]
fn calloc_and_exact_fit_account_for_the_rounded_size() {
    let (mut alloc, used, heap) = capped(16);
    let ptr = alloc.calloc(1, 9);
    assert!(!ptr.is_null());
    assert_eq!(used.load(Ordering::Relaxed), 16);
    assert!(alloc.alloc(1).is_null());
    assert!(heap.is_exhausted());
    // SAFETY: `ptr` came from this allocator and is live.
    unsafe { alloc.dealloc(ptr) };
    assert_eq!(used.load(Ordering::Relaxed), 0);
}
