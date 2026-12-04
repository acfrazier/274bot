//! Passive per-isolate accounting. Snapshot gauges cover queued and decoding
//! buffers, including capacity; no extra channel messages or JS probes.
use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Arc, Mutex,
};
#[cfg(feature = "memory-profile")]
#[derive(Clone, Copy, Default)]
struct EatThresholdCapture {
    calls: u64,
    invalid_calls: u64,
    latest: Option<[f64; 4]>,
}

#[derive(Default)]
pub struct Counters {
    pub bytes: AtomicU64,
    pub capacity: AtomicU64,
    pub peak_capacity: AtomicU64,
    pub heap_live: AtomicU64,
    pub heap_used: AtomicU64,
    pub heap_total: AtomicU64,
    pub heap_samples: AtomicU64,
    pub heap_updated_ms: AtomicU64,
    pub tick_count: AtomicU64,
    pub tick_ns: AtomicU64,
    pub tick_max_ns: AtomicU64,
    #[cfg(feature = "memory-profile")]
    account: Option<Arc<str>>,
    #[cfg(feature = "memory-profile")]
    eat_threshold: Mutex<EatThresholdCapture>,
}
impl Counters {
    pub fn snapshot(&self) -> serde_json::Value {
        let mut snapshot = serde_json::json!({
            "snapshot_inflight_bytes": self.bytes.load(Relaxed),
            "snapshot_inflight_capacity": self.capacity.load(Relaxed),
            "snapshot_peak_capacity": self.peak_capacity.load(Relaxed),
            "v8_live": self.heap_live.load(Relaxed),
            "v8_used_bytes": self.heap_used.load(Relaxed),
            "v8_total_bytes": self.heap_total.load(Relaxed),
            "v8_heap_samples": self.heap_samples.load(Relaxed),
            "v8_updated_ms": self.heap_updated_ms.load(Relaxed),
            "script_tick_count": self.tick_count.load(Relaxed),
            "script_tick_total_ns": self.tick_ns.load(Relaxed),
            "script_tick_max_ns": self.tick_max_ns.load(Relaxed),
        });
        #[cfg(feature = "memory-profile")]
        {
            snapshot["eat_threshold_capture"] = self.eat_threshold_snapshot();
        }
        snapshot
    }
    #[cfg(feature = "memory-profile")]
    fn eat_threshold_snapshot(&self) -> serde_json::Value {
        let capture = *self
            .eat_threshold
            .lock()
            .expect("eat-threshold capture mutex is not poisoned");
        let latest = capture.latest;
        serde_json::json!({
            "calls": capture.calls,
            "invalid_calls": capture.invalid_calls,
            "captured": latest.is_some(),
            "max_hp": latest.map(|values| values[0]),
            "heal": latest.map(|values| values[1]),
            "min_hp": latest.map(|values| values[2]),
            "returned_hp": latest.map(|values| values[3]),
        })
    }

    pub fn tick(&self, elapsed: std::time::Duration) {
        let ns = elapsed.as_nanos().min(u64::MAX as u128) as u64;
        self.tick_ns.fetch_add(ns, Relaxed);
        self.tick_max_ns.fetch_max(ns, Relaxed);
        self.tick_count.fetch_add(1, Relaxed);
    }
}

#[cfg(feature = "memory-profile")]
thread_local! {
    static CURRENT_COUNTERS: std::cell::RefCell<Option<Arc<Counters>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "memory-profile")]
pub struct CurrentCountersScope {
    previous: Option<Arc<Counters>>,
}

#[cfg(feature = "memory-profile")]
impl CurrentCountersScope {
    pub fn enter(counters: Arc<Counters>) -> Self {
        let previous = CURRENT_COUNTERS.with(|current| current.replace(Some(counters)));
        Self { previous }
    }
}

#[cfg(feature = "memory-profile")]
impl Drop for CurrentCountersScope {
    fn drop(&mut self) {
        CURRENT_COUNTERS.with(|current| {
            current.replace(self.previous.take());
        });
    }
}

#[cfg(feature = "memory-profile")]
pub fn capture_eat_threshold(
    max_hp: Option<f64>,
    heal: Option<f64>,
    min_hp: Option<f64>,
    returned_hp: Option<f64>,
) {
    CURRENT_COUNTERS.with(|current| {
        if let Some(counters) = current.borrow().as_ref() {
            counters.capture_eat_threshold(max_hp, heal, min_hp, returned_hp);
        }
    });
}

#[cfg(feature = "memory-profile")]
impl Counters {
    fn capture_eat_threshold(
        &self,
        max_hp: Option<f64>,
        heal: Option<f64>,
        min_hp: Option<f64>,
        returned_hp: Option<f64>,
    ) {
        let mut capture = self
            .eat_threshold
            .lock()
            .expect("eat-threshold capture mutex is not poisoned");
        capture.calls = capture.calls.saturating_add(1);
        let Some((max_hp, heal, min_hp, returned_hp)) = max_hp
            .zip(heal)
            .zip(min_hp)
            .zip(returned_hp)
            .map(|(((a, b), c), d)| (a, b, c, d))
        else {
            capture.invalid_calls = capture.invalid_calls.saturating_add(1);
            return;
        };
        if ![max_hp, heal, min_hp, returned_hp]
            .into_iter()
            .all(f64::is_finite)
        {
            capture.invalid_calls = capture.invalid_calls.saturating_add(1);
            return;
        }
        capture.latest = Some([max_hp, heal, min_hp, returned_hp]);
    }
}
pub struct SnapshotLease {
    counters: Arc<Counters>,
    len: u64,
    capacity: u64,
}
impl SnapshotLease {
    pub fn new(counters: Arc<Counters>, len: usize, capacity: usize) -> Self {
        counters.bytes.fetch_add(len as u64, Relaxed);
        let current = counters.capacity.fetch_add(capacity as u64, Relaxed) + capacity as u64;
        counters.peak_capacity.fetch_max(current, Relaxed);
        Self {
            counters,
            len: len as u64,
            capacity: capacity as u64,
        }
    }
}
impl Drop for SnapshotLease {
    fn drop(&mut self) {
        self.counters.bytes.fetch_sub(self.len, Relaxed);
        self.counters.capacity.fetch_sub(self.capacity, Relaxed);
    }
}
pub struct HeapLifetime(pub Arc<Counters>);
impl Drop for HeapLifetime {
    fn drop(&mut self) {
        self.0.heap_used.store(0, Relaxed);
        self.0.heap_total.store(0, Relaxed);
        self.0.heap_live.store(0, Relaxed);
    }
}

static REGISTRY: std::sync::LazyLock<std::sync::Mutex<Vec<std::sync::Weak<Counters>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));
pub fn registered(account: Option<Arc<str>>) -> Arc<Counters> {
    let counters = Arc::new(Counters {
        account,
        ..Counters::default()
    });
    let mut rows = REGISTRY
        .lock()
        .expect("memory profile registry mutex is not poisoned");
    rows.retain(|r| r.strong_count() > 0);
    rows.push(Arc::downgrade(&counters));
    counters
}
/// Includes detached isolate threads until their real resources are released.
/// Weak registration never keeps an isolate or its counters alive.
pub fn snapshots() -> Vec<serde_json::Value> {
    let mut rows = REGISTRY
        .lock()
        .expect("memory profile registry mutex is not poisoned");
    rows.retain(|r| r.strong_count() > 0);
    rows.iter()
        .filter_map(|r| r.upgrade())
        .map(|r| r.snapshot())
        .collect()
}
/// Return one isolate's capture for the newest live isolate bound to `account`.
///
/// The registry stays weak: detached isolate threads retain their identity and
/// capture through their own `Arc<Counters>`, without process-lifetime leaks.
#[cfg(feature = "memory-profile")]
pub fn eat_threshold_capture(account: &str) -> Option<serde_json::Value> {
    let counters = {
        let mut rows = REGISTRY
            .lock()
            .expect("memory profile registry mutex is not poisoned");
        rows.retain(|r| r.strong_count() > 0);
        rows.iter()
            .rev()
            .filter_map(std::sync::Weak::upgrade)
            .find(|counters| counters.account.as_deref() == Some(account))?
    };
    Some(counters.eat_threshold_snapshot())
}

