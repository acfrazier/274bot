//! The reader: the per-play registry of slot records, the warning decision
//! per `evaluate`, and the warning types the front end renders.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::slots::{unpack, SlotCapacity, LATES, LOW_MASK};
#[cfg(feature = "test-support")]
use super::LATE;
use super::{CLEAR_AFTER_MS, LATE_BOT_PERCENT, MIN_LATE_BOTS, SHOWN_STEP_MS, WINDOW_MS};

/// Whether this bot counts toward the fleet threshold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ServiceClass {
    /// In game, not latched, not paused, hearing the server: counted.
    Active = 0,
    /// The script watchdog has seen no game packets for 10 s: the server
    /// is quiet, which is not this host's load.
    Quiet = 1,
    /// Title, logging in, or login-latched: ignored.
    Parked = 2,
    /// Operator-paused script: ignored.
    Paused = 3,
    /// Frozen or stopping script: ignored.
    Suspended = 4,
}

impl ServiceClass {
    pub(super) fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Active,
            1 => Self::Quiet,
            3 => Self::Paused,
            4 => Self::Suspended,
            _ => Self::Parked,
        }
    }
}

/// How the front end is drawing, for the warning line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderPolicyLabel {
    /// Panel default: only the focused bot rasters.
    #[default]
    OnlySelected,
    /// Every wall member rasters (render-all).
    RenderAll,
    /// TUI / headless: no game raster.
    Headless,
}

impl RenderPolicyLabel {
    /// End-user label in the warning line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OnlySelected => "only selected",
            Self::RenderAll => "render-all",
            Self::Headless => "headless",
        }
    }
}

/// Snapshot shown while the host is behind. Figures are rounded to 10 ms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapacityWarning {
    late_bots: u16,
    active_bots: u16,
    threshold: u16,
    p95_delay: Option<Duration>,
    tick_period: Option<Duration>,
    render: RenderPolicyLabel,
}

impl CapacityWarning {
    /// A warning snapshot; durations are rounded to 10 ms.
    pub fn new(
        late_bots: u16,
        active_bots: u16,
        threshold: u16,
        p95_delay: Option<Duration>,
        tick_period: Option<Duration>,
        render: RenderPolicyLabel,
    ) -> Self {
        let round = |d: Duration| {
            let ms = (d.as_millis() as u64 + SHOWN_STEP_MS / 2) / SHOWN_STEP_MS * SHOWN_STEP_MS;
            Duration::from_millis(ms)
        };
        Self {
            late_bots,
            active_bots,
            threshold,
            p95_delay: p95_delay.map(round),
            tick_period: tick_period.map(round),
            render,
        }
    }

    /// Active bots with at least [`super::MIN_LATE_SERVICES`] late services
    /// in [`super::WINDOW`].
    pub fn late_bots(&self) -> u16 {
        self.late_bots
    }

    /// Active bots (parked, paused, suspended and quiet bots excluded).
    pub fn active_bots(&self) -> u16 {
        self.active_bots
    }

    /// `max(3, 10% of active)`, rounded up.
    pub fn threshold(&self) -> u16 {
        self.threshold
    }

    /// p95 of the delays of `CALM` or more in `WINDOW` across active
    /// bots; `None` when there were none.
    pub fn p95_delay(&self) -> Option<Duration> {
        self.p95_delay
    }

    /// Median time per game tick the active bots processed, measured
    /// between real `PLAYER_INFO` ticks over 10–20 s; `None` without ticks.
    pub fn tick_period(&self) -> Option<Duration> {
        self.tick_period
    }

    /// What the front end is rendering.
    pub fn render(&self) -> RenderPolicyLabel {
        self.render
    }
}

/// Result of one evaluate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapacityEval {
    /// No warning.
    Clear,
    /// Every bot that would count hears no game packets: the server is
    /// quiet, so the host is not blamed.
    Silence,
    /// Show the warning.
    Warn(CapacityWarning),
}

/// One active bot's delay per counted service over the last window,
/// for live receipts.
#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceDelays {
    /// Counted services in the window.
    pub services: usize,
    /// Of those, delayed `LATE` or more.
    pub late: usize,
    /// Nearest-rank 95th percentile delay.
    pub p95: Duration,
    /// Longest delay.
    pub max: Duration,
}

/// Per-play registry of slot records and the warning's hysteresis.
pub struct CapacityMonitor {
    epoch: Instant,
    registry: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    slots: Vec<Entry>,
    warning: bool,
    /// Newest delay of `CALM` or more seen from an active bot, ms.
    last_unrest: Option<u64>,
    /// Reused buffers: no allocation per evaluate once warm.
    delays: Vec<u64>,
    periods: Vec<u64>,
}

/// Evaluator-side state per slot: tick marks a window apart, so the tick
/// period spans 10–20 s of real ticks.
struct Entry {
    slot: Arc<SlotCapacity>,
    base: u64,
    mid: u64,
}

/// One evaluate pass's per-slot tallies and the buffers it filled.
struct Scan<'a> {
    active: usize,
    quiet: usize,
    late_bots: usize,
    last_unrest: &'a mut Option<u64>,
    delays: &'a mut Vec<u64>,
    periods: &'a mut Vec<u64>,
}

impl Entry {
    fn reset_ticks(&mut self) {
        self.base = 0;
        self.mid = 0;
    }

    /// The newest tick while it still spans the window; resets the marks
    /// when the tick is missing or stale.
    fn tick_window(&mut self, now_ms: u64) -> Option<(u64, u64, u64)> {
        let tick = self.slot.tick.load(Ordering::Relaxed);
        let Some((at, count)) = unpack(tick) else {
            self.reset_ticks();
            return None;
        };
        if now_ms.saturating_sub(at) > WINDOW_MS {
            self.reset_ticks();
            return None;
        }
        Some((tick, at, count))
    }

    /// ms per processed game tick, between real tick instants.
    fn tick_period(&mut self, now_ms: u64) -> Option<u64> {
        let (tick, at, count) = self.tick_window(now_ms)?;
        let Some((mid_at, _)) = unpack(self.mid) else {
            self.base = tick;
            self.mid = tick;
            return None;
        };
        if at.saturating_sub(mid_at) >= WINDOW_MS {
            self.base = self.mid;
            self.mid = tick;
        }
        let (base_at, base_count) = unpack(self.base)?;
        let ticks = count.wrapping_sub(base_count) & LOW_MASK;
        (ticks > 0 && at > base_at).then(|| (at - base_at) / ticks)
    }
}

impl Default for CapacityMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl CapacityMonitor {
    /// Empty registry.
    pub fn new() -> Self {
        Self {
            epoch: Instant::now(),
            registry: Mutex::new(Registry::default()),
        }
    }

    pub(super) fn ms(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_millis()).unwrap_or(u64::MAX)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn register(&self) -> Arc<SlotCapacity> {
        let slot = Arc::new(SlotCapacity::new());
        self.lock().slots.push(Entry {
            slot: Arc::clone(&slot),
            base: 0,
            mid: 0,
        });
        slot
    }

    pub(super) fn unregister(&self, slot: &Arc<SlotCapacity>) {
        self.lock()
            .slots
            .retain(|entry| !Arc::ptr_eq(&entry.slot, slot));
    }

    /// Slot threads currently registered.
    pub fn registered(&self) -> usize {
        self.lock().slots.len()
    }

    /// Each active bot's delay per counted service over the last window,
    /// for live receipts: the same delays the warning reads, short ones
    /// included.
    #[cfg(feature = "test-support")]
    pub fn service_delays(&self, now: Instant) -> Vec<ServiceDelays> {
        let now_ms = self.ms(now);
        self.lock()
            .slots
            .iter()
            .filter(|entry| entry.slot.class() == ServiceClass::Active)
            .filter_map(|entry| slot_delays(&entry.slot, now_ms))
            .collect()
    }

    /// Decide whether to show the warning. Call at UI cadence; `render` is
    /// display-only.
    pub fn evaluate(&self, now: Instant, render: RenderPolicyLabel) -> CapacityEval {
        let now_ms = self.ms(now);
        let mut reg = self.lock();
        let Registry {
            slots,
            warning,
            last_unrest,
            delays,
            periods,
        } = &mut *reg;
        delays.clear();
        periods.clear();
        let mut scan = Scan {
            active: 0,
            quiet: 0,
            late_bots: 0,
            last_unrest,
            delays,
            periods,
        };
        for entry in slots.iter_mut() {
            scan_entry(entry, now_ms, &mut scan);
        }
        if scan.active == 0 {
            *warning = false;
            return if scan.quiet > 0 {
                CapacityEval::Silence
            } else {
                CapacityEval::Clear
            };
        }
        warn_eval(warning, &mut scan, now_ms, render)
    }
}

/// Tally one slot into the scan: count it, gather its in-window delays and
/// tick period, or reset its tick marks when it does not count.
fn scan_entry(entry: &mut Entry, now_ms: u64, scan: &mut Scan<'_>) {
    match entry.slot.class() {
        ServiceClass::Active => {}
        ServiceClass::Quiet => {
            scan.quiet += 1;
            entry.reset_ticks();
            return;
        }
        _ => {
            entry.reset_ticks();
            return;
        }
    }
    scan.active += 1;
    for cell in &entry.slot.samples {
        let Some((at, delay_ms)) = unpack(cell.load(Ordering::Relaxed)) else {
            continue;
        };
        if scan.last_unrest.is_none_or(|newest| at > newest) {
            *scan.last_unrest = Some(at);
        }
        if now_ms.saturating_sub(at) <= WINDOW_MS {
            scan.delays.push(delay_ms);
        }
    }
    let lates = entry
        .slot
        .lates
        .iter()
        .filter_map(|cell| unpack(cell.load(Ordering::Relaxed)))
        .filter(|&(at, _)| now_ms.saturating_sub(at) <= WINDOW_MS)
        .count();
    if lates >= LATES {
        scan.late_bots += 1;
    }
    if let Some(period) = entry.tick_period(now_ms) {
        scan.periods.push(period);
    }
}

/// The warning decision once active bots exist: hysteresis on the warning,
/// then the p95 and tick period of the gathered figures.
fn warn_eval(
    warning: &mut bool,
    scan: &mut Scan<'_>,
    now_ms: u64,
    render: RenderPolicyLabel,
) -> CapacityEval {
    let threshold = MIN_LATE_BOTS.max(scan.active.div_ceil(LATE_BOT_PERCENT));
    let calm = scan
        .last_unrest
        .is_none_or(|at| now_ms.saturating_sub(at) >= CLEAR_AFTER_MS);
    *warning = scan.late_bots >= threshold || (*warning && !calm);
    if !*warning {
        return CapacityEval::Clear;
    }
    let p95 = (!scan.delays.is_empty()).then(|| {
        scan.delays.sort_unstable();
        scan.delays[(scan.delays.len() * 95).div_ceil(100) - 1]
    });
    let tick = (!scan.periods.is_empty()).then(|| {
        scan.periods.sort_unstable();
        scan.periods[scan.periods.len() / 2]
    });
    let count = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    CapacityEval::Warn(CapacityWarning::new(
        count(scan.late_bots),
        count(scan.active),
        count(threshold),
        p95.map(Duration::from_millis),
        tick.map(Duration::from_millis),
        render,
    ))
}

/// One active slot's in-window receipt delays as a [`ServiceDelays`], when
/// the receipt holds anything.
#[cfg(feature = "test-support")]
fn slot_delays(slot: &SlotCapacity, now_ms: u64) -> Option<ServiceDelays> {
    let late_ms = LATE.as_millis() as u64;
    let receipt = slot.receipt.lock().unwrap_or_else(|e| e.into_inner());
    let mut delays: Vec<u64> = receipt
        .iter()
        .filter(|&&(at, _)| now_ms.saturating_sub(at) <= WINDOW_MS)
        .map(|&(_, delay)| delay)
        .collect();
    delays.sort_unstable();
    let max = *delays.last()?;
    Some(ServiceDelays {
        services: delays.len(),
        late: delays.iter().filter(|&&delay| delay >= late_ms).count(),
        p95: Duration::from_millis(delays[(delays.len() * 95).div_ceil(100) - 1]),
        max: Duration::from_millis(max),
    })
}
