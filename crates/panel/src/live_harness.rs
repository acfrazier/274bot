//! Headed `--live` / `--smoke` watch state machine. Child of `app` so the
//! UI loop keeps process exit, presentation, focus, shot PNG write, and F12.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use frontend_core::lock_order::Mutex;

use crate::session::Session;
use crate::window::{ShotState, ShotStatus};

use capture::arm_scenario_shots;
#[cfg(feature = "scenario-luau")]
use file::{focused_slot, live_file_tick, smoke_settled};
use probes::{live_null_tick, live_stress_tick};
use script::live_script_tick;
use state::{LiveNull, LiveScript, LiveStress, SoakCapture};

pub(super) use capture::{bounded_actor_snapshot_json, bounded_snapshot_json};

#[path = "live_harness/capture.rs"]
mod capture;
#[cfg(feature = "scenario-luau")]
#[path = "live_harness/file.rs"]
mod file;
#[path = "live_harness/probes.rs"]
mod probes;
#[path = "live_harness/script.rs"]
mod script;
#[path = "live_harness/soak.rs"]
mod soak;
#[path = "live_harness/state.rs"]
mod state;

/// Headed live harnesses: legacy capacity probes, shared table scenarios, or
/// a whole-deadline Luau File scenario.
pub(super) enum LiveHarness {
    Null(LiveNull),
    Stress(LiveStress),
    Script(LiveScript),
    #[cfg(feature = "scenario-luau")]
    File(LiveFile),
}

/// Whole-deadline file scenario. The FileRun shares terminal state with the
/// copy attached to Play; this watch also enforces headed capture gates.
#[cfg(feature = "scenario-luau")]
pub(super) struct LiveFile {
    pub(super) run: frontend_core::launch::FileRun,
    pub(super) purpose: super::FilePurpose,
    pub(super) last_step: Option<(usize, usize)>,
    pub(super) saw_scene2_at: Option<Instant>,
    pub(super) receipt_verified: bool,
    pub(super) passed: bool,
    pub(super) failed: Option<String>,
}

#[cfg(feature = "scenario-luau")]
impl LiveFile {
    pub(super) fn new(run: frontend_core::launch::FileRun, purpose: super::FilePurpose) -> Self {
        Self {
            run,
            purpose,
            last_step: None,
            saw_scene2_at: None,
            receipt_verified: false,
            passed: false,
            failed: None,
        }
    }
}

/// Which legacy live harness the boot starts. File scenarios are started by
/// the panel's `Boot::File` path so they can own their evidence directory.
#[derive(Debug)]
pub(super) enum LiveBoot {
    NullRaster,
    Stress50,
    /// Same 50-head wall as [`LiveBoot::Stress50`], every member painting
    /// at 50 fps (Game + sidecar).
    Stress50Full,
    Script {
        name: String,
    },
}

fn boot_script_scenario(scenario_name: &str) -> Result<frontend_core::live::Scenario, String> {
    frontend_core::live::Scenario::try_get(scenario_name)?
        .ok_or_else(|| format!("unknown scenario {scenario_name}"))
}

fn boot_stress(session: &Session, name: &'static str) -> LiveStress {
    LiveStress {
        started: Instant::now(),
        last_announced: 0,
        passed: false,
        name,
        host: session.play_options().host().to_string(),
        port: session.play_options().port(),
    }
}

fn boot_core_deadline(
    session: &Session,
    budget: Option<Duration>,
    scenario_deadline: Duration,
) -> Option<Instant> {
    session
        .core
        .live_runner()
        .core_deadline(budget, scenario_deadline, Instant::now())
}

fn boot_script_state(
    name: String,
    budget: Option<Duration>,
    core_deadline: Option<Instant>,
) -> LiveScript {
    LiveScript {
        name,
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: budget.is_some(),
        soak_until: budget.map(|d| Instant::now() + d),
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline,
        soak_capture: if budget.is_some() {
            SoakCapture::WaitingForFinal
        } else {
            SoakCapture::NotNeeded
        },
    }
}

impl LiveBoot {
    /// Prepare the harness session and return the installed variant. `Script`
    /// arms the whole-window shot sink.
    pub(super) fn start(
        self,
        session: &mut Session,
        shots: Arc<Mutex<ShotState>>,
        shot_dir: &mut Option<PathBuf>,
    ) -> Result<LiveHarness, String> {
        match self {
            LiveBoot::NullRaster => {
                session.live_prepare_null_raster()?;
                Ok(LiveHarness::Null(LiveNull {
                    started: Instant::now(),
                    saw_scene2: false,
                    passed: false,
                }))
            }
            LiveBoot::Stress50 => {
                session.live_prepare_stress50()?;
                Ok(LiveHarness::Stress(boot_stress(session, "stress50")))
            }
            LiveBoot::Stress50Full => {
                session.live_prepare_stress50_full()?;
                Ok(LiveHarness::Stress(boot_stress(session, "stress50_full")))
            }
            LiveBoot::Script { name } => {
                let scenario_name = name.strip_prefix("script_").unwrap_or(&name);
                #[cfg(feature = "js")]
                let scenario = if session.external_core_enabled()
                    && scenario_name == frontend_core::live::external_loader_scenario_name()
                {
                    frontend_core::live::Scenario::external_loader_fixture()
                } else {
                    boot_script_scenario(scenario_name)?
                };
                #[cfg(not(feature = "js"))]
                let scenario = boot_script_scenario(scenario_name)?;
                let scenario_deadline = scenario.view().deadline();
                session.live_prepare_script(scenario)?;
                arm_scenario_shots(session, Arc::clone(&shots), shot_dir);
                let budget = frontend_core::live::budget_s_from_env();
                let core_deadline = boot_core_deadline(session, budget, scenario_deadline);
                Ok(LiveHarness::Script(boot_script_state(
                    name,
                    budget,
                    core_deadline,
                )))
            }
        }
    }
}

/// `--qualify` outer deadline. The File scenario also declares its own
/// deadline; this clock bounds the marker and hold phases.
pub(super) const QUALIFY_DEADLINE: Duration = Duration::from_secs(300);

/// Terminal whole-window shot drain: after a terminal status, the panel holds
/// exit until the render readback lands or this bound expires.
pub(super) const TERMINAL_SHOT_DRAIN: Duration = Duration::from_secs(10);

/// File `--smoke`/`--qualify` render-settle window: after the focused slot
/// reaches scene 2, the whole-window shot waits this long before render
/// readback — the slot renderer runs at one frame per second, so an immediate
/// capture may show the title or loading screen.
pub(super) const SMOKE_SETTLE: Duration = Duration::from_secs(3);

impl LiveHarness {
    pub(super) fn tick(
        &mut self,
        session: &mut Session,
        terminal_shot_status: &ShotStatus,
        shots: Option<&Mutex<ShotState>>,
        _written_shots: usize,
    ) -> Option<String> {
        match self {
            Self::Null(n) => live_null_tick(n, &session.statuses),
            Self::Stress(s) => live_stress_tick(s, &session.statuses),
            Self::Script(ls) => live_script_tick(ls, session, terminal_shot_status, shots),
            #[cfg(feature = "scenario-luau")]
            Self::File(file) => live_file_tick(file, session),
        }
    }

    pub(super) fn holds_shot_promotion(&self, _session: &Session, _now: Instant) -> bool {
        match self {
            #[cfg(feature = "scenario-luau")]
            Self::File(file)
                if matches!(
                    file.purpose,
                    super::FilePurpose::Smoke | super::FilePurpose::Qualify
                ) =>
            {
                !smoke_settled(
                    file.saw_scene2_at,
                    _now,
                    focused_slot(_session, &_session.statuses)
                        .is_some_and(|slot| slot.ingame() && slot.scene_state() == 2),
                )
            }
            _ => false,
        }
    }

    pub(super) fn failure(&self) -> Option<&str> {
        match self {
            Self::Script(live) => live.failed.as_deref(),
            #[cfg(feature = "scenario-luau")]
            Self::File(live) => live.failed.as_deref(),
            Self::Null(_) | Self::Stress(_) => None,
        }
    }

    pub(super) fn exit_pass(&self) -> bool {
        match self {
            Self::Null(live) => live.passed,
            Self::Stress(live) => live.passed,
            Self::Script(live) => live.passed,
            #[cfg(feature = "scenario-luau")]
            Self::File(live) => live.passed,
        }
    }

    #[cfg(feature = "scenario-luau")]
    pub(super) fn is_file(&self) -> bool {
        matches!(self, Self::File(_))
    }
}
