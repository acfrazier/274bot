//! Workspace-scoped GPU scene-submission accounting and the process pump
//! counters.

use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::sync::Mutex;
use std::time::Duration;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::time::Instant;

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use super::wake::lock;
/// A snapshot of the process's GPU scene-workspace counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkspaceStats {
    leased: u64,
    waited: u64,
    wait_ns: u64,
    max_wait_ns: u64,
    unleased: u64,
    pub(in crate::render_head) faults: crate::render::RenderFaultStats,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    busy: u64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pump_calls: u64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    max_pump_interval_ns: u64,
}

impl WorkspaceStats {
    /// Incidents reported by the process render service, acknowledged or not.
    pub const fn faults(&self) -> crate::render::RenderFaultStats {
        self.faults
    }

    /// The busy counter's current value.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub const fn busy(&self) -> u64 {
        self.busy
    }

    /// Process-lifetime count of calls to the central render pump.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub const fn pump_calls(self) -> u64 {
        self.pump_calls
    }

    /// Longest process-lifetime interval between central render pump entries.
    /// Measured with actual monotonic time, independently of caller time.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub const fn max_pump_interval(self) -> Duration {
        Duration::from_nanos(self.max_pump_interval_ns)
    }

    /// Scene submissions that ran under a frame lease.
    pub const fn leased(self) -> u64 {
        self.leased
    }

    /// Of the leased submissions, those that found the workspace held and
    /// waited for their own grant.
    pub const fn waited(self) -> u64 {
        self.waited
    }

    /// Total time leased submissions spent waiting for their grant.
    pub const fn wait(self) -> Duration {
        Duration::from_nanos(self.wait_ns)
    }

    /// The longest single wait for a grant.
    pub const fn max_wait(self) -> Duration {
        Duration::from_nanos(self.max_wait_ns)
    }

    /// Submissions that ran under the client's lock alone because their head
    /// had no grant (retired under the frame).
    pub const fn unleased(self) -> u64 {
        self.unleased
    }
}

#[derive(Default)]
pub(in crate::render_head) struct WorkspaceCounters {
    leased: AtomicU64,
    waited: AtomicU64,
    wait_ns: AtomicU64,
    max_wait_ns: AtomicU64,
    unleased: AtomicU64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub(in crate::render_head) busy: AtomicU64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pump_calls: AtomicU64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    last_pump_at: Mutex<Option<Instant>>,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    max_pump_interval_ns: AtomicU64,
}

impl WorkspaceCounters {
    /// Record one leased scene submission, with the wait it endured when the
    /// workspace was already held.
    pub(in crate::render_head) fn leased(&self, wait: Option<Duration>) {
        self.leased.fetch_add(1, Ordering::Relaxed);
        if let Some(wait) = wait {
            let nanos = u64::try_from(wait.as_nanos()).unwrap_or(u64::MAX);
            self.waited.fetch_add(1, Ordering::Relaxed);
            self.wait_ns.fetch_add(nanos, Ordering::Relaxed);
            self.max_wait_ns.fetch_max(nanos, Ordering::Relaxed);
        }
    }

    /// Record one entry into the central render pump.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub(in crate::render_head) fn record_pump(&self, entered_at: Instant) {
        self.pump_calls.fetch_add(1, Ordering::Relaxed);
        let previous = lock(&self.last_pump_at).replace(entered_at);
        if let Some(previous) = previous {
            let nanos = u64::try_from(entered_at.saturating_duration_since(previous).as_nanos())
                .unwrap_or(u64::MAX);
            self.max_pump_interval_ns
                .fetch_max(nanos, Ordering::Relaxed);
        }
    }

    /// Read every counter as one snapshot.
    pub(in crate::render_head) fn stats(&self) -> WorkspaceStats {
        WorkspaceStats {
            leased: self.leased.load(Ordering::Relaxed),
            waited: self.waited.load(Ordering::Relaxed),
            wait_ns: self.wait_ns.load(Ordering::Relaxed),
            max_wait_ns: self.max_wait_ns.load(Ordering::Relaxed),
            unleased: self.unleased.load(Ordering::Relaxed),
            faults: crate::render::RenderFaultStats::default(),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            busy: self.busy.load(Ordering::Relaxed),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            pump_calls: self.pump_calls.load(Ordering::Relaxed),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            max_pump_interval_ns: self.max_pump_interval_ns.load(Ordering::Relaxed),
        }
    }
}
