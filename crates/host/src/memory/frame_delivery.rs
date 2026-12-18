use super::*;

pub(super) const PANEL_FRAME_BUCKETS: usize = 251;
pub(super) static PANEL_CALLBACKS: PanelCallbackCounters = PanelCallbackCounters::new();
pub(super) static PANEL_FRAME_INTERVAL_MAX_NS: AtomicU64 = AtomicU64::new(0);
const Q4_FRAME_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
pub(super) const Q4_REMOVAL_DELAY: Duration = Duration::from_secs(20);
pub(super) const Q4_PAUSE_AFTER: Duration = Duration::from_secs(10);
pub(super) const Q4_PAUSE_FOR: Duration = Duration::from_secs(5);
pub(super) const Q4_PAUSE_RESUME_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const Q4_STOP_AFTER: Duration = Duration::from_secs(20);
/// How long ten Load isolates may take to reap after Stop.
pub(super) const Q4_STOP_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const Q4_WORKLOAD_NAME: &str = "AccountLeveler-listener probe";

pub(super) struct PanelCallbackCounters {
    all_ms: [AtomicU64; PANEL_FRAME_BUCKETS],
    presenting_ms: [AtomicU64; PANEL_FRAME_BUCKETS],
    nonpresenting: AtomicU64,
}

impl PanelCallbackCounters {
    pub(super) const fn new() -> Self {
        Self {
            all_ms: [const { AtomicU64::new(0) }; PANEL_FRAME_BUCKETS],
            presenting_ms: [const { AtomicU64::new(0) }; PANEL_FRAME_BUCKETS],
            nonpresenting: AtomicU64::new(0),
        }
    }

    pub(super) fn record(&self, elapsed: Duration, presented: bool) {
        let elapsed_us = elapsed.as_micros() as usize;
        let bucket = elapsed_us.div_ceil(1000).min(PANEL_FRAME_BUCKETS - 1);
        self.all_ms[bucket].fetch_add(1, Relaxed);
        if presented {
            let presenting_bucket = elapsed
                .as_nanos()
                .div_ceil(1_000_000)
                .min((PANEL_FRAME_BUCKETS - 1) as u128)
                as usize;
            self.presenting_ms[presenting_bucket].fetch_add(1, Relaxed);
        } else {
            self.nonpresenting.fetch_add(1, Relaxed);
        }
    }

    pub(super) fn write_snapshot(&self, value: &mut serde_json::Value) {
        value["panel_frame_histogram_ms"] = serde_json::json!(bucket_values(&self.all_ms));
        value["presenting_callback_ms"] = serde_json::json!(bucket_values(&self.presenting_ms));
        value["nonpresenting_callback_count"] = self.nonpresenting.load(Relaxed).into();
    }
}

/// The current count in each histogram bucket, in bucket order.
fn bucket_values(buckets: &[AtomicU64]) -> Vec<u64> {
    buckets.iter().map(|bucket| bucket.load(Relaxed)).collect()
}

pub(super) fn q4_run_record_metadata(value: &mut serde_json::Value) {
    value["q4_workload"] = Q4_WORKLOAD_NAME.into();
}
#[cfg(feature = "memory-profile")]
pub(super) fn account_eat_threshold_capture_rows(accounts: &[String]) -> serde_json::Value {
    let rows = accounts
        .iter()
        .map(|account| {
            (
                account.clone(),
                script_js::runtime::memory_profile::eat_threshold_capture(account)
                    .unwrap_or(serde_json::Value::Null),
            )
        })
        .collect();
    serde_json::Value::Object(rows)
}

#[cfg(feature = "memory-profile")]
pub(super) fn close_work_observation(accounts: &[String]) -> serde_json::Value {
    for account in accounts {
        crate::work_oracle_profile::end_window(account);
    }
    account_eat_threshold_capture_rows(accounts)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Q4FrameArm {
    Listener,
    NoListener,
}

impl Q4FrameArm {
    pub(super) fn from_env(scenario: &str, workload: Workload) -> Result<Option<Self>, String> {
        if scenario != "accountleveler_listener_probe" {
            return Ok(None);
        }
        if workload != Workload::Active {
            return Err("accountleveler_listener_probe requires the active memory workload".into());
        }
        match std::env::var("BOT_MEMORY_Q4_LISTENER").as_deref() {
            Ok("1") => Ok(Some(Self::Listener)),
            Ok("0") => Ok(Some(Self::NoListener)),
            Ok(other) => Err(format!(
                "BOT_MEMORY_Q4_LISTENER must be 0 or 1, got {other}"
            )),
            Err(std::env::VarError::NotPresent) => Err(
                "BOT_MEMORY_Q4_LISTENER must be 0 or 1 for accountleveler_listener_probe".into(),
            ),
            Err(error) => Err(format!("BOT_MEMORY_Q4_LISTENER: {error}")),
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Listener => "one_listener",
            Self::NoListener => "zero_listeners",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Q4FrameCell {
    ZeroListeners,
    OneListener,
    Removal,
    Pause,
    Stop,
    BusyFullBankSampling,
}

impl Q4FrameCell {
    pub(super) fn from_env(arm: Q4FrameArm) -> Result<Self, String> {
        let default = match arm {
            Q4FrameArm::Listener => Self::BusyFullBankSampling,
            Q4FrameArm::NoListener => Self::ZeroListeners,
        };
        let cell = match std::env::var("BOT_MEMORY_Q4_CELL") {
            Ok(value) => Self::from_cell_name(&value)?,
            Err(std::env::VarError::NotPresent) => default,
            Err(error) => return Err(format!("BOT_MEMORY_Q4_CELL: {error}")),
        };
        if cell.has_listener() != (arm == Q4FrameArm::Listener) {
            return Err(format!(
                "BOT_MEMORY_Q4_CELL={} does not match BOT_MEMORY_Q4_LISTENER={}",
                cell.as_str(),
                arm.as_str()
            ));
        }
        Ok(cell)
    }

    /// The cell named by a `BOT_MEMORY_Q4_CELL` value.
    fn from_cell_name(value: &str) -> Result<Self, String> {
        match value {
            "zero_listeners" => Ok(Self::ZeroListeners),
            "one_listener" => Ok(Self::OneListener),
            "removal" => Ok(Self::Removal),
            "pause" => Ok(Self::Pause),
            "stop" => Ok(Self::Stop),
            "busy_bank_65_row_sampling" => Ok(Self::BusyFullBankSampling),
            _ => Err(format!("unknown BOT_MEMORY_Q4_CELL {value}")),
        }
    }

    pub(super) fn has_listener(self) -> bool {
        self != Self::ZeroListeners
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::ZeroListeners => "zero_listeners",
            Self::OneListener => "one_listener",
            Self::Removal => "removal",
            Self::Pause => "pause",
            Self::Stop => "stop",
            Self::BusyFullBankSampling => "busy_bank_65_row_sampling",
        }
    }
}

#[derive(Default)]
pub(super) struct FrameDeliveryCounters {
    attempted: u64,
    pub(super) delivered: u64,
    pending: u64,
    peak_pending: u64,
    interval_attempted: u64,
    interval_delivered: u64,
    interval_peak_pending: u64,
    interval_started: Option<Instant>,
    last_bank_sample: Option<Instant>,
    pub(super) visible_bank_rows: Option<usize>,
    pub(super) bank_ready: bool,
    pub(super) bank_rows_from_script: Option<usize>,
    pub(super) script_bank_ready: bool,
    observation_started: Option<Instant>,
    observation_attempted: u64,
    pub(super) observation_delivered: u64,
    observation_pending_start: u64,
    observation_peak_pending: u64,
    /// Lifetime delivered frames when the probe reported its listener
    /// removal; a staggered fleet can remove it before observation starts.
    pub(super) listener_removed_delivered: Option<u64>,
}

static FRAME_DELIVERY_ACTIVE: AtomicBool = AtomicBool::new(false);
pub(super) static FRAME_DELIVERY: Mutex<Option<HashMap<String, FrameDeliveryCounters>>> =
    Mutex::new(None);

pub(super) fn configure_frame_delivery(names: &[String]) {
    FRAME_DELIVERY_ACTIVE.store(false, Relaxed);
    let now = Instant::now();
    let mut slots = names
        .iter()
        .cloned()
        .map(|name| {
            let counters = FrameDeliveryCounters {
                interval_started: Some(now),
                ..FrameDeliveryCounters::default()
            };
            (name, counters)
        })
        .collect::<HashMap<_, _>>();
    slots.shrink_to_fit();
    *FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned") = Some(slots);
    FRAME_DELIVERY_ACTIVE.store(true, Relaxed);
}

pub(super) fn clear_frame_delivery() {
    FRAME_DELIVERY_ACTIVE.store(false, Relaxed);
    *FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned") = None;
}

/// Mark entry to the synchronous client-frame delivery path. The atomic guard
/// returns before locking or allocating when no Q4 run owns the counters.
pub(crate) fn frame_dispatch_begin(name: &str) {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return;
    }
    let mut delivery = FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned");
    let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) else {
        return;
    };
    counters.attempted += 1;
    counters.interval_attempted += 1;
    counters.pending += 1;
    counters.peak_pending = counters.peak_pending.max(counters.pending);
    counters.interval_peak_pending = counters.interval_peak_pending.max(counters.pending);
    if counters.observation_started.is_some() {
        counters.observation_attempted += 1;
        counters.observation_peak_pending = counters.observation_peak_pending.max(counters.pending);
    }
}

/// Mark completion of the synchronous client-frame delivery path.
pub(crate) fn frame_dispatch_end(name: &str, delivered: bool) {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return;
    }
    let mut delivery = FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned");
    let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) else {
        return;
    };
    counters.pending = counters.pending.saturating_sub(1);
    if delivered {
        counters.delivered += 1;
        counters.interval_delivered += 1;
        if counters.observation_started.is_some() {
            counters.observation_delivered += 1;
        }
    }
}

pub(super) fn observe_frame_bank(c: &client_adapter::Client, name: &str) {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return;
    }
    let now = Instant::now();
    let due = {
        let mut delivery = FRAME_DELIVERY
            .lock()
            .expect("FRAME_DELIVERY mutex poisoned");
        let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) else {
            return;
        };
        if counters
            .last_bank_sample
            .is_some_and(|last| now.duration_since(last) < Q4_FRAME_SAMPLE_INTERVAL)
        {
            false
        } else {
            counters.last_bank_sample = Some(now);
            true
        }
    };
    if due {
        let (rows, ready) = accountleveler_bank_state(c);
        let mut delivery = FRAME_DELIVERY
            .lock()
            .expect("FRAME_DELIVERY mutex poisoned");
        if let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) {
            counters.visible_bank_rows = Some(rows);
            counters.bank_ready = ready;
        }
    }
}

pub(super) fn accountleveler_bank_state(c: &client_adapter::Client) -> (usize, bool) {
    fn find_withdraw_grid(c: &client_adapter::Client, id: i32) -> Option<i32> {
        if id < 0 {
            return None;
        }
        let component = c.if_(id as usize)?;
        if component.r#type == client_adapter::config::if_type::ComponentType::TYPE_INV
            && component
                .iop
                .first()
                .and_then(Option::as_deref)
                .is_some_and(|ops| {
                    ops.as_bytes().windows(8).any(|window| {
                        window
                            .iter()
                            .zip(b"withdraw")
                            .all(|(left, right)| left.eq_ignore_ascii_case(right))
                    })
                })
        {
            return Some(id);
        }
        for child in component.children.as_deref().unwrap_or_default() {
            if let Some(found) = find_withdraw_grid(c, *child) {
                return Some(found);
            }
        }
        None
    }

    if c.main_modal_id() < 0 {
        return (0, false);
    }
    let Some(bank_id) = find_withdraw_grid(c, c.main_modal_id()) else {
        return (0, false);
    };
    let Some(component) = c.if_(bank_id as usize) else {
        return (0, false);
    };
    let (Some(ids), Some(_counts)) = (&component.link_obj_type, &component.link_obj_number) else {
        return (0, false);
    };
    let rows = ids.iter().filter(|id| **id > 0).count();
    (rows, rows > 0)
}

/// Record one Q4 probe marker line from slot `name`'s script log.
pub(super) fn collect_script_bank_row(name: &str, line: &str) {
    let listener_removed = line.contains("MEMAB_LISTENER_REMOVED");
    let bank_rows = line.find("MEMAB_BANK_ROWS:").and_then(|marker| {
        let value = line[marker + "MEMAB_BANK_ROWS:".len()..]
            .split_whitespace()
            .next()
            .unwrap_or_default();
        let (ready, rows) = value.split_once(':')?;
        let ready = ready.parse::<u8>().ok()?;
        let rows = rows.parse::<usize>().ok()?;
        Some((ready == 1, rows))
    });
    if !listener_removed && bank_rows.is_none() {
        return;
    }
    let mut delivery = FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned");
    if let Some(counters) = delivery.as_mut().and_then(|slots| slots.get_mut(name)) {
        if listener_removed && counters.listener_removed_delivered.is_none() {
            counters.listener_removed_delivered = Some(counters.delivered);
        }
        if let Some((ready, rows)) = bank_rows {
            counters.script_bank_ready = ready;
            counters.bank_rows_from_script = Some(rows);
        }
    }
}

pub(super) fn frame_delivery_pending_zero() -> bool {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return true;
    }
    FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned")
        .as_ref()
        .is_none_or(all_slots_settled)
}

/// Whether every slot has no frame still pending.
fn all_slots_settled(slots: &HashMap<String, FrameDeliveryCounters>) -> bool {
    slots.values().all(|counters| counters.pending == 0)
}

pub(super) fn frame_delivery_bank_rows(names: &[String]) -> Option<usize> {
    if !FRAME_DELIVERY_ACTIVE.load(Relaxed) {
        return None;
    }
    let delivery = FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned");
    let slots = delivery.as_ref()?;
    let mut expected = None;
    for name in names {
        let counters = slots.get(name)?;
        let visible_rows = counters.visible_bank_rows?;
        let rows = counters.bank_rows_from_script?;
        if !counters.bank_ready
            || visible_rows == 0
            || !counters.script_bank_ready
            || rows == 0
            || expected.is_some_and(|expected| expected != rows)
        {
            return None;
        }
        expected = Some(rows);
    }
    expected
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FrameDeliveryObservation {
    pub(super) attempted: u64,
    pub(super) delivered: u64,
    pub(super) pending: u64,
    peak_pending: u64,
}

pub(super) fn frame_delivery_observations(
    names: &[String],
) -> Option<HashMap<String, FrameDeliveryObservation>> {
    let delivery = FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned");
    let slots = delivery.as_ref()?;
    let mut observations = HashMap::with_capacity(names.len());
    for name in names {
        let counters = slots.get(name)?;
        observations.insert(
            name.clone(),
            FrameDeliveryObservation {
                attempted: counters.observation_attempted,
                delivered: counters.observation_delivered,
                pending: counters.pending,
                peak_pending: counters.observation_peak_pending,
            },
        );
    }
    Some(observations)
}

/// `Some(true)` once every slot reported its listener removal after at
/// least one delivered frame and no frame was delivered after it.
pub(super) fn frame_delivery_removal_stable(names: &[String]) -> Option<bool> {
    let delivery = FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned");
    let slots = delivery.as_ref()?;
    let mut all_removed = true;
    for name in names {
        let counters = slots.get(name)?;
        let Some(delivered_at_removal) = counters.listener_removed_delivered else {
            all_removed = false;
            continue;
        };
        if delivered_at_removal == 0 || counters.delivered != delivered_at_removal {
            return Some(false);
        }
    }
    all_removed.then_some(true)
}

pub(super) fn frame_delivery_samples(now: Instant) -> serde_json::Value {
    let mut delivery = FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned");
    let Some(slots) = delivery.as_mut() else {
        return serde_json::Value::Null;
    };
    let mut samples = Vec::with_capacity(slots.len());
    for (name, counters) in slots {
        let interval_s = counters
            .interval_started
            .replace(now)
            .map(|started| now.duration_since(started).as_secs_f64())
            .unwrap_or(0.0)
            .max(0.001);
        let attempted = std::mem::take(&mut counters.interval_attempted);
        let delivered = std::mem::take(&mut counters.interval_delivered);
        let peak_pending = std::mem::replace(&mut counters.interval_peak_pending, counters.pending);
        samples.push(serde_json::json!({
            "account": name,
            "attempted_frames": attempted,
            "delivered_frames": delivered,
            "attempted_frames_per_s": attempted as f64 / interval_s,
            "delivered_frames_per_s": delivered as f64 / interval_s,
            "pending_frame_work": counters.pending,
            "pending_frame_work_high_water": peak_pending,
            "visible_bank_rows": counters.visible_bank_rows,
            "bank_ready": counters.bank_ready,
            "bank_rows_from_script": counters.bank_rows_from_script,
            "script_bank_ready": counters.script_bank_ready,
            "listener_removed": counters.listener_removed_delivered.is_some(),
            "listener_removed_delivered_frames": counters.listener_removed_delivered,
        }));
    }
    serde_json::Value::Array(samples)
}

pub(super) fn frame_delivery_qualification(now: Instant, start: bool) -> serde_json::Value {
    let mut delivery = FRAME_DELIVERY
        .lock()
        .expect("FRAME_DELIVERY mutex poisoned");
    let Some(slots) = delivery.as_mut() else {
        return serde_json::Value::Null;
    };
    let mut rows = Vec::with_capacity(slots.len());
    for (name, counters) in slots {
        if start {
            counters.observation_started = Some(now);
            counters.observation_attempted = 0;
            counters.observation_delivered = 0;
            counters.observation_pending_start = counters.pending;
            counters.observation_peak_pending = counters.pending;
            counters.interval_started = Some(now);
            counters.interval_attempted = 0;
            counters.interval_delivered = 0;
            counters.interval_peak_pending = counters.pending;
        }
        let seconds = counters
            .observation_started
            .map(|started| now.duration_since(started).as_secs_f64())
            .unwrap_or(0.0)
            .max(0.001);
        rows.push(serde_json::json!({
            "account": name,
            "observation_attempted_frames": counters.observation_attempted,
            "observation_delivered_frames": counters.observation_delivered,
            "observation_frames_per_s": counters.observation_delivered as f64 / seconds,
            "pending_frame_work_start": counters.observation_pending_start,
            "pending_frame_work": counters.pending,
            "pending_frame_work_high_water": counters.observation_peak_pending,
            "visible_bank_rows": counters.visible_bank_rows,
            "bank_ready": counters.bank_ready,
            "script_bank_ready": counters.script_bank_ready,
            "listener_removed": counters.listener_removed_delivered.is_some(),
            "listener_removed_delivered_frames": counters.listener_removed_delivered,
            "attempted_frames_total": counters.attempted,
            "delivered_frames_total": counters.delivered,
            "pending_frame_work_total_high_water": counters.peak_pending,
        }));
    }
    serde_json::Value::Array(rows)
}

/// Whole-panel frame timer installed only by a memory-profile panel build.
///
/// Buckets are millisecond ceilings; bucket 250 covers every slower frame. The
/// timer also feeds the startup timeline: the gap between render callbacks
/// (where an OS unresponsive interval lives) and the first presented frame.
pub struct PanelFrameTimer {
    start: Instant,
    presented: Cell<bool>,
}

impl PanelFrameTimer {
    pub fn start() -> Self {
        let start = Instant::now();
        crate::memory_startup::render_started(start);
        Self {
            start,
            presented: Cell::new(false),
        }
    }

    /// The frame's swapchain image was just presented: call this right after
    /// `present()`, before post-present work, so the first-presented milestone
    /// is not inflated. Frames that return early never call this.
    pub fn presented(&self) {
        self.presented.set(true);
        crate::memory_startup::mark_startup(StartupMark::FirstFramePresented);
    }
}

impl Drop for PanelFrameTimer {
    fn drop(&mut self) {
        let end = Instant::now();
        let elapsed = end.saturating_duration_since(self.start);
        PANEL_CALLBACKS.record(elapsed, self.presented.get());
        let elapsed_ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        PANEL_FRAME_INTERVAL_MAX_NS.fetch_max(elapsed_ns, Relaxed);
        crate::memory_startup::render_ended(end);
    }
}

pub(super) fn take_panel_frame_interval_max_ns() -> u64 {
    PANEL_FRAME_INTERVAL_MAX_NS.swap(0, Relaxed)
}
