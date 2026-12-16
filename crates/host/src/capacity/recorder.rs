//! The slot thread's writer: its own [`SlotCapacity`] plus the state only
//! this thread reads. Dropping it unregisters the slot.

use super::clock::{off_cpu, Clock, Reading};
use super::monitor::CapacityMonitor;
use super::slots::{pack, SlotCapacity};
use super::ServiceClass;
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One slot-loop service, as the loop saw it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Service {
    /// When the loop resumed for it: the sample's time.
    pub(crate) at: Instant,
    /// When its tick returned.
    pub(crate) end: Instant,
    /// Wall time in the loop's own timed waits since the previous service
    /// (the frame sleep, the park), each counted up to its deadline.
    pub(crate) slept: Duration,
    /// How far past those deadlines the waits returned.
    pub(crate) overshoot: Duration,
    /// The client's cumulative `PLAYER_INFO` count.
    pub(crate) ticks: u64,
}

struct SlotRecorder {
    monitor: Arc<CapacityMonitor>,
    slot: Arc<SlotCapacity>,
    clock: Clock,
    class: ServiceClass,
    /// The previous service was Active: the delay since then counts only
    /// when that one and this one both were.
    counted: bool,
    /// When the previous service ended, and the clock's reading then.
    mark: Option<(Instant, Duration)>,
    /// Time off the CPU inside [`off_cpu_wait`] since the previous service.
    bracketed: Duration,
    cursor: usize,
    late_cursor: usize,
    ticks: u64,
    last_service_delay: Option<Duration>,
}

impl SlotRecorder {
    fn new(monitor: &Arc<CapacityMonitor>, clock: Clock) -> Self {
        Self {
            monitor: Arc::clone(monitor),
            slot: monitor.register(),
            clock,
            class: ServiceClass::Parked,
            counted: false,
            mark: None,
            bracketed: Duration::ZERO,
            cursor: 0,
            late_cursor: 0,
            ticks: 0,
            last_service_delay: None,
        }
    }

    /// Leaving Active drops the slot's samples, so delays from before a
    /// pause, a park or a relog never count after it. Any change also skips
    /// the next service: its delay accrued under the old class.
    fn set_class(&mut self, class: ServiceClass) {
        if class == self.class {
            return;
        }
        if self.class == ServiceClass::Active {
            self.slot.clear();
        }
        self.class = class;
        self.counted = false;
        self.slot.class.store(class as u8, Ordering::Relaxed);
    }

    /// The slot loop starts at `at` (after login): re-baseline, count
    /// nothing until observe reports Active twice in a row.
    fn begin(&mut self, at: Instant, ticks: u64) {
        self.set_class(ServiceClass::Parked);
        self.counted = false;
        self.mark = self.clock.read().total().map(|total| (at, total));
        self.bracketed = Duration::ZERO;
        self.ticks = ticks;
        self.last_service_delay = None;
    }

    /// Scheduling delay since the previous service (zero for the first).
    fn delay(&mut self, service: &Service) -> Duration {
        let bracketed = std::mem::take(&mut self.bracketed);
        let (reading, delay) = match self.clock.read() {
            #[cfg(target_os = "linux")]
            Reading::Waited(total) => (
                Some(total),
                self.mark
                    .map_or(Duration::ZERO, |(_, prev)| total.saturating_sub(prev)),
            ),
            Reading::Cpu(total) => (
                Some(total),
                self.mark.map_or(Duration::ZERO, |(prev_end, prev)| {
                    off_cpu(
                        service.end.saturating_duration_since(prev_end),
                        total.saturating_sub(prev),
                        service.slept + bracketed,
                    )
                }),
            ),
            Reading::None => (None, service.overshoot),
        };
        self.mark = reading.map(|total| (service.end, total));
        delay
    }

    /// One service; returns its delay.
    fn record(&mut self, service: Service) -> Duration {
        let delay = self.delay(&service);
        self.last_service_delay = Some(delay);
        let active = self.class == ServiceClass::Active;
        if active && self.counted {
            let at_ms = self.monitor.ms(service.at);
            let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
            #[cfg(feature = "test-support")]
            {
                let mut receipt = self.slot.receipt.lock().unwrap_or_else(|e| e.into_inner());
                while receipt
                    .front()
                    .is_some_and(|&(at, _)| at_ms.saturating_sub(at) > super::WINDOW_MS)
                {
                    receipt.pop_front();
                }
                receipt.push_back((at_ms, delay_ms));
            }
            if delay >= super::CALM {
                self.slot.samples[self.cursor].store(pack(at_ms, delay_ms), Ordering::Relaxed);
                self.cursor = (self.cursor + 1) % super::slots::RING;
            }
            if delay >= super::LATE {
                self.slot.lates[self.late_cursor].store(pack(at_ms, delay_ms), Ordering::Relaxed);
                self.late_cursor = (self.late_cursor + 1) % super::slots::LATES;
            }
        }
        self.counted = active;
        if service.ticks != self.ticks {
            self.ticks = service.ticks;
            self.slot.tick.store(
                pack(
                    self.monitor.ms(service.at),
                    service.ticks & super::slots::LOW_MASK,
                ),
                Ordering::Relaxed,
            );
        }
        delay
    }
}

impl Drop for SlotRecorder {
    fn drop(&mut self) {
        self.monitor.unregister(&self.slot);
    }
}

thread_local! {
    static RECORDER: RefCell<Option<SlotRecorder>> = const { RefCell::new(None) };
}

/// `f` on this thread's recorder, if it has one. Socket calls reach this
/// through the client's hook on any thread, at thread exit too, so a
/// recorder already torn down is simply none.
fn with_recorder<T>(f: impl FnOnce(&mut SlotRecorder) -> T) -> Option<T> {
    RECORDER
        .try_with(|cell| cell.borrow_mut().as_mut().map(f))
        .ok()
        .flatten()
}

/// This slot's CPU time, when it measures time off the CPU.
fn recorder_cpu() -> Option<Duration> {
    with_recorder(|recorder| recorder.clock.cpu()).flatten()
}

/// Run `wait`, a call the slot thread knows can block on the OS or another
/// thread for a long time (GPU initialisation, a socket call), and keep the
/// time it spent off the CPU there out of this slot's scheduling delay.
/// Only the time-off-the-CPU measure needs it: run-queue wait never counts
/// blocking, and timed-wake overshoot doesn't look inside a tick.
pub(crate) fn off_cpu_wait<R>(wait: impl FnOnce() -> R) -> R {
    let Some(cpu_before) = recorder_cpu() else {
        return wait();
    };
    let start = Instant::now();
    let out = wait();
    let wall = start.elapsed();
    if let Some(cpu_after) = recorder_cpu() {
        with_recorder(|recorder| {
            recorder.bracketed +=
                off_cpu(wall, cpu_after.saturating_sub(cpu_before), Duration::ZERO);
        });
    }
    out
}

/// The client's hook for its blocking socket calls: [`off_cpu_wait`].
fn transport_wait(wait: &mut dyn FnMut()) {
    off_cpu_wait(wait);
}

/// Bind this thread's recorder; the client's blocking socket calls are
/// bracketed from now on (the hook is process-wide and set once).
fn bind(recorder: SlotRecorder) {
    client_adapter::io::client_stream::set_transport_wait_hook(transport_wait);
    RECORDER.with(|cell| *cell.borrow_mut() = Some(recorder));
}

/// Register this slot thread with a play's monitor (once, at thread start).
pub fn bind_capacity(monitor: &Arc<CapacityMonitor>) {
    bind(SlotRecorder::new(monitor, Clock::for_this_thread()));
}

/// Unregister this slot thread (thread exit).
pub fn unbind_capacity() {
    let recorder = RECORDER.with(|cell| cell.borrow_mut().take());
    drop(recorder);
}

/// This thread's class from the latest observe.
pub fn set_service_class(class: ServiceClass) {
    with_recorder(|recorder| recorder.set_class(class));
}

pub(crate) fn begin_services(ticks: u64) {
    with_recorder(|recorder| recorder.begin(Instant::now(), ticks));
}

pub(crate) fn end_services() {
    with_recorder(|recorder| recorder.set_class(ServiceClass::Parked));
}

pub(crate) fn record_service(service: Service) {
    with_recorder(|recorder| recorder.record(service));
}

/// Previous completed service's scheduling delay on this slot thread.
/// The current service does not finish until after snapshot/script observation.
pub(crate) fn last_service_delay() -> Option<Duration> {
    with_recorder(|recorder| recorder.last_service_delay).flatten()
}
