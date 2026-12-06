//! Picker nav-statics locking: the test lock order, the RAII guards and the
//! `lock_data`/`lock_nav_statics` entry points every picker nav mutex goes through.

use std::sync::Mutex;

// Test lock order, outermost first. Taking an earlier lock while this thread
// holds a later one panics in tests instead of deadlocking another test:
//   1. `crate::IMGUI_CTX_TEST_GUARD` (`test_support::imgui_context_guard`)
//   2. `FLAGS_TEST_LOCK` (`lock_nav_statics`; reentrant)
//   3. the picker nav data mutexes (`PACK`, `FLAGS`, `BOUND_NAV_FLAGS`,
//      `REACH`, `REACH_BINDING`, `FLOOD_CACHE`, `FLOOD_REPORT`, `ROUTE_TILES`),
//      always taken through `lock_data`.
// A holder of a data mutex that goes on to call a nav-locking API must take
// `lock_nav_statics` first (see `lock_route_path`). Production keeps only the
// data mutexes; the nav lock and the order checks compile away.

/// Serialize tests (and cfg(test) mutators) touching process-static picker nav state.
/// Reentrant, so tests may hold it across ensure/drop while the APIs also lock it.
#[cfg(test)]
pub(crate) static FLAGS_TEST_LOCK: parking_lot::ReentrantMutex<()> =
    parking_lot::ReentrantMutex::new(());

#[cfg(test)]
thread_local! {
    /// Picker nav data guards this thread currently holds.
    static HELD_DATA_GUARDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// RAII guard for the process-global nav-statics lock (tests only).
pub(crate) struct NavStaticsGuard {
    #[cfg(test)]
    _guard: parking_lot::ReentrantMutexGuard<'static, ()>,
}

/// Take the nav-statics lock; no-op outside tests. Panics if this thread holds a
/// picker data mutex without the nav lock, since that inversion deadlocks.
#[cfg(test)]
pub(crate) fn lock_nav_statics() -> NavStaticsGuard {
    assert!(
        FLAGS_TEST_LOCK.is_owned_by_current_thread() || HELD_DATA_GUARDS.with(|n| n.get()) == 0,
        "lock order: lock_nav_statics taken while holding a picker nav data mutex"
    );
    NavStaticsGuard {
        _guard: FLAGS_TEST_LOCK.lock(),
    }
}

#[cfg(not(test))]
#[inline]
pub(crate) fn lock_nav_statics() -> NavStaticsGuard {
    NavStaticsGuard {}
}

/// A held picker nav data mutex; tests count it per thread for the lock order check.
#[cfg(test)]
pub(crate) struct DataGuard<'a, T>(std::sync::MutexGuard<'a, T>);

#[cfg(not(test))]
pub(crate) type DataGuard<'a, T> = std::sync::MutexGuard<'a, T>;

#[cfg(test)]
impl<T> std::ops::Deref for DataGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

#[cfg(test)]
impl<T> std::ops::DerefMut for DataGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

#[cfg(test)]
impl<T> Drop for DataGuard<'_, T> {
    fn drop(&mut self) {
        HELD_DATA_GUARDS.with(|n| n.set(n.get() - 1));
    }
}

/// Lock one picker nav data mutex (lock order level 3).
#[cfg(test)]
pub(crate) fn lock_data<T>(mutex: &Mutex<T>) -> DataGuard<'_, T> {
    let guard = mutex.lock().expect("mutex lock is never poisoned");
    HELD_DATA_GUARDS.with(|n| n.set(n.get() + 1));
    DataGuard(guard)
}

#[cfg(not(test))]
#[inline]
pub(crate) fn lock_data<T>(mutex: &Mutex<T>) -> DataGuard<'_, T> {
    mutex.lock().expect("mutex lock is never poisoned")
}
