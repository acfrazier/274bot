//! Host capacity: whether this machine gives the bots CPU time when they
//! need it.
//!
//! Each slot thread owns one [`slots::SlotCapacity`] (atomics only), registered
//! once when the thread binds and unregistered when it unbinds. The frame
//! path writes only that slot's atomics: no shared lock, no hash, no heap.
//! The operator session calls [`CapacityMonitor::evaluate`] at UI cadence;
//! that is the only place that walks every slot.
//!
//! A service's delay is **scheduling delay**: how long the slot thread
//! was kept waiting for a CPU since its previous service, not how long
//! its own work took.
//! - Linux: the thread's run-queue wait (`/proc/thread-self/schedstat`,
//!   field 2: nanoseconds runnable but not running), one `pread` per
//!   service. The bot's own work, its sleeps and its blocking on other
//!   threads (the script isolate, locks, the GPU) are not run-queue wait,
//!   so a 2 s script tick on an idle machine adds nothing. A timer or
//!   packet wake that waits for a busy CPU, and preemption in the middle of
//!   a tick, add all of it, on the 20 ms frame path and the idle park alike.
//! - macOS and Windows (and Linux without schedstat): time **off the CPU**
//!   between two services: wall time, minus the thread's own CPU time
//!   (`CLOCK_THREAD_CPUTIME_ID` / `GetThreadTimes`), minus the loop's own
//!   timed waits up to their deadlines (the 20 ms frame sleep, the park),
//!   minus waits the slot brackets with [`off_cpu_wait`]. What is left is
//!   time the thread could have run and didn't: a late timer wake and
//!   preemption in the middle of a tick, on both paths. The slot never
//!   waits for its script isolate, and its per-frame locks are held only
//!   briefly by other threads. The long blocks inside a service are
//!   bracketed: GPU set-up, and every socket call the client makes that
//!   can block (a send waiting for a slow network or server to take the
//!   bytes, a read, a close), so outbound backpressure is not counted as
//!   the host being late. Unlike run-queue wait, though, it keeps any
//!   blocking that is not bracketed: a page-in, or the client's shared GPU
//!   scene lock when many bots render. A packet wake that waited for a CPU
//!   before the park bound is inside the park, so it is not seen.
//! - Without a thread CPU clock: how far past its deadline a timed wait
//!   returned. Own work is excluded by construction (a frame that overran
//!   its 20 ms does not sleep, so it has no deadline to miss); preemption
//!   inside a tick is not seen.

mod clock;
mod monitor;
mod recorder;
mod slots;

use std::time::Duration;

#[cfg(feature = "test-support")]
pub use clock::force_off_cpu_measure;
#[cfg(feature = "observe-cost-profile")]
pub(crate) use clock::thread_cpu_time;
#[cfg(feature = "test-support")]
pub use monitor::ServiceDelays;
pub use monitor::{
    CapacityEval, CapacityMonitor, CapacityWarning, RenderPolicyLabel, ServiceClass,
};
pub(crate) use recorder::{
    begin_services, end_services, last_service_delay, off_cpu_wait, record_service, Service,
};
pub use recorder::{bind_capacity, set_service_class, unbind_capacity};

/// Sliding window that counts late services.
pub const WINDOW: Duration = Duration::from_secs(10);
/// Warning stays up until this long without a delay of [`CALM`] or more.
pub const CLEAR_AFTER: Duration = Duration::from_secs(30);
/// A service delayed this long counts as late.
pub const LATE: Duration = Duration::from_millis(600);
/// Delays at or above this keep the warning up (reset the calm timer).
pub const CALM: Duration = Duration::from_millis(300);
/// A bot needs this many late services in [`WINDOW`] to count.
pub const MIN_LATE_SERVICES: u32 = 3;
/// Floor on how many late bots trip the warning.
pub const MIN_LATE_BOTS: usize = 3;
/// Late bots as a percentage of active bots, with [`MIN_LATE_BOTS`] as floor.
pub const LATE_BOT_PERCENT: usize = 10;

pub(super) const WINDOW_MS: u64 = WINDOW.as_millis() as u64;
pub(super) const CLEAR_AFTER_MS: u64 = CLEAR_AFTER.as_millis() as u64;
/// Shown figures are rounded to this, so the warning changes only when the
/// line would.
pub(super) const SHOWN_STEP_MS: u64 = 10;
