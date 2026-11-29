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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thread_ownership_survives_handle_release_without_registry_retention() {
        let counters = registered(Some(Arc::from("thread_ownership")));
        let weak = Arc::downgrade(&counters);
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _owner = counters;
            rx.recv().unwrap();
        });
        assert!(weak.upgrade().is_some());
        tx.send(()).unwrap();
        thread.join().unwrap();
        assert!(weak.upgrade().is_none());
    }
    #[test]
    fn runtime_teardown_clears_heap_gauges() {
        let c = Arc::new(Counters::default());
        c.heap_live.store(1, Relaxed);
        c.heap_used.store(12, Relaxed);
        c.heap_total.store(16, Relaxed);
        drop(HeapLifetime(c.clone()));
        assert_eq!(c.heap_live.load(Relaxed), 0);
        assert_eq!(c.heap_used.load(Relaxed), 0);
        assert_eq!(c.heap_total.load(Relaxed), 0);
    }
    #[test]
    fn snapshot_lifetime_counts_capacity_and_releases_on_channel_drop() {
        let c = Arc::new(Counters::default());
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(SnapshotLease::new(c.clone(), 3, 16)).unwrap();
        tx.send(SnapshotLease::new(c.clone(), 5, 32)).unwrap();
        assert_eq!(c.bytes.load(Relaxed), 8);
        assert_eq!(c.capacity.load(Relaxed), 48);
        let consumed = rx.recv().unwrap();
        assert_eq!(c.capacity.load(Relaxed), 48);
        drop(consumed);
        assert_eq!(c.capacity.load(Relaxed), 32);
        drop(rx);
        assert_eq!(c.capacity.load(Relaxed), 0);
        assert!(tx.send(SnapshotLease::new(c.clone(), 1, 8)).is_err());
        assert_eq!(c.bytes.load(Relaxed), 0);
        assert_eq!(c.capacity.load(Relaxed), 0);
    }

    #[cfg(feature = "memory-profile")]
    #[test]
    fn work_oracle_eat_threshold_capture_is_isolate_scoped() {
        let counters = Arc::new(Counters::default());
        {
            let _current = CurrentCountersScope::enter(Arc::clone(&counters));
            capture_eat_threshold(Some(100.0), Some(10.0), Some(20.0), Some(90.0));
            capture_eat_threshold(Some(80.0), Some(12.0), Some(18.0), Some(68.0));
        }
        let capture = &counters.snapshot()["eat_threshold_capture"];
        assert_eq!(capture["calls"], 2);
        assert_eq!(capture["captured"], true);
        assert_eq!(capture["max_hp"], 80.0);
        assert_eq!(capture["heal"], 12.0);
        assert_eq!(capture["min_hp"], 18.0);
        assert_eq!(capture["returned_hp"], 68.0);
    }

    #[cfg(feature = "memory-profile")]
    #[test]
    fn work_oracle_eat_threshold_capture_fails_closed_for_non_numbers() {
        let counters = Arc::new(Counters::default());
        {
            let _current = CurrentCountersScope::enter(Arc::clone(&counters));
            capture_eat_threshold(Some(100.0), None, Some(20.0), Some(90.0));
        }
        let capture = &counters.snapshot()["eat_threshold_capture"];
        assert_eq!(capture["calls"], 1);
        assert_eq!(capture["captured"], false);
        assert!(capture["heal"].is_null());
    }

    #[cfg(feature = "memory-profile")]
    #[test]
    fn work_oracle_eat_threshold_capture_keeps_valid_calls_after_frozen_null_call() {
        let counters = Arc::new(Counters::default());
        {
            let _current = CurrentCountersScope::enter(Arc::clone(&counters));
            capture_eat_threshold(Some(100.0), Some(10.0), Some(20.0), Some(90.0));
            capture_eat_threshold(Some(0.0), Some(7.0), None, None);
            capture_eat_threshold(Some(0.0), Some(7.0), Some(5.0), Some(5.0));
        }
        let capture = &counters.snapshot()["eat_threshold_capture"];
        assert_eq!(capture["calls"], 3);
        assert_eq!(capture["invalid_calls"], 1);
        assert_eq!(capture["captured"], true);
        assert_eq!(capture["max_hp"], 0.0);
        assert_eq!(capture["heal"], 7.0);
        assert_eq!(capture["min_hp"], 5.0);
        assert_eq!(capture["returned_hp"], 5.0);
    }

    #[cfg(feature = "memory-profile")]
    #[test]
    fn work_oracle_eat_threshold_capture_snapshots_are_coherent_during_concurrent_calls() {
        let counters = Arc::new(Counters::default());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let writers = [(100.0, 10.0, 20.0, 90.0), (200.0, 30.0, 40.0, 130.0)].map(|values| {
            let counters = Arc::clone(&counters);
            let stop = Arc::clone(&stop);
            let started_tx = started_tx.clone();
            std::thread::spawn(move || {
                let _current = CurrentCountersScope::enter(counters);
                capture_eat_threshold(
                    Some(values.0),
                    Some(values.1),
                    Some(values.2),
                    Some(values.3),
                );
                started_tx.send(()).unwrap();
                while !stop.load(Relaxed) {
                    capture_eat_threshold(
                        Some(values.0),
                        Some(values.1),
                        Some(values.2),
                        Some(values.3),
                    );
                }
            })
        });
        drop(started_tx);
        started_rx.recv().unwrap();
        started_rx.recv().unwrap();
        for _ in 0..4096 {
            let capture = &counters.snapshot()["eat_threshold_capture"];
            let tuple = [
                capture["max_hp"].as_f64().unwrap(),
                capture["heal"].as_f64().unwrap(),
                capture["min_hp"].as_f64().unwrap(),
                capture["returned_hp"].as_f64().unwrap(),
            ];
            assert!(tuple == [100.0, 10.0, 20.0, 90.0] || tuple == [200.0, 30.0, 40.0, 130.0]);
        }
        stop.store(true, Relaxed);
        for writer in writers {
            writer.join().unwrap();
        }
    }

    #[cfg(feature = "memory-profile")]
    #[test]
    fn eat_threshold_capture_isolated_by_account() {
        let alice = registered(Some(Arc::from("capture_alice")));
        let bob = registered(Some(Arc::from("capture_bob")));
        {
            let _current = CurrentCountersScope::enter(Arc::clone(&alice));
            capture_eat_threshold(Some(100.0), Some(10.0), Some(20.0), Some(90.0));
        }
        {
            let _current = CurrentCountersScope::enter(Arc::clone(&bob));
            capture_eat_threshold(Some(200.0), Some(30.0), Some(40.0), Some(130.0));
        }
        assert_eq!(
            eat_threshold_capture("capture_alice"),
            Some(serde_json::json!({
                "calls": 1,
                "invalid_calls": 0,
                "captured": true,
                "max_hp": 100.0,
                "heal": 10.0,
                "min_hp": 20.0,
                "returned_hp": 90.0,
            }))
        );
        assert_eq!(
            eat_threshold_capture("capture_bob"),
            Some(serde_json::json!({
                "calls": 1,
                "invalid_calls": 0,
                "captured": true,
                "max_hp": 200.0,
                "heal": 30.0,
                "min_hp": 40.0,
                "returned_hp": 130.0,
            }))
        );
        assert_eq!(eat_threshold_capture("capture_unknown"), None);
    }

    #[cfg(feature = "memory-profile")]
    #[test]
    fn detached_isolate_keeps_its_account_capture_owned() {
        let counters = registered(Some(Arc::from("capture_detached")));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _current = CurrentCountersScope::enter(counters);
            capture_eat_threshold(Some(80.0), Some(12.0), Some(18.0), Some(68.0));
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();
        assert_eq!(
            eat_threshold_capture("capture_detached").unwrap()["returned_hp"],
            68.0
        );
        release_tx.send(()).unwrap();
        thread.join().unwrap();
        assert_eq!(eat_threshold_capture("capture_detached"), None);
    }

    #[cfg(feature = "memory-profile")]
    #[test]
    fn work_oracle_capture_without_profile_scope_is_a_noop() {
        let counters = Arc::new(Counters::default());
        capture_eat_threshold(Some(100.0), Some(10.0), Some(20.0), Some(90.0));
        assert_eq!(counters.snapshot()["eat_threshold_capture"]["calls"], 0);
    }
}
