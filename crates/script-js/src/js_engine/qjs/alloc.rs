//! Hard-capped QuickJS-ng allocator wrapping `rquickjs::allocator::RustAllocator`.
//!
//! Enforces `limit_bytes` deterministically at allocation time and trips
//! [`HeapLatch`] immediately on breach — avoiding QuickJS's fallback `JS_NULL`
//! exception ambiguity when OOM prevents allocating an `InternalError`.

use super::HeapLatch;
use rquickjs::allocator::{Allocator, RustAllocator};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const ALLOC_ALIGN: usize = std::mem::align_of::<u64>();

pub(super) struct CappedAllocator {
    limit_bytes: usize,
    used_bytes: Arc<AtomicUsize>,
    heap: HeapLatch,
}

impl CappedAllocator {
    pub(super) fn new(limit_bytes: usize, used_bytes: Arc<AtomicUsize>, heap: HeapLatch) -> Self {
        Self {
            limit_bytes,
            used_bytes,
            heap,
        }
    }

    fn try_reserve(&self, bytes: usize) -> bool {
        if self.limit_bytes == 0 {
            self.used_bytes.fetch_add(bytes, Ordering::Relaxed);
            return true;
        }
        let mut cur = self.used_bytes.load(Ordering::Relaxed);
        loop {
            let Some(next) = cur.checked_add(bytes) else {
                self.heap.trip();
                return false;
            };
            if next > self.limit_bytes {
                self.heap.trip();
                return false;
            }
            match self.used_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    fn release(&self, bytes: usize) {
        self.used_bytes.fetch_sub(bytes, Ordering::Relaxed);
    }

    fn rounded(&self, size: usize) -> Option<usize> {
        let rounded = size
            .checked_add(ALLOC_ALIGN - 1)
            .map(|s| s & !(ALLOC_ALIGN - 1));
        if rounded.is_none() {
            self.heap.trip();
        }
        rounded
    }
}

// SAFETY: Delegates actual allocation layout/header management to
// `rquickjs::allocator::RustAllocator`, handles null/zero `realloc` edges
// safely, and tracks usable bytes strictly matching `RustAllocator::usable_size`.
unsafe impl Allocator for CappedAllocator {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        let Some(reserved) = self.rounded(size) else {
            return ptr::null_mut();
        };
        if !self.try_reserve(reserved) {
            return ptr::null_mut();
        }
        let ptr = RustAllocator.alloc(size);
        if ptr.is_null() {
            self.release(reserved);
            self.heap.trip();
            return ptr::null_mut();
        }
        // SAFETY: `ptr` is non-null and was just returned by `RustAllocator::alloc`.
        let usable = unsafe { RustAllocator::usable_size(ptr) };
        if usable > reserved {
            self.used_bytes
                .fetch_add(usable - reserved, Ordering::Relaxed);
        } else if reserved > usable {
            self.release(reserved - usable);
        }
        ptr
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        let Some(total) = count.checked_mul(size) else {
            self.heap.trip();
            return ptr::null_mut();
        };
        if total == 0 {
            return ptr::null_mut();
        }
        let Some(reserved) = self.rounded(total) else {
            return ptr::null_mut();
        };
        if !self.try_reserve(reserved) {
            return ptr::null_mut();
        }
        let ptr = RustAllocator.calloc(count, size);
        if ptr.is_null() {
            self.release(reserved);
            self.heap.trip();
            return ptr::null_mut();
        }
        // SAFETY: `ptr` is non-null and was just returned by `RustAllocator::calloc`.
        let usable = unsafe { RustAllocator::usable_size(ptr) };
        if usable > reserved {
            self.used_bytes
                .fetch_add(usable - reserved, Ordering::Relaxed);
        } else if reserved > usable {
            self.release(reserved - usable);
        }
        ptr
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        // SAFETY: Caller guarantees `ptr` came from this allocator instance.
        let usable = unsafe { RustAllocator::usable_size(ptr) };
        // SAFETY: Same precondition as above.
        unsafe { RustAllocator.dealloc(ptr) };
        self.release(usable);
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        if ptr.is_null() {
            return self.alloc(new_size);
        }
        if new_size == 0 {
            // SAFETY: Caller guarantees `ptr` came from this allocator instance.
            unsafe { self.dealloc(ptr) };
            return ptr::null_mut();
        }
        // SAFETY: Caller guarantees `ptr` came from this allocator instance.
        let old_usable = unsafe { RustAllocator::usable_size(ptr) };
        let Some(new_reserved) = self.rounded(new_size) else {
            return ptr::null_mut();
        };
        let delta = new_reserved.saturating_sub(old_usable);
        if delta > 0 && !self.try_reserve(delta) {
            return ptr::null_mut();
        }
        // SAFETY: Caller guarantees `ptr` came from this allocator instance.
        let next = unsafe { RustAllocator.realloc(ptr, new_size) };
        if next.is_null() {
            if delta > 0 {
                self.release(delta);
            }
            self.heap.trip();
            return ptr::null_mut();
        }
        // SAFETY: `next` is non-null and was just returned by `RustAllocator::realloc`.
        let new_usable = unsafe { RustAllocator::usable_size(next) };
        let accounted = old_usable + delta;
        if new_usable > accounted {
            self.used_bytes
                .fetch_add(new_usable - accounted, Ordering::Relaxed);
        } else if accounted > new_usable {
            self.release(accounted - new_usable);
        }
        next
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        // SAFETY: Caller guarantees `ptr` came from `RustAllocator`.
        unsafe { RustAllocator::usable_size(ptr) }
    }
}

#[cfg(test)]
mod alloc_tests;
