//! Split from the monolithic router; see [`super`] for the module docs.
use super::*;

thread_local! {
    // Only the synchronous driver suppresses cooperative suspension. Cursor
    // polls keep one Pending result per bounded work unit.
    pub(crate) static SYNCHRONOUS_WORK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) struct SynchronousWorkGuard(bool);

impl Drop for SynchronousWorkGuard {
    fn drop(&mut self) {
        SYNCHRONOUS_WORK.set(self.0);
    }
}

pub(crate) struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<Self::Output> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            Poll::Pending
        }
    }
}

pub(crate) fn work_unit() -> YieldOnce {
    YieldOnce(SYNCHRONOUS_WORK.get())
}

pub(crate) async fn sift_down_by<T>(
    values: &mut [T],
    mut root: usize,
    end: usize,
    compare: &impl Fn(&T, &T) -> Ordering,
) {
    loop {
        let Some(child) = root.checked_mul(2).and_then(|child| child.checked_add(1)) else {
            return;
        };
        if child >= end {
            return;
        }
        let child = if child + 1 < end && compare(&values[child], &values[child + 1]).is_lt() {
            child + 1
        } else {
            child
        };
        if !compare(&values[root], &values[child]).is_lt() {
            return;
        }
        values.swap(root, child);
        root = child;
    }
}

pub(crate) async fn sort_unstable_by_cooperative<T>(
    values: &mut [T],
    compare: impl Fn(&T, &T) -> Ordering,
) {
    let len = values.len();
    for root in (0..len / 2).rev() {
        sift_down_by(values, root, len, &compare).await;
    }
    for end in (1..len).rev() {
        values.swap(0, end);
        sift_down_by(values, 0, end, &compare).await;
    }
}

pub(crate) async fn dedup_sorted_by_cooperative<T: PartialEq>(values: &mut Vec<T>) {
    let mut kept = 0;
    let mut scanned = 0;
    while scanned < values.len() {
        work_unit().await;
        if kept == 0 || values[kept - 1] != values[scanned] {
            if kept != scanned {
                values.swap(kept, scanned);
            }
            kept += 1;
        }
        scanned += 1;
    }
    while values.len() > kept {
        work_unit().await;
        drop(values.pop());
    }
}

pub(crate) async fn reverse_cooperative<T>(values: &mut [T]) {
    let len = values.len();
    for left in 0..len / 2 {
        work_unit().await;
        values.swap(left, len - left - 1);
    }
}

pub(crate) fn drive_to_completion<F: Future>(future: F) -> F::Output {
    let _synchronous_work = SynchronousWorkGuard(SYNCHRONOUS_WORK.replace(true));
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}
