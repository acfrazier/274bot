use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workload {
    Idle,
    SeededIdle,
    Active,
    Lifecycle,
}

impl Workload {
    pub fn as_str(self) -> &'static str {
        match self {
            Workload::Idle => "idle",
            Workload::SeededIdle => "seeded-idle",
            Workload::Active => "active",
            Workload::Lifecycle => "lifecycle",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub n: usize,
    pub workload: Workload,
    pub warmup: Duration,
    pub observe: Duration,
    pub teardown: Duration,
}

impl Config {
    /// Parse opt-in env. `Ok(None)` when `BOT_MEMORY_N` is unset (normal play).
    pub fn from_env() -> Result<Option<Self>, String> {
        let Ok(n) = std::env::var("BOT_MEMORY_N") else {
            return Ok(None);
        };
        // The Luau release lane pilots the smallest Gatherer fleet, two bots.
        let luau_pilot = n == "2"
            && std::env::var("BOT_MEMORY_SCENARIO")
                .is_ok_and(|scenario| LuauGathererArm::parse(&scenario).is_some());
        let n = if luau_pilot { 2 } else { parse_n(&n)? };
        let workload = match std::env::var("BOT_MEMORY_WORKLOAD").as_deref() {
            Err(_) | Ok("idle") => Workload::Idle,
            Ok("seeded-idle") => Workload::SeededIdle,
            Ok("active") => Workload::Active,
            Ok("lifecycle") => Workload::Lifecycle,
            _ => {
                return Err(
                    "BOT_MEMORY_WORKLOAD must be idle, seeded-idle, active, or lifecycle".into(),
                )
            }
        };
        Ok(Some(Self {
            n,
            workload,
            warmup: duration_from_env("BOT_MEMORY_WARMUP_S", 120)?,
            observe: duration_from_env("BOT_MEMORY_OBSERVE_S", 600)?,
            teardown: duration_from_env("BOT_MEMORY_TEARDOWN_S", 60)?,
        }))
    }
}

/// A positive whole-second duration from `key`, or `default` when unset.
fn duration_from_env(key: &str, default: u64) -> Result<Duration, String> {
    let secs = match std::env::var(key) {
        Ok(s) => s.parse::<u64>().map_err(|_| format!("invalid {key}"))?,
        Err(_) => default,
    };
    if secs == 0 {
        return Err(format!("{key} must be positive"));
    }
    Ok(Duration::from_secs(secs))
}

/// Accepts exactly the spellings the harness documents (`"1"`, `"10"` through
/// `"16"`, `"32"`, `"50"`, `"128"`); `"01"` or `"+1"` are rejected.
pub fn parse_n(n: &str) -> Result<usize, String> {
    const ALLOWED: [usize; 11] = [1, 10, 11, 12, 13, 14, 15, 16, 32, 50, 128];
    ALLOWED
        .into_iter()
        .find(|allowed| allowed.to_string() == n)
        .ok_or_else(|| "BOT_MEMORY_N must be 1, 10 through 16, 32, 50, or 128".into())
}

pub(super) fn parse_raster_plan(value: &str, n: usize) -> Result<Vec<vault::RasterMode>, String> {
    let mut plan = Vec::with_capacity(n);
    for entry in value.split(',') {
        if plan.len() == n {
            return Err(format!(
                "BOT_MEMORY_RASTER_PLAN must contain exactly {n} entries"
            ));
        }
        plan.push(match entry {
            "cpu" => vault::RasterMode::Cpu,
            "gpu" => vault::RasterMode::Gpu,
            _ => return Err("BOT_MEMORY_RASTER_PLAN entries must be cpu or gpu".into()),
        });
    }
    if plan.len() != n {
        return Err(format!(
            "BOT_MEMORY_RASTER_PLAN must contain exactly {n} entries"
        ));
    }
    Ok(plan)
}

/// Requested panel render cell. Logged as requested metadata, not observed GPU proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderPolicy {
    /// Default panel benchmark: members may draw; focus rotates every 30s.
    RotatingAll,
    /// Historical `BOT_MEMORY_SINGLE_RENDERER`: fixed focus 0, only selected draws.
    FixedOne,
    /// Explicit low-end: fixed focus 0 full-rate GPU; others simulation-only.
    FocusedOne,
    /// Explicit low-end: fixed focus 0 full-rate; others 1 fps skip-paint.
    FocusedPlusBackground,
    /// Existing panel `stress50`: one drawing head, 49 simulation-only slots.
    Stress50,
    /// Existing panel `stress50_full`: every wall member draws at full rate.
    Stress50Full,
}

impl RenderPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RotatingAll => "rotating-all",
            Self::FixedOne => "fixed-one",
            Self::FocusedOne => "focused-one",
            Self::FocusedPlusBackground => "focused-plus-background",
            Self::Stress50 => "stress50",
            Self::Stress50Full => "stress50-full",
        }
    }

    /// Fixed slot-zero focus for single-seat and background-renderer cells.
    pub fn pins_focus(self) -> bool {
        !matches!(self, Self::RotatingAll)
    }
}

/// Parse requested panel policy from env. Panel-only flags on TUI error before run.
pub fn parse_render_policy(frontend: &str) -> Result<RenderPolicy, String> {
    let single = std::env::var("BOT_MEMORY_SINGLE_RENDERER").as_deref() == Ok("1");
    let policy = std::env::var("BOT_MEMORY_RENDER_POLICY").ok();
    let policy = policy.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if frontend == "tui" && (single || policy.is_some()) {
        return Err(
            "BOT_MEMORY_SINGLE_RENDERER / BOT_MEMORY_RENDER_POLICY require panel frontend".into(),
        );
    }
    match (single, policy) {
        (false, None) => Ok(RenderPolicy::RotatingAll),
        (true, None) => Ok(RenderPolicy::FixedOne),
        (true, Some(_)) => {
            Err("BOT_MEMORY_SINGLE_RENDERER conflicts with BOT_MEMORY_RENDER_POLICY".into())
        }
        (false, Some(name)) => parse_named_render_policy(name),
    }
}

/// The panel policy named by `BOT_MEMORY_RENDER_POLICY` (single renderer unset).
fn parse_named_render_policy(name: &str) -> Result<RenderPolicy, String> {
    match name {
        "fixed-one" => Ok(RenderPolicy::FixedOne),
        "focused-one" => Ok(RenderPolicy::FocusedOne),
        "focused-plus-background" => Ok(RenderPolicy::FocusedPlusBackground),
        "stress50" => Ok(RenderPolicy::Stress50),
        "stress50-full" => Ok(RenderPolicy::Stress50Full),
        "rotating-all" => Ok(RenderPolicy::RotatingAll),
        other => Err(format!(
            "BOT_MEMORY_RENDER_POLICY must be rotating-all, fixed-one, focused-one, focused-plus-background, stress50, or stress50-full; got {other}"
        )),
    }
}

/// One jsonl sample line. Metric fields are siblings, never summed; a missing
/// component is JSON `null`, never zero pretending to be a measurement.
#[derive(Clone, Debug)]
pub struct Sample {
    pub frontend: String,
    pub n: usize,
    pub workload: Workload,
    pub elapsed_s: f64,
    pub phase: String,
    pub ready: usize,
    pub active: usize,
    pub resident_bytes: Option<u64>,
    pub peak_resident_bytes: Option<u64>,
    pub rust_allocations: Option<u64>,
    pub rust_allocated_bytes: Option<u64>,
    pub rust_live_bytes: Option<u64>,
    pub snapshot_inflight_bytes: Option<u64>,
    pub snapshot_inflight_capacity: Option<u64>,
    pub v8_used_bytes: Option<u64>,
    pub v8_total_bytes: Option<u64>,
    pub gpu_tracked_bytes: Option<u64>,
    /// Native allocator counters; null when the platform has no supported sampler.
    pub native_allocator: Option<serde_json::Value>,
}

impl Sample {
    /// Serialize as a JSON object with sibling metric fields (null when missing).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "frontend": self.frontend,
            "n": self.n,
            "workload": self.workload.as_str(),
            "elapsed_s": self.elapsed_s,
            "phase": self.phase,
            "ready": self.ready,
            "active": self.active,
            "resident_bytes": self.resident_bytes,
            "peak_resident_bytes": self.peak_resident_bytes,
            "rust_allocations": self.rust_allocations,
            "rust_allocated_bytes": self.rust_allocated_bytes,
            "rust_live_bytes": self.rust_live_bytes,
            "snapshot_inflight_bytes": self.snapshot_inflight_bytes,
            "snapshot_inflight_capacity": self.snapshot_inflight_capacity,
            "v8_used_bytes": self.v8_used_bytes,
            "v8_total_bytes": self.v8_total_bytes,
            "gpu_tracked_bytes": self.gpu_tracked_bytes,
            "native_allocator": self.native_allocator,
        })
    }
}

/// Live bench gate: `LIVE=1` and a Local launch profile.
pub fn require_live_benchmark(class: crate::ProfileClass) -> Result<(), String> {
    if std::env::var("LIVE").as_deref() != Ok("1") || class != crate::ProfileClass::Local {
        return Err("memory benchmark requires LIVE=1 and a local profile".into());
    }
    Ok(())
}
