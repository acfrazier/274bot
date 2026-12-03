//! Opt-in frontend memory benchmark harness.
//!
//! No effect unless `BOT_MEMORY_N` is set. No logging or allocation inside
//! allocator callbacks; sample fields are separate domains, never summed and
//! never equated with RSS. Qualification needs both the warmup and a tick
//! floor (the warmup in 600 ms game ticks) before observation; a missed phase
//! is terminal. Qualification rows record the rule and every bot's facts.

use crate::Play;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use api::interact::{cheat, tele_args};
use api::snapshot::WorldTile;

mod allocator;
mod config;
mod duel;
mod fleets;
mod frame_delivery;
mod phases;
mod q4_probe;
mod run_poll;
mod run_prepare;
mod run_report;
mod run_script;
mod seed;

pub use allocator::*;
pub use config::*;
pub(crate) use duel::DuelReportRetirement;
use duel::*;
use fleets::*;
pub use frame_delivery::*;
use phases::*;
use q4_probe::*;
pub(crate) use seed::*;

type RenderHeadSample<'a> = dyn FnMut(&str) -> Option<serde_json::Value> + 'a;

pub use crate::memory_startup::{
    mark_process_start, mark_startup, record_adapter, AdapterRecord, StartupMark,
};

const READY_SETTLE: Duration = Duration::from_secs(2);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// Prepared memory-benchmark run shared by panel-play and tui-play.
pub struct Run {
    pub config: Config,
    pub names: Vec<String>,
    pub vault: PathBuf,
    pub pass: String,
    frontend: &'static str,
    started: Instant,
    all_ready_since: Option<Instant>,
    all_ingame: Option<Instant>,
    qualification_complete: Option<Instant>,
    observing: Option<Instant>,
    last_sample: Option<Instant>,
    lifecycle_cycle: u64,
    stopped: bool,
    teardown: Option<Instant>,
    card: Option<ScriptCard>,
    scenario_name: Option<String>,
    /// The arm of the Luau release workload; `scenario_name` is then its base.
    luau_arm: Option<LuauGathererArm>,
    q4_frame_arm: Option<Q4FrameArm>,
    q4_frame_cell: Option<Q4FrameCell>,
    q4_bank_rows: Option<usize>,
    q4_pause_started_at: Option<Instant>,
    q4_pause_request_at: Option<Instant>,
    q4_pause_resume_requested_at: Option<Instant>,
    q4_pause_counts: Option<HashMap<String, FrameDeliveryObservation>>,
    q4_resume_counts: Option<HashMap<String, FrameDeliveryObservation>>,
    q4_stop_counts: Option<HashMap<String, FrameDeliveryObservation>>,
    /// Set from the Stop request until every slot reports Idle.
    q4_stop_requested_at: Option<Instant>,
    q4_lifecycle_events: Vec<serde_json::Value>,
    output: BufWriter<std::fs::File>,
    diagnostics: bool,
    /// Historical `BOT_MEMORY_SINGLE_RENDERER=1` only (old metadata summaries).
    pub single_renderer: bool,
    /// Requested panel draw/focus cell; TUI leaves this at [`RenderPolicy::RotatingAll`].
    pub render_policy: RenderPolicy,
    /// Explicit measurement-only slot plans, fixed before any worker starts.
    raster_plan: Option<Vec<vault::RasterMode>>,
    diagnostic_output: Option<std::fs::File>,
    qualification_output: std::fs::File,
    /// Which slots have ever been ready; a fleet failure names the rest.
    ready_latch: crate::memory_slots::ReadyLatch,
    /// The profile's game-data trust decision, serialized once on first poll.
    game_data: Option<serde_json::Value>,
    #[cfg(feature = "memory-profile")]
    work_eat_threshold_capture: Option<serde_json::Value>,
    gameplay_phases: Arc<Mutex<GameplayPhases>>,
}

/// Where non-idle seed runners get their [`nav_planner::world::NavWorld`].
/// Frontends pass [`SeedNav::FromPlay`] with `Play::world()`, so the pack is
/// decoded once; unit tests use [`SeedNav::LoadDefault`].
#[derive(Clone)]
pub enum SeedNav {
    /// Decode the default pack once for this prepare (no Play yet).
    LoadDefault,
    /// Reuse the Play-owned world as-is (`None` keeps missing-pack behavior)
    /// and its item names, which by-name inventory proofs need; a runner
    /// without them fails such a proof closed.
    FromPlay {
        world: Option<Arc<nav_planner::world::NavWorld>>,
        obj_names: Option<Arc<api::obj_names::ObjNames>>,
        map_members: bool,
    },
}

fn update_stable_all_ingame(
    all_ready_since: &mut Option<Instant>,
    all_ingame: &mut Option<Instant>,
    ready: usize,
    wanted: usize,
    now: Instant,
) {
    if ready == wanted {
        let since = *all_ready_since.get_or_insert(now);
        if all_ingame.is_none() && now.duration_since(since) >= READY_SETTLE {
            // Record when the stable interval began, not the end of the
            // settle hold.
            *all_ingame = Some(since);
        }
    } else {
        *all_ready_since = None;
    }
}

fn qualification_timestamp(workload: Workload, all_ingame: Instant, now: Instant) -> Instant {
    if workload == Workload::Idle {
        all_ingame
    } else {
        now
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        #[cfg(feature = "memory-profile")]
        for name in &self.names {
            crate::work_oracle_profile::end_window(name);
        }
        if self.q4_frame_arm.is_some() {
            clear_frame_delivery();
        }
    }
}

/// One sidecar row in a single write: token-sized writes cost a measured frame
/// inside the observed window, and one `write_all` leaves nothing buffered for
/// `process::exit` to lose.
fn write_row(file: &mut std::fs::File, value: &serde_json::Value) -> std::io::Result<()> {
    let mut line = value.to_string();
    line.push('\n');
    file.write_all(line.as_bytes())
}

#[cfg(test)]
mod tests;
