//! Headed `--live` / `--smoke` watch state machine. Child of `app` so the
//! UI loop keeps process exit, presentation, focus, shot PNG write, and F12.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use frontend_core::lock_order::Mutex;

use crate::session::Session;
use crate::window::{CaptureError, ShotState, ShotStatus};

/// Preserve the legacy request path unless the explicit process fixture is
/// active. A gated request uses that fixture's finite readback deadline.
pub(super) fn enqueue_capture(
    shots: &mut ShotState,
    label: &str,
    snapshot_json: String,
    actor: Option<String>,
) -> Result<(), CaptureError> {
    if crate::window::render_fair_capture_enabled() {
        let deadline = shots.capture_deadline(Instant::now())?;
        match actor {
            Some(actor) => shots.enqueue_for_actor_with_deadline(
                label.to_string(),
                snapshot_json,
                actor,
                deadline,
            ),
            None => shots.enqueue_with_deadline(label.to_string(), snapshot_json, deadline),
        }
    } else {
        match actor {
            Some(actor) => shots.enqueue_for_actor(label.to_string(), snapshot_json, actor),
            None => shots.enqueue(label.to_string(), snapshot_json),
        }
    }
}

/// Headed live harnesses: legacy capacity probes, shared table scenarios, or
/// a whole-deadline Luau File scenario.
pub(super) enum LiveHarness {
    Null(LiveNull),
    Stress(LiveStress),
    Script(LiveScript),
    #[cfg(feature = "scenario-luau")]
    File(LiveFile),
}

/// Headed `null_raster` harness state. `started` is the 120s login clock.
pub(super) struct LiveNull {
    pub(super) started: Instant,
    pub(super) saw_scene2: bool,
    pub(super) passed: bool,
}

/// Headed `stress50` / `stress50_full` harness. `started` is the 600s
/// login clock. `name` is the `--live` token used in PASS/FAIL lines.
pub(super) struct LiveStress {
    pub(super) started: Instant,
    pub(super) last_announced: u8,
    pub(super) passed: bool,
    pub(super) name: &'static str,
    pub(super) host: String,
    pub(super) port: u16,
}

/// Headed `script_<name>` watch. The shared `ScenarioRunner` lives on the
/// `Session` (the slot thread ticks it); this struct only mirrors the
/// last-reported step for progress lines and latches the terminal state.
/// PASS → the caller exits 0; FAIL → exit 1. A terminal shot holds either
/// exit until the capture writes (or [`TERMINAL_SHOT_DRAIN`] lapses).
/// `BUDGET_S` soak: print PASS but do not latch `passed` until the budget
/// elapses, so the window stays up.
pub(super) struct LiveScript {
    pub(super) name: String,
    pub(super) passed: bool,
    pub(super) failed: Option<String>,
    pub(super) last_step: Option<(usize, usize)>,
    /// Terminal-shot drain: the instant the runner first reported a
    /// terminal status while a shot was armed. The watch keeps pumping
    /// (returning `None`) until the shot writes or [`TERMINAL_SHOT_DRAIN`]
    /// lapses, so the screenshot lands before the process exits.
    pub(super) drain_started: Option<Instant>,
    /// `BUDGET_S` set: keep the window after proof PASS until `soak_until`.
    pub(super) soak: bool,
    pub(super) soak_until: Option<Instant>,
    pub(super) announced_pass: bool,
    /// A native-core terminal decision has issued its one current capture.
    /// This prevents the write frame from re-arming the same label again.
    pub(super) native_failure_capture_requested: bool,
    /// Headed clean-stop recapture has issued its one post-Idle request.
    /// Later frames must observe Requested → Written without re-enqueueing.
    pub(super) clean_stop_capture_requested: bool,
    /// Separate wall-clock ceiling when scenario PASS arrives before the
    /// full shared core qualifies. `None` for every ordinary panel run.
    pub(super) core_deadline: Option<Instant>,
    /// Bounded post-PASS evidence. Soak runs take one fresh checkpoint after
    /// the initial proof and one final readback at the budget deadline.
    pub(super) soak_capture: SoakCapture,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SoakCapture {
    NotNeeded,
    PostPass {
        label: String,
        started: Option<Instant>,
    },
    WaitingForFinal,
    Final {
        label: String,
        started: Option<Instant>,
    },
    Complete,
}

pub(super) const SOAK_POSTPASS_SUFFIX: &str = "-postpass";
pub(super) const SOAK_FINAL_SUFFIX: &str = "-soak-final";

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
                Ok(LiveHarness::Stress(LiveStress {
                    started: Instant::now(),
                    last_announced: 0,
                    passed: false,
                    name: "stress50",
                    host: session.play_options().host().to_string(),
                    port: session.play_options().port(),
                }))
            }
            LiveBoot::Stress50Full => {
                session.live_prepare_stress50_full()?;
                Ok(LiveHarness::Stress(LiveStress {
                    started: Instant::now(),
                    last_announced: 0,
                    passed: false,
                    name: "stress50_full",
                    host: session.play_options().host().to_string(),
                    port: session.play_options().port(),
                }))
            }
            LiveBoot::Script { name } => {
                let scenario_name = name.strip_prefix("script_").unwrap_or(&name);
                #[cfg(feature = "js")]
                let scenario = if session.external_core_enabled()
                    && scenario_name == frontend_core::live::external_loader_scenario_name()
                {
                    frontend_core::live::Scenario::external_loader_fixture()
                } else {
                    frontend_core::live::Scenario::try_get(scenario_name)?
                        .ok_or_else(|| format!("unknown scenario {scenario_name}"))?
                };
                #[cfg(not(feature = "js"))]
                let scenario = frontend_core::live::Scenario::try_get(scenario_name)?
                    .ok_or_else(|| format!("unknown scenario {scenario_name}"))?;
                let scenario_deadline = scenario.view().deadline();
                session.live_prepare_script(scenario)?;
                arm_scenario_shots(session, Arc::clone(&shots), shot_dir);
                let budget = frontend_core::live::budget_s_from_env();
                let core_deadline = session.core.live_runner().core_deadline(
                    budget,
                    scenario_deadline,
                    Instant::now(),
                );
                Ok(LiveHarness::Script(LiveScript {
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
                }))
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

/// File `--smoke`/`--qualify` render-settle predicate: the scene2 shot request
/// reaches render readback only once the focused slot has held scene 2 for
/// [`SMOKE_SETTLE`] (wall-clock, so the slot's 1 fps renderer has rasterized
/// the world) and is still ingame. `saw_scene2_at` is set when the live File
/// watch first observes scene 2.
#[cfg(feature = "scenario-luau")]
pub(super) fn smoke_settled(saw_scene2_at: Option<Instant>, now: Instant, ingame: bool) -> bool {
    match saw_scene2_at {
        Some(t) => ingame && now.saturating_duration_since(t) >= SMOKE_SETTLE,
        None => false,
    }
}

/// Headed watch: wait until both slots are scene 2, print RSS/counters, PASS.
/// Does **not** freeze-assert (operator may click the rail). Null freeze is
/// the headless `e2e` twin.
pub(super) fn live_null_tick(
    live: &mut LiveNull,
    statuses: &frontend_core::StatusBuf,
) -> Option<String> {
    if live.passed {
        return None;
    }
    let ready = statuses
        .iter()
        .filter(|status| status.ingame() && status.scene_state() == 2)
        .count();
    if ready < 2 {
        if live.started.elapsed() >= Duration::from_secs(120) {
            return Some(format!(
                "live null_raster: {ready}/2 slot(s) ingame scene 2 after 120s"
            ));
        }
        return None;
    }
    let rss = frontend_core::live::process_rss_kib();
    let Some(test2) = statuses.get("test2") else {
        return Some("live null_raster: missing test2".into());
    };
    let Some(test) = statuses.get("test") else {
        return Some("live null_raster: missing test".into());
    };
    println!("live null_raster: rss={rss}");
    println!(
        "live null_raster test2 bytes={}/{}",
        test2.bytes_in(),
        test2.bytes_out()
    );
    println!(
        "live null_raster test  bytes={}/{}",
        test.bytes_in(),
        test.bytes_out()
    );
    println!("PASS: live null_raster");
    live.saw_scene2 = true;
    live.passed = true;
    None
}

/// Headed watch: count Clients that are up — every slot is a full Client,
/// so "up" is `ingame && scene_state==2` for all of them. Announce 1, 10,
/// then 50. At 50 print PASS (with RSS) and stay open. Timeout 600s. Does
/// **not** freeze-assert (operator may click). Does **not** fail on RSS
/// magnitude — `stress50` is the release RAM check; `stress50_full` is
/// the same wall with every renderer at 50 fps.
pub(super) fn live_stress_tick(
    live: &mut LiveStress,
    statuses: &frontend_core::StatusBuf,
) -> Option<String> {
    if live.passed {
        return None;
    }
    let name = live.name;
    let n = statuses.iter().filter(|status| status.is_up()).count();
    if n >= 1 && live.last_announced < 1 {
        println!("live {name}: 1/50 up");
        live.last_announced = 1;
    }
    if n >= 10 && live.last_announced < 10 {
        println!("live {name}: 10/50 up");
        live.last_announced = 10;
    }
    if n >= 50 {
        let rss = frontend_core::live::process_rss_kib();
        let workers = client::io::OnDemand::live_workers_for(&live.host, live.port);
        let tcp = frontend_core::live::count_tcp_to(&live.host, live.port);
        let tcp_s = tcp.map(|c| c.to_string()).unwrap_or_else(|| "?".into());
        println!("PASS: live {name} rss={rss} up={n}/50 ondemand={workers} tcp={tcp_s}");
        live.last_announced = 50;
        live.passed = true;
        return None;
    }
    if live.started.elapsed() >= Duration::from_secs(600) {
        return Some(format!("live {name}: {n}/50 up after 600s"));
    }
    None
}

pub(super) fn pair_terminal_actor_names(session: &Session) -> Option<(String, String)> {
    let runner = session.core.live_runner();
    let a = runner.profile_name()?;
    let b = runner.companion_profile_name(0)?;
    if a.is_empty() || b.is_empty() || a == b {
        None
    } else {
        Some((a, b))
    }
}

pub(super) fn pair_shot_labels(base: &str, a: &str, b: &str) -> [String; 2] {
    [format!("{base}-{a}"), format!("{base}-{b}")]
}

fn with_bounded_pair_labels<T>(
    base: &str,
    actors: [&str; 2],
    use_labels: impl FnOnce([&str; 2]) -> T,
) -> Result<T, CaptureError> {
    let mut bytes = [[0_u8; crate::window::CAPTURE_NAME_BYTES]; 2];
    let mut lengths = [0; 2];
    for ((buffer, length), actor) in bytes.iter_mut().zip(&mut lengths).zip(actors) {
        *length = base
            .len()
            .checked_add(1)
            .and_then(|length| length.checked_add(actor.len()))
            .filter(|length| *length <= buffer.len())
            .ok_or(CaptureError::TooLarge)?;
        buffer[..base.len()].copy_from_slice(base.as_bytes());
        buffer[base.len()] = b'-';
        buffer[base.len() + 1..*length].copy_from_slice(actor.as_bytes());
    }
    let labels = [
        std::str::from_utf8(&bytes[0][..lengths[0]]).map_err(|_| CaptureError::Io)?,
        std::str::from_utf8(&bytes[1][..lengths[1]]).map_err(|_| CaptureError::Io)?,
    ];
    Ok(use_labels(labels))
}

#[cfg(test)]
std::thread_local! {
    pub(super) static ACTOR_SNAPSHOT_SERIALIZATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(super) fn actor_snapshot_json(
    actor: &str,
    snapshot: &api::snapshot::GameSnapshot,
) -> Result<String, String> {
    #[cfg(test)]
    ACTOR_SNAPSHOT_SERIALIZATIONS.with(|count| count.set(count.get() + 1));
    let mut value = serde_json::to_value(snapshot).map_err(|error| error.to_string())?;
    if let Some(object) = value.as_object_mut() {
        object.insert("actor".into(), serde_json::Value::String(actor.to_string()));
    }
    serde_json::to_string_pretty(&value).map_err(|error| error.to_string())
}

struct CaptureJsonWriter {
    bytes: Vec<u8>,
    length: usize,
    maximum: usize,
    counting: bool,
    exceeded: bool,
}

impl std::io::Write for CaptureJsonWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let next = self.length.checked_add(bytes.len());
        let Some(next) = next.filter(|next| *next <= self.maximum) else {
            self.exceeded = true;
            return Err(std::io::ErrorKind::FileTooLarge.into());
        };
        if !self.counting {
            self.bytes.extend_from_slice(bytes);
        }
        self.length = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Serialize the accepted actor snapshot without a full intermediate Value.
/// Count first, then allocate exactly the admitted bytes while old JSON is live.
pub(super) fn bounded_actor_snapshot_json(
    actor: &str,
    snapshot: &api::snapshot::GameSnapshot,
    maximum: usize,
) -> Result<String, crate::window::CaptureError> {
    use crate::window::CaptureError;

    if actor.len() > 256 {
        return Err(CaptureError::TooLarge);
    }
    #[derive(serde::Serialize)]
    struct ActorSnapshot<'a> {
        #[serde(flatten)]
        snapshot: &'a api::snapshot::GameSnapshot,
        actor: &'a str,
    }
    let snapshot = ActorSnapshot { snapshot, actor };
    #[cfg(test)]
    ACTOR_SNAPSHOT_SERIALIZATIONS.with(|count| count.set(count.get() + 1));
    bounded_snapshot_json(&snapshot, maximum)
}

/// Two-pass bounded serialization shared by plain and actor-tagged snapshots.
pub(super) fn bounded_snapshot_json<T: serde::Serialize + ?Sized>(
    snapshot: &T,
    maximum: usize,
) -> Result<String, CaptureError> {
    let mut writer = CaptureJsonWriter {
        bytes: Vec::new(),
        length: 0,
        maximum,
        counting: true,
        exceeded: false,
    };
    if serde_json::to_writer_pretty(&mut writer, snapshot).is_err() {
        return Err(if writer.exceeded {
            CaptureError::TooLarge
        } else {
            CaptureError::Io
        });
    }
    writer
        .bytes
        .try_reserve_exact(writer.length)
        .map_err(|_| CaptureError::TooLarge)?;
    if writer.bytes.capacity() > maximum {
        return Err(CaptureError::TooLarge);
    }
    writer.maximum = writer.length;
    writer.length = 0;
    writer.counting = false;
    if serde_json::to_writer_pretty(&mut writer, snapshot).is_err() {
        return Err(if writer.exceeded {
            CaptureError::TooLarge
        } else {
            CaptureError::Io
        });
    }
    String::from_utf8(writer.bytes).map_err(|_| CaptureError::Io)
}

pub(super) fn pair_terminal_shot_status(
    shots: &ShotState,
    labels: &[impl AsRef<str>],
) -> ShotStatus {
    if labels.is_empty() {
        return ShotStatus::Missing;
    }
    let mut pending = ShotStatus::Written;
    for label in labels {
        match shots.status(label.as_ref()) {
            failed @ (ShotStatus::Failed(_) | ShotStatus::FailedCapture(_)) => return failed,
            ShotStatus::Missing => return ShotStatus::Missing,
            ShotStatus::Written => {}
            other => pending = other,
        }
    }
    pending
}

/// Request current scene2 snapshots for each distinct pair actor. Skip
/// title-screen / missing views so an early snapshot cannot stand in for
/// terminal world proof. Capture failure stays FAIL.
pub(super) fn enqueue_pair_terminal_shots(
    session: &Session,
    shots: &Mutex<ShotState>,
    base_label: &str,
) {
    let Some((a, b)) = pair_terminal_actor_names(session) else {
        return;
    };
    if crate::window::render_fair_capture_enabled() {
        let result = with_bounded_pair_labels(base_label, [&a, &b], |labels| {
            for (actor, label) in [&a, &b].into_iter().zip(labels) {
                let ready = session
                    .core
                    .with_slot_snapshot(actor, |snapshot| {
                        snapshot.ingame() && snapshot.scene_state() == 2
                    })
                    .unwrap_or(false);
                if !ready {
                    continue;
                }
                let mut shots = shots.lock().unwrap();
                if matches!(shots.status(label), ShotStatus::Missing) {
                    if let Err(error) = shots.enqueue_bounded_actor_request(label, actor) {
                        let _ = shots.mark_failed_capture(label, error);
                    }
                }
            }
        });
        if let Err(error) = result {
            let _ = shots.lock().unwrap().mark_failed_capture(base_label, error);
        }
        return;
    }
    let labels = pair_shot_labels(base_label, &a, &b);
    let requests = {
        [&a, &b]
            .into_iter()
            .zip(labels.iter())
            .filter_map(|(name, label)| {
                let json = session
                    .core
                    .with_slot_snapshot(name, |snapshot| {
                        if !snapshot.ingame() || snapshot.scene_state() != 2 {
                            return None;
                        }
                        actor_snapshot_json(name, snapshot).ok()
                    })
                    .flatten()?;
                Some((label.as_str(), name.to_string(), json))
            })
            .collect::<Vec<_>>()
    };
    let mut shots = shots.lock().unwrap();
    for (label, actor, json) in requests {
        if matches!(shots.status(label), ShotStatus::Missing) {
            if let Err(error) = enqueue_capture(&mut shots, label, json, Some(actor)) {
                shots.mark_failed(label, &error.to_string());
            }
        }
    }
}

#[cfg(feature = "js")]
/// Post-run (or failure) capture of the owned external actor at scene 2.
/// Prerequisite fixture writes use a distinct label and cannot discharge this.
pub(super) fn enqueue_external_terminal_shot(
    session: &Session,
    shots: &Mutex<ShotState>,
    label: &str,
) {
    let Some(name) = session.core.live_runner().external_loader_account() else {
        return;
    };
    if crate::window::render_fair_capture_enabled() {
        let ready = session
            .core
            .with_slot_snapshot(&name, |snapshot| {
                snapshot.ingame() && snapshot.scene_state() == 2
            })
            .unwrap_or(false);
        if ready {
            let mut shots = shots.lock().unwrap();
            if matches!(shots.status(label), ShotStatus::Missing) {
                if let Err(error) = shots.enqueue_bounded_actor_request(label, &name) {
                    let _ = shots.mark_failed_capture(label, error);
                }
            }
        }
        return;
    }
    let json = session
        .core
        .with_slot_snapshot(&name, |snapshot| {
            if !snapshot.ingame() || snapshot.scene_state() != 2 {
                return None;
            }
            actor_snapshot_json(&name, snapshot).ok()
        })
        .flatten();
    let Some(json) = json else {
        return;
    };
    let mut shots = shots.lock().unwrap();
    if matches!(shots.status(label), ShotStatus::Missing) {
        if let Err(error) = enqueue_capture(&mut shots, label, json, None) {
            shots.mark_failed(label, &error.to_string());
        }
    }
}

/// Re-arm a completed single-actor terminal capture for a later native-core
/// decision, pairing that failure with the current scene instead of the old image.
/// Re-request the headed terminal capture after Idle so the PNG can show
/// BoneBurier v2 paint, script Idle, and the clean self-stop reason.
/// Fail closed when the current focused view is not `ingame && scene_state == 2`
/// so an earlier pre-Idle PNG cannot discharge the recapture.
pub(super) fn enqueue_fresh_terminal_shot(
    session: &Session,
    shots: &Mutex<ShotState>,
    label: &str,
) -> Result<(), String> {
    if crate::window::render_fair_capture_enabled() {
        let result = match session.focused_name() {
            Some(actor) => {
                let ready = session
                    .core
                    .with_slot_snapshot(&actor, |snapshot| {
                        snapshot.ingame() && snapshot.scene_state() == 2
                    })
                    .unwrap_or(false);
                if ready {
                    shots
                        .lock()
                        .unwrap()
                        .enqueue_bounded_actor_request(label, &actor)
                } else {
                    Err(CaptureError::InvalidScene)
                }
            }
            None => Err(CaptureError::StaleHead),
        };
        if let Err(error) = result {
            let _ = shots.lock().unwrap().fail_capture_label(label, error);
        }
        return result.map_err(|error| error.to_string());
    }
    let current = (|| {
        let actor = session
            .focused_name()
            .ok_or_else(|| "fresh terminal capture has no focused actor".to_string())?;
        session
            .core
            .with_slot_snapshot(&actor, |snapshot| {
                if !snapshot.ingame() || snapshot.scene_state() != 2 {
                    return Err(
                        "fresh terminal capture requires a current ingame scene-2 snapshot".into(),
                    );
                }
                actor_snapshot_json(&actor, snapshot)
            })
            .ok_or_else(|| "fresh terminal capture has no current snapshot".to_string())?
    })();
    let mut shots = shots.lock().unwrap();
    match current {
        Ok(json) => enqueue_capture(&mut shots, label, json, None).map_err(|error| {
            let message = error.to_string();
            shots.mark_failed(label, &message);
            message
        }),
        Err(error) => {
            shots.fail_labels(&[label.to_string()], &error);
            Err(error)
        }
    }
}

/// One-shot post-Idle recapture. Wait for the original labeled shot to
/// reach Written, then re-arm exactly once from a current scene-2 snapshot
/// and reset only the capture drain window.
pub(super) fn request_clean_stop_capture(
    live: &mut LiveScript,
    session: &Session,
    shots: Option<&Mutex<ShotState>>,
    terminal_shot: Option<&str>,
) -> Result<(), String> {
    if live.clean_stop_capture_requested {
        return Ok(());
    }
    let (Some(shots), Some(label)) = (shots, terminal_shot) else {
        return Ok(());
    };
    if !matches!(shots.lock().unwrap().status(label), ShotStatus::Written) {
        return Ok(());
    }
    live.clean_stop_capture_requested = true;
    live.drain_started = None;
    enqueue_fresh_terminal_shot(session, shots, label)
}

pub(super) fn enqueue_current_terminal_shot(
    session: &Session,
    shots: &Mutex<ShotState>,
    label: &str,
) {
    if crate::window::render_fair_capture_enabled() {
        let result = match session.focused_name() {
            Some(actor) => {
                let ready = session
                    .core
                    .with_slot_snapshot(&actor, |snapshot| {
                        snapshot.ingame() && snapshot.scene_state() == 2
                    })
                    .unwrap_or(false);
                let mut shots = shots.lock().unwrap();
                if !ready {
                    Err(CaptureError::InvalidScene)
                } else if matches!(shots.status(label), ShotStatus::Written) {
                    shots.enqueue_bounded_actor_request(label, &actor)
                } else {
                    Ok(())
                }
            }
            None => Err(CaptureError::StaleHead),
        };
        if let Err(error) = result {
            let _ = shots.lock().unwrap().fail_capture_label(label, error);
        }
        return;
    }
    let current = (|| {
        let actor = session
            .focused_name()
            .ok_or_else(|| "native failure capture has no focused actor".to_string())?;
        session
            .core
            .with_slot_snapshot(&actor, |snapshot| {
                if !snapshot.ingame() || snapshot.scene_state() != 2 {
                    return Err(
                        "native failure capture requires a current ingame scene-2 snapshot".into(),
                    );
                }
                actor_snapshot_json(&actor, snapshot)
            })
            .ok_or_else(|| "native failure capture has no current snapshot".to_string())?
    })();
    let mut shots = shots.lock().unwrap();
    match current {
        Ok(json) if matches!(shots.status(label), ShotStatus::Written) => {
            if let Err(error) = enqueue_capture(&mut shots, label, json, None) {
                shots.mark_failed(label, &error.to_string());
            }
        }
        Ok(_) => {}
        Err(error) => {
            // The earlier image remains historical evidence on disk, but may
            // not discharge the current failure capture when its scene is gone.
            shots.fail_labels(&[label.to_string()], &error);
        }
    }
}

/// Enqueue one fresh bounded soak readback. Pair and external runs retain
/// their actor ownership rules; ordinary scenarios use the current focused
/// scene-2 snapshot. No request is made unless the label is still missing.
pub(super) fn enqueue_soak_capture(session: &Session, shots: &Mutex<ShotState>, label: &str) {
    if !matches!(shots.lock().unwrap().status(label), ShotStatus::Missing) {
        return;
    }
    let runner = session.core.live_runner();
    if runner.pair_core_configured() {
        enqueue_pair_terminal_shots(session, shots, label);
        return;
    }
    #[cfg(feature = "js")]
    if runner.external_loader_configured() {
        enqueue_external_terminal_shot(session, shots, label);
        return;
    }
    let Some(actor) = session.focused_name() else {
        return;
    };
    if crate::window::render_fair_capture_enabled() {
        let ready = session
            .core
            .with_slot_snapshot(&actor, |snapshot| {
                snapshot.ingame() && snapshot.scene_state() == 2
            })
            .unwrap_or(false);
        if ready {
            let mut shots = shots.lock().unwrap();
            if let Err(error) = shots.enqueue_bounded_actor_request(label, &actor) {
                let _ = shots.mark_failed_capture(label, error);
            }
        }
        return;
    }
    let json = session
        .core
        .with_slot_snapshot(&actor, |snapshot| {
            if !snapshot.ingame() || snapshot.scene_state() != 2 {
                return None;
            }
            actor_snapshot_json(&actor, snapshot).ok()
        })
        .flatten();
    if let Some(json) = json {
        let mut shots = shots.lock().unwrap();
        if let Err(error) = enqueue_capture(&mut shots, label, json, None) {
            shots.mark_failed(label, &error.to_string());
        }
    }
}

pub(super) fn soak_capture_status(session: &Session, shots: &ShotState, label: &str) -> ShotStatus {
    if session.core.live_runner().pair_core_configured() {
        if let Some((a, b)) = pair_terminal_actor_names(session) {
            if crate::window::render_fair_capture_enabled() {
                return with_bounded_pair_labels(label, [&a, &b], |labels| {
                    pair_terminal_shot_status(shots, &labels)
                })
                .unwrap_or_else(ShotStatus::FailedCapture);
            }
            return pair_terminal_shot_status(shots, &pair_shot_labels(label, &a, &b));
        }
    }
    shots.status(label)
}

pub(super) fn request_native_failure_capture(
    live: &mut LiveScript,
    session: &Session,
    shots: Option<&Mutex<ShotState>>,
    terminal_shot: Option<&str>,
) {
    if live.native_failure_capture_requested {
        return;
    }
    // A prerequisite terminal shot may have consumed its drain while the
    // shared core was still pending. The native terminal decision gets a
    // fresh bounded window, without extending the gameplay deadline.
    live.native_failure_capture_requested = true;
    live.drain_started = None;
    if let (Some(shots), Some(label)) = (shots, terminal_shot) {
        enqueue_current_terminal_shot(session, shots, label);
    }
}

pub(super) fn hold_script_terminal_shot(
    live: &mut LiveScript,
    session: &Session,
    terminal_shot: Option<&str>,
    fallback: &ShotStatus,
    shots: Option<&Mutex<ShotState>>,
) -> Result<bool, String> {
    let owned;
    let mut pair_labels: Option<[String; 2]> = None;
    let runner = session.core.live_runner();
    if crate::window::render_fair_capture_enabled() && runner.pair_core_configured() {
        if let (Some(shots), Some(label)) = (shots, terminal_shot) {
            enqueue_pair_terminal_shots(session, shots, label);
            if let Some((a, b)) = pair_terminal_actor_names(session) {
                return with_bounded_pair_labels(label, [&a, &b], |labels| {
                    let mut shots = shots.lock().unwrap();
                    let status = pair_terminal_shot_status(&shots, &labels);
                    let result = hold_terminal_shot(live, Some(label), &status);
                    if let Err(error) = &result {
                        shots.fail_labels(&labels, error);
                    }
                    result
                })
                .map_err(|error| format!("terminal pair capture refused: {error}"))?;
            }
        }
    }
    let status = match (shots, terminal_shot, runner.pair_core_configured()) {
        (Some(shots), Some(label), true) => {
            enqueue_pair_terminal_shots(session, shots, label);
            match pair_terminal_actor_names(session) {
                Some((a, b)) => {
                    let labels = pair_shot_labels(label, &a, &b);
                    owned = pair_terminal_shot_status(&shots.lock().unwrap(), &labels);
                    pair_labels = Some(labels);
                    &owned
                }
                None => fallback,
            }
        }
        #[cfg(feature = "js")]
        (Some(shots), _, false)
            if runner.external_loader_configured()
                && runner.external_loader_needs_terminal_hold() =>
        {
            let label = frontend_core::live::external_loader_terminal_shot();
            enqueue_external_terminal_shot(session, shots, label);
            owned = shots.lock().unwrap().status(label);
            if !matches!(owned, ShotStatus::Missing) {
                runner.note_external_loader_capture_requested();
            }
            return hold_terminal_shot(live, Some(label), &owned);
        }
        (Some(shots), Some(label), _) => {
            // `ui_frame` snapshots the status before `live_script_tick`. A
            // native-core failure may re-arm a previously Written shot above,
            // so the caller's fallback can describe the old capture. Re-read
            // the ledger after the request to hold for the new capture.
            owned = shots.lock().unwrap().status(label);
            &owned
        }
        _ => fallback,
    };
    let result = hold_terminal_shot(live, terminal_shot, status);
    if let (Err(error), Some(shots), Some(labels)) = (&result, shots, pair_labels) {
        shots.lock().unwrap().fail_labels(&labels, error);
    }
    result
}

/// Hold a terminal-shot exit until `pump_shots` writes. The drain remains
/// bounded, but a terminal PASS may not turn a missing requested pair into
/// success when the bound lapses.
pub(super) fn hold_terminal_shot(
    live: &mut LiveScript,
    label: Option<&str>,
    status: &ShotStatus,
) -> Result<bool, String> {
    let Some(label) = label else {
        return Ok(false);
    };
    match status {
        ShotStatus::Written => return Ok(false),
        ShotStatus::Failed(error) => {
            return Err(format!("terminal shot {label} failed: {error}"));
        }
        ShotStatus::FailedCapture(error) => {
            return Err(format!("terminal shot {label} failed: {error}"));
        }
        ShotStatus::Missing
        | ShotStatus::Requested
        | ShotStatus::ReadbackPending
        | ShotStatus::WritePending => {}
    }
    if live
        .drain_started
        .is_some_and(|t0| t0.elapsed() >= TERMINAL_SHOT_DRAIN)
    {
        return Err(format!(
            "terminal shot {label} was not written within {}s (capture stage: {status:?})",
            TERMINAL_SHOT_DRAIN.as_secs(),
        ));
    }
    // The frame the terminal status is first seen: the request may have
    // landed after `pump_shots` ran, so the write needs another frame.
    live.drain_started.get_or_insert_with(Instant::now);
    Ok(true)
}

/// Advance the two extra captures required by `BUDGET_S`. The state machine
/// is driven once per UI frame, with the same bounded drain as terminal shots.
pub(super) fn soak_capture_tick(
    live: &mut LiveScript,
    session: &Session,
    shots: &Mutex<ShotState>,
    terminal_shot: Option<&str>,
) -> Result<bool, String> {
    let base = terminal_shot.unwrap_or(&live.name);
    match &mut live.soak_capture {
        SoakCapture::PostPass { label, started } => {
            enqueue_soak_capture(session, shots, label);
            let status = soak_capture_status(session, &shots.lock().unwrap(), label);
            match status {
                ShotStatus::Written => {
                    println!("[panel] soak checkpoint {label} written");
                    live.soak_capture = SoakCapture::WaitingForFinal;
                    live.drain_started = None;
                    Ok(true)
                }
                ShotStatus::Failed(error) => {
                    Err(format!("soak checkpoint {label} failed: {error}"))
                }
                ShotStatus::FailedCapture(error) => {
                    Err(format!("soak checkpoint {label} failed: {error}"))
                }
                _ => {
                    let t0 = started.get_or_insert_with(Instant::now);
                    if t0.elapsed() >= TERMINAL_SHOT_DRAIN {
                        Err(format!(
                            "soak checkpoint {label} was not written within {}s",
                            TERMINAL_SHOT_DRAIN.as_secs()
                        ))
                    } else {
                        Ok(true)
                    }
                }
            }
        }
        SoakCapture::WaitingForFinal => {
            if live
                .soak_until
                .is_some_and(|deadline| Instant::now() < deadline)
            {
                return Ok(true);
            }
            let label = format!("{base}{SOAK_FINAL_SUFFIX}");
            enqueue_soak_capture(session, shots, &label);
            live.soak_capture = SoakCapture::Final {
                label,
                started: None,
            };
            Ok(true)
        }
        SoakCapture::Final { label, started } => {
            enqueue_soak_capture(session, shots, label);
            let status = soak_capture_status(session, &shots.lock().unwrap(), label);
            match status {
                ShotStatus::Written => {
                    println!("[panel] soak final readback {label} written");
                    live.soak_capture = SoakCapture::Complete;
                    Ok(false)
                }
                ShotStatus::Failed(error) => {
                    Err(format!("soak final readback {label} failed: {error}"))
                }
                ShotStatus::FailedCapture(error) => {
                    Err(format!("soak final readback {label} failed: {error}"))
                }
                _ => {
                    let t0 = started.get_or_insert_with(Instant::now);
                    if t0.elapsed() >= TERMINAL_SHOT_DRAIN {
                        Err(format!(
                            "soak final readback {label} was not written within {}s",
                            TERMINAL_SHOT_DRAIN.as_secs()
                        ))
                    } else {
                        Ok(true)
                    }
                }
            }
        }
        SoakCapture::NotNeeded | SoakCapture::Complete => Ok(false),
    }
}

#[cfg(test)]
pub(super) fn script_failure_scenario(live_name: &str, evidence_scenario: Option<&str>) -> String {
    evidence_scenario.map(str::to_owned).unwrap_or_else(|| {
        live_name
            .strip_prefix("script_")
            .unwrap_or(live_name)
            .to_string()
    })
}

/// Headed script watch: mirror the shared frontend-core runner each frame.
/// PASS prints the JSON evidence record and latches `passed` (the caller
/// exits 0); FAIL prints the record and returns the message (exit 1).
/// When the runner armed a terminal shot, either outcome holds until the
/// capture writes (or [`TERMINAL_SHOT_DRAIN`] lapses).
pub(super) fn live_script_tick(
    live: &mut LiveScript,
    session: &mut Session,
    terminal_shot_status: &ShotStatus,
    shots: Option<&Mutex<ShotState>>,
) -> Option<String> {
    if live.passed || live.failed.is_some() {
        return None;
    }
    let now = Instant::now();
    #[cfg(feature = "js")]
    {
        session
            .core
            .live_runner()
            .note_external_loader_prerequisite();
        session.core.pump_live_external_loader(
            &mut session.scripts,
            &mut session.script_sel,
            &session.statuses,
            now,
        );
    }
    let runner = session.core.live_runner();
    let status = runner.status();
    let evidence = runner.evidence_json();
    let terminal_shot = runner.terminal_shot();

    #[cfg(feature = "js")]
    {
        // A failed proof still owns its execution. Stop must reach its bounded
        // outcome before a terminal capture or scenario failure can exit the host.
        if runner.external_loader_cleanup_pending() {
            return None;
        }
        if let Some(shots) = shots {
            if runner.external_loader_needs_terminal_hold()
                || runner.external_loader_terminal_capture_due()
            {
                let label = frontend_core::live::external_loader_terminal_shot();
                enqueue_external_terminal_shot(session, shots, label);
                let issued = !matches!(shots.lock().unwrap().status(label), ShotStatus::Missing);
                if issued {
                    runner.note_external_loader_capture_requested();
                } else if runner.external_loader_terminal_capture_due() {
                    runner.fail_external_loader(
                        "external loader terminal capture without ingame && scene_state == 2",
                    );
                }
            }
        }
    }
    let decision = runner.watch_decision(live.core_deadline, now);
    #[cfg(feature = "js")]
    let live_line = || {
        decision
            .external_record()
            .or(evidence.as_deref())
            .unwrap_or("")
    };
    #[cfg(not(feature = "js"))]
    let live_line = || evidence.as_deref().unwrap_or("");
    let proof_name = live.name.clone();
    let emit_proof = |ok: bool| {
        decision.for_each_record(|tag, witness| {
            if ok {
                println!("{tag}: {proof_name} {witness}");
            } else {
                eprintln!("{tag}: {proof_name} {witness}");
            }
        });
    };

    // Preparation can fail before the scenario runner receives its first
    // client tick. Only producer-marked terminal asset failures end the run.
    if let Some(message) = session.core.live_terminal_startup_failure() {
        emit_proof(false);
        eprintln!(
            "FAIL: live {} {}",
            live.name,
            runner.failure_record(&live.name, &message)
        );
        live.failed = Some(message.clone());
        return Some(message);
    }

    if let Some(message) = decision.catalog().failure_message().map(str::to_owned) {
        request_native_failure_capture(live, session, shots, terminal_shot);
        match hold_script_terminal_shot(live, session, terminal_shot, terminal_shot_status, shots) {
            Ok(true) => return None,
            Err(error) => eprintln!("[panel] {error}"),
            Ok(false) => {}
        }
        emit_proof(false);
        eprintln!(
            "FAIL: live {} {}",
            live.name,
            runner.failure_record(&live.name, &message)
        );
        live.failed = Some(message.clone());
        return Some(message);
    }
    if let Some(message) = decision.pair().failure_message().map(str::to_owned) {
        match hold_script_terminal_shot(live, session, terminal_shot, terminal_shot_status, shots) {
            Ok(true) => return None,
            Err(error) => eprintln!("[panel] {error}"),
            Ok(false) => {}
        }
        emit_proof(false);
        eprintln!("FAIL: live {} {}", live.name, live_line());
        live.failed = Some(message.clone());
        return Some(message);
    }
    #[cfg(feature = "js")]
    if let Some(message) = decision.external().failure_message().map(str::to_owned) {
        match hold_script_terminal_shot(live, session, terminal_shot, terminal_shot_status, shots) {
            Ok(true) => return None,
            Err(error) => eprintln!("[panel] {error}"),
            Ok(false) => {}
        }
        emit_proof(false);
        eprintln!("FAIL: live {} {}", live.name, live_line());
        live.failed = Some(message.clone());
        return Some(message);
    }

    match status {
        Some(frontend_core::live::RunnerStatus::Passed) => {
            let mut grace = session.live_script_stop_wait_started;
            let wait_script_stop = runner.wait_script_stop();
            let focused = session.focused_name();
            let hold = decision.pass_hold(
                wait_script_stop,
                |needle| {
                    focused.as_deref().is_some_and(|profile| {
                        session.core.live_script_self_stop_observed(profile, needle)
                    })
                },
                &mut grace,
                now,
            );
            session.live_script_stop_wait_started = grace;
            match hold.kind() {
                frontend_core::live::PassHoldKind::Core
                | frontend_core::live::PassHoldKind::CleanStop => return None,
                frontend_core::live::PassHoldKind::TimedOut => {
                    let message = hold
                        .failure_message()
                        .expect("timed-out live hold includes its failure")
                        .to_owned();
                    request_native_failure_capture(live, session, shots, terminal_shot);
                    match hold_script_terminal_shot(
                        live,
                        session,
                        terminal_shot,
                        terminal_shot_status,
                        shots,
                    ) {
                        Ok(true) => return None,
                        Err(error) => eprintln!("[panel] {error}"),
                        Ok(false) => {}
                    }
                    emit_proof(false);
                    eprintln!(
                        "FAIL: live {} {}",
                        live.name,
                        runner.failure_record(&live.name, &message)
                    );
                    live.failed = Some(message.clone());
                    return Some(message);
                }
                frontend_core::live::PassHoldKind::Release => {
                    if hold.clean_stop() {
                        if let Err(error) =
                            request_clean_stop_capture(live, session, shots, terminal_shot)
                        {
                            live.failed = Some(error.clone());
                            return Some(error);
                        }
                    }
                }
            }
            if runner.catalog_core_configured() && decision.catalog().is_qualified() {
                request_native_failure_capture(live, session, shots, terminal_shot);
            }
            match hold_script_terminal_shot(
                live,
                session,
                terminal_shot,
                terminal_shot_status,
                shots,
            ) {
                Ok(true) => return None,
                Err(error) => {
                    live.failed = Some(error.clone());
                    return Some(error);
                }
                Ok(false) => {}
            }
            let base = terminal_shot.unwrap_or(&live.name);
            if !live.announced_pass {
                emit_proof(true);
                println!("PASS: live {} {}", live.name, live_line());
                live.announced_pass = true;
                if live.soak {
                    let label = format!("{base}{SOAK_POSTPASS_SUFFIX}");
                    if let Some(shots) = shots {
                        enqueue_soak_capture(session, shots, &label);
                        live.soak_capture = SoakCapture::PostPass {
                            label,
                            started: None,
                        };
                        return None;
                    }
                }
            }
            if live.soak {
                if shots.is_none() {
                    if live
                        .soak_until
                        .is_some_and(|deadline| Instant::now() >= deadline)
                    {
                        live.passed = true;
                    }
                    return None;
                }
                match soak_capture_tick(live, session, shots.unwrap(), terminal_shot) {
                    Ok(true) => return None,
                    Ok(false) => live.passed = true,
                    Err(error) => {
                        live.failed = Some(error.clone());
                        return Some(error);
                    }
                }
                return None;
            }
            live.passed = true;
            None
        }
        Some(frontend_core::live::RunnerStatus::Failed) => {
            let message = runner
                .failure_message()
                .expect("failed live runner includes its failure message");
            match hold_script_terminal_shot(
                live,
                session,
                terminal_shot,
                terminal_shot_status,
                shots,
            ) {
                Ok(true) => return None,
                Err(error) => eprintln!("[panel] {error}"),
                Ok(false) => {}
            }
            emit_proof(false);
            eprintln!("FAIL: live {} {}", live.name, live_line());
            live.failed = Some(message.clone());
            Some(message)
        }
        Some(
            frontend_core::live::RunnerStatus::Seeding
            | frontend_core::live::RunnerStatus::Retiring,
        ) => None,
        Some(frontend_core::live::RunnerStatus::Running { step, total }) => {
            if live.last_step != Some((step, total)) {
                live.last_step = Some((step, total));
                if step >= total {
                    println!("live {}: proving proof predicate", live.name);
                } else {
                    println!("live {}: running step {}/{}", live.name, step + 1, total);
                }
            }
            None
        }
        None => None,
    }
}

/// The focused slot's status row, `None` when nothing is focused or the
/// focused username has no row this pump.
#[cfg(feature = "scenario-luau")]
pub(super) fn focused_slot<'a>(
    session: &Session,
    statuses: &'a frontend_core::StatusBuf,
) -> Option<frontend_core::SlotView<'a>> {
    let focused = session.focused_name();
    statuses
        .iter()
        .find(|status| focused.as_deref() == Some(status.username()))
}

/// Install the whole-window shot plumbing for a headed scenario run: the
/// per-run shot dir plus the sink bridging the slot-threaded runner to
/// the window readback — it enqueues `(label, snapshot JSON)`, and
/// `ui_frame` hands the requests to the render pass, then writes the PNG
/// and sidecar from the returned bytes. Shared by `--live script_*` and
/// `--smoke`.
pub(super) fn arm_scenario_shots(
    session: &mut Session,
    shots: Arc<Mutex<ShotState>>,
    shot_dir: &mut Option<PathBuf>,
) {
    if crate::window::render_fair_capture_enabled() {
        let result = shots
            .lock()
            .unwrap()
            .replace_output_directory(shot_dir, |maximum| {
                frontend_core::live::shot_run_dir_path(maximum).map_err(|_| CaptureError::TooLarge)
            });
        if let Err(error) = result {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Error,
                "scenario capture directory refused: {error}"
            );
        }
    } else {
        *shot_dir = frontend_core::live::create_shot_run_dir()
            .map(Some)
            .unwrap_or_else(|error| {
                eprintln!("[panel] shot dir: {error}; shots will be skipped");
                None
            });
    }
    let runner = session.core.live_runner();
    if std::env::var("BOT_DEBUG").as_deref() == Ok("1") {
        eprintln!(
            "[panel] scenario capture armed: {:?}",
            runner.terminal_shot()
        );
    }
    runner.set_shot_sink(move |label: &str, snap: &api::snapshot::GameSnapshot| {
        if std::env::var("BOT_DEBUG").as_deref() == Ok("1") {
            eprintln!("[panel] scenario capture requested: {label}");
        }
        if crate::window::render_fair_capture_enabled() {
            let mut shots = shots.lock().unwrap();
            if let Err(error) = shots
                .enqueue_bounded_snapshot(label, |maximum| bounded_snapshot_json(snap, maximum))
            {
                let _ = shots.mark_failed_capture(label, error);
                api::host_log!(
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Error,
                    "scenario capture refused: {error}"
                );
            }
            return;
        }
        match serde_json::to_string_pretty(snap) {
            Ok(json) => {
                let mut shots = shots.lock().unwrap();
                if let Err(error) = enqueue_capture(&mut shots, label, json, None) {
                    shots.mark_failed(label, &error.to_string());
                }
            }
            Err(error) => {
                eprintln!("[panel] shot {label}: snapshot serialization failed: {error}");
                shots
                    .lock()
                    .unwrap()
                    .mark_failed(label, &format!("snapshot serialization failed: {error}"));
            }
        }
    });
}

#[cfg(feature = "scenario-luau")]
fn file_scene2_png(run: &frontend_core::launch::FileRun) -> Result<(), String> {
    let receipt = run
        .receipt()
        .ok_or_else(|| "file scenario passed without a terminal receipt".to_string())?;
    if receipt["outcome"] != "PASS" {
        return Err("file scenario receipt does not record PASS".into());
    }
    let path = receipt["roles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|role| role["records"].as_array())
        .flatten()
        .find(|record| record["shot"].as_str() == Some(crate::qualify::SCENE2_LABEL))
        .and_then(|record| record["path"].as_str())
        .map(PathBuf::from)
        .ok_or_else(|| "file scenario receipt does not contain the scene2 PNG".to_string())?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("png") || !path.is_file() {
        return Err(format!(
            "file scenario scene2 capture is not a written PNG: {}",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(feature = "scenario-luau")]
fn live_file_tick(live: &mut LiveFile, session: &mut Session) -> Option<String> {
    let status = live.run.status();
    if matches!(
        live.purpose,
        super::FilePurpose::Smoke | super::FilePurpose::Qualify
    ) {
        let slot = focused_slot(session, &session.statuses);
        if slot.is_some_and(|status| status.ingame() && status.scene_state() == 2) {
            live.saw_scene2_at.get_or_insert_with(Instant::now);
        } else {
            live.saw_scene2_at = None;
        }
    }
    match status {
        // Retiring: owned Stop, logout and the receipt are still running.
        frontend_core::scenario_luau::RunnerStatus::Seeding
        | frontend_core::scenario_luau::RunnerStatus::Retiring => {}
        frontend_core::scenario_luau::RunnerStatus::Running { step, total } => {
            if live.last_step != Some((step, total)) {
                live.last_step = Some((step, total));
                println!("file scenario: running step {}/{}", step + 1, total);
            }
        }
        frontend_core::scenario_luau::RunnerStatus::Passed if !live.receipt_verified => {
            let checked = match live.purpose {
                super::FilePurpose::Smoke | super::FilePurpose::Qualify => {
                    file_scene2_png(&live.run)
                }
                super::FilePurpose::Standard => live
                    .run
                    .receipt()
                    .filter(|receipt| receipt["outcome"] == "PASS")
                    .map(|_| ())
                    .ok_or_else(|| {
                        "file scenario passed without a PASS terminal receipt".to_string()
                    }),
            };
            if let Err(error) = checked {
                if matches!(live.purpose, super::FilePurpose::Qualify) {
                    crate::qualify::fail(&error);
                }
                live.failed = Some(error.clone());
                return Some(error);
            }
            live.receipt_verified = true;
            if let Some(receipt) = live.run.receipt() {
                println!("PASS: file scenario receipt={receipt}");
            }
        }
        frontend_core::scenario_luau::RunnerStatus::Passed => {}
        frontend_core::scenario_luau::RunnerStatus::Failed(reason) => {
            if matches!(live.purpose, super::FilePurpose::Qualify) {
                crate::qualify::fail(&reason);
            }
            live.failed = Some(reason.clone());
            return Some(reason);
        }
    }

    match live.purpose {
        super::FilePurpose::Standard | super::FilePurpose::Smoke => {
            live.passed = live.receipt_verified;
        }
        super::FilePurpose::Qualify => {
            let slot = focused_slot(session, &session.statuses);
            match crate::qualify::tick_gated(
                slot.is_some_and(|status| status.ingame()),
                slot.map_or(0, |status| status.scene_state()),
                live.receipt_verified,
            ) {
                crate::qualify::Outcome::Pending => {}
                crate::qualify::Outcome::Passed => live.passed = true,
                crate::qualify::Outcome::Failed(reason) => {
                    live.failed = Some(reason.clone());
                    return Some(reason);
                }
            }
        }
    }
    None
}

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

#[cfg(test)]
mod capture_metadata_tests {
    use super::*;

    #[test]
    fn bounded_pair_labels_keep_utf8_and_refuse_before_copy() {
        with_bounded_pair_labels("shot", ["élise", "bob"], |labels| {
            assert_eq!(labels, ["shot-élise", "shot-bob"]);
        })
        .unwrap();
        let boundary = "é".repeat((crate::window::CAPTURE_NAME_BYTES - 2) / 2);
        assert_eq!(
            with_bounded_pair_labels(&boundary, ["a", "b"], |labels| labels.map(str::len)),
            Ok([crate::window::CAPTURE_NAME_BYTES; 2])
        );
        let oversized = "x".repeat(1_000_000);
        let called = std::cell::Cell::new(false);
        let refused = with_bounded_pair_labels("shot", [&oversized, "bob"], |_| called.set(true));
        assert_eq!(refused, Err(CaptureError::TooLarge));
        assert!(!called.get());
    }
}
