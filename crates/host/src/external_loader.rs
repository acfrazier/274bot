//! Bounded external raw TypeScript loader smoke witness.
//!
//! Proof infrastructure only. Ordinary Play/panel runs leave this disabled.
//! The panel headed adapter feeds scene/inventory/logs and drives existing
//! Session load/Start/Stop/reload seams. Catalog `bone_burier` is a different
//! full-cycle witness and is not this contract.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

mod notes;
pub use notes::{CleanupObservation, LoadedFile, ReloadedFile, StopObservation};
mod source;

pub use source::{
    apply_harmless_whitespace, default_frozen_source, materialize_owned_source, resolve_source,
    source_sha256,
};

/// `--live` token without the `script_` prefix. Not a scenario catalog row.
pub const LIVE_SCENARIO: &str = "external_loader";
pub const LIVE_NAME: &str = "script_external_loader";
pub const RECEIPT_PREFIX: &str = "EXTERNAL_LOADER";

pub const SCRIPT_NAME: &str = "BoneBurier";
pub const SCRIPT_VERSION: &str = "0.1.0";
pub const BONES_ID: i32 = 526;
pub const PRAYER_STAT_ID: i32 = api::Skill::Prayer.stat_id();
pub const BONES_COUNT: i32 = 25;
pub const MIN_DISTINCT_BURIALS: usize = 10;

pub const START_DEADLINE: Duration = Duration::from_millis(180_000);
pub const STOP_DEADLINE: Duration = Duration::from_millis(10_000);
pub const PREP_DEADLINE: Duration = Duration::from_secs(180);

pub const BURIAL_LOG_PREFIX: &str = "buried bones";
pub const ONSTOP_LOG_NEEDLE: &str = "BoneBurier stopped";
/// Prerequisite 25-bones fixture capture. Distinct from the post-run terminal.
pub const PREREQ_SHOT: &str = "external_loader prereq";
/// Post-Stop/reload (or failure) native capture of the owned actor at scene 2.
pub const TERMINAL_SHOT: &str = "external_loader terminal";

/// Headed-qualified raw ExampleBot / BoneBurier source.
pub const FROZEN_SHA256: &str = "8e8e27cd9c2e57cd6478132e4bfaf910678664898db44915acc08ffc501c0973";

pub const NOTHING_CHANGED: &str = script::NOTHING_CHANGED_RELOAD;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Disabled,
    Prepare,
    Load,
    Start,
    Run,
    Stop,
    ReloadUnchanged,
    ReloadChanged,
    Capture,
    Qualified,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    PrepareFixture,
    WaitScene,
    LoadRawTs,
    Start,
    ObserveBurials,
    Stop,
    ReloadUnchanged,
    ReloadChanged,
    Capture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalWatchStatus {
    Disabled,
    Ready,
    Running,
    Qualified,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SceneGate {
    pub ingame: bool,
    pub scene_state: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counters {
    pub bones: i32,
    pub prayer_xp: i32,
    pub burial_logs: usize,
    pub distinct_burial_logs: usize,
}

#[derive(Clone, Default)]
pub struct ExternalWatch {
    active: Arc<AtomicBool>,
    inner: Arc<Mutex<WatchState>>,
}

#[derive(Debug)]
struct WatchState {
    stage: Stage,
    requested: Option<Operation>,
    completed: Option<Operation>,
    failure: Option<String>,
    account: String,
    source_path: PathBuf,
    source_sha: String,
    script_name: String,
    script_version: String,
    identity_key: String,
    compiled_sha: String,
    registration_count: usize,
    registration_after_reload: Option<usize>,
    selected: bool,
    running: bool,
    auto_start: bool,
    scene: SceneGate,
    initial: Option<Counters>,
    current: Counters,
    distinct_burials: BTreeSet<String>,
    saw_onstop: bool,
    paint_present: bool,
    start_at: Option<Instant>,
    stop_at: Option<Instant>,
    stop_elapsed_ms: Option<u128>,
    reload_unchanged: Option<String>,
    source_sha_after: Option<String>,
    compiled_sha_after: Option<String>,
    capture_requested: bool,
    failed_at: Option<Instant>,
    cleanup_invoked: bool,
    cleanup_outcome: Option<String>,
    terminal: Option<Arc<Value>>,
}

impl Default for WatchState {
    fn default() -> Self {
        Self {
            stage: Stage::Disabled,
            requested: None,
            completed: None,
            failure: None,
            account: String::new(),
            source_path: PathBuf::new(),
            source_sha: String::new(),
            script_name: String::new(),
            script_version: String::new(),
            identity_key: String::new(),
            compiled_sha: String::new(),
            registration_count: 0,
            registration_after_reload: None,
            selected: false,
            running: false,
            auto_start: false,
            scene: SceneGate {
                ingame: false,
                scene_state: 0,
            },
            initial: None,
            current: Counters::default(),
            distinct_burials: BTreeSet::new(),
            saw_onstop: false,
            paint_present: false,
            start_at: None,
            stop_at: None,
            stop_elapsed_ms: None,
            reload_unchanged: None,
            source_sha_after: None,
            compiled_sha_after: None,
            capture_requested: false,
            failed_at: None,
            cleanup_invoked: false,
            cleanup_outcome: None,
            terminal: None,
        }
    }
}

impl ExternalWatch {
    pub fn configure(&self, account: impl Into<String>, source_path: PathBuf, source_sha: String) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        *state = WatchState {
            stage: Stage::Prepare,
            requested: Some(Operation::PrepareFixture),
            account: account.into(),
            source_path,
            source_sha,
            script_name: SCRIPT_NAME.into(),
            script_version: SCRIPT_VERSION.into(),
            ..WatchState::default()
        };
        state.requested = Some(Operation::PrepareFixture);
        state.stage = Stage::Prepare;
        self.active.store(true, Ordering::Release);
    }

    pub fn clear(&self) {
        self.active.store(false, Ordering::Release);
        *self.inner.lock().expect("inner mutex poisoned") = WatchState::default();
    }

    pub fn configured(&self) -> bool {
        self.active.load(Ordering::Acquire)
            && self.inner.lock().expect("inner mutex poisoned").stage != Stage::Disabled
    }

    pub fn status(&self) -> ExternalWatchStatus {
        if !self.active.load(Ordering::Acquire) {
            return ExternalWatchStatus::Disabled;
        }
        let stage = self.inner.lock().expect("inner mutex poisoned").stage;
        match stage {
            Stage::Disabled => ExternalWatchStatus::Disabled,
            Stage::Qualified => ExternalWatchStatus::Qualified,
            Stage::Failed => ExternalWatchStatus::Failed,
            Stage::Run | Stage::Stop => ExternalWatchStatus::Running,
            _ => ExternalWatchStatus::Ready,
        }
    }

    pub fn requested_operation(&self) -> Option<Operation> {
        self.inner.lock().expect("inner mutex poisoned").requested
    }

    /// Last requested operation that the session pump may still dispatch.
    /// Failed/qualified/disabled watches keep the diagnostic request but
    /// are not eligible for further load/Start/Stop/reload work.
    pub fn dispatch_operation(&self) -> Option<Operation> {
        let state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Failed | Stage::Qualified | Stage::Disabled
        ) {
            return None;
        }
        match state.requested {
            Some(Operation::Capture) => None,
            other => other,
        }
    }

    pub fn needs_terminal_hold(&self) -> bool {
        let state = self.inner.lock().expect("inner mutex poisoned");
        matches!(state.stage, Stage::Capture | Stage::Qualified)
            || (state.stage == Stage::Failed && state.cleanup_outcome.is_some())
    }

    pub fn cleanup_pending(&self) -> bool {
        let state = self.inner.lock().expect("inner mutex poisoned");
        state.stage == Stage::Failed && state.cleanup_outcome.is_none()
    }

    pub fn terminal_capture_due(&self) -> bool {
        let state = self.inner.lock().expect("inner mutex poisoned");
        (state.stage == Stage::Capture
            || (state.stage == Stage::Failed && state.cleanup_outcome.is_some()))
            && !state.capture_requested
    }

    pub fn source_path(&self) -> PathBuf {
        self.inner
            .lock()
            .expect("inner mutex poisoned")
            .source_path
            .clone()
    }

    pub fn account(&self) -> String {
        self.inner
            .lock()
            .expect("inner mutex poisoned")
            .account
            .clone()
    }

    pub fn failure(&self) -> Option<String> {
        self.inner
            .lock()
            .expect("inner mutex poisoned")
            .failure
            .clone()
    }

    pub fn fail(&self, reason: impl Into<String>) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        fail_locked(&mut state, reason);
    }

    /// Freeze the last inventory/prayer observation immediately before Start.
    pub fn begin_start(&self, now: Instant) -> Result<(), String> {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        match state.stage {
            Stage::Start => {}
            Stage::Disabled => return Ok(()),
            Stage::Failed => {
                return Err(state
                    .failure
                    .clone()
                    .unwrap_or_else(|| "external loader already failed".into()))
            }
            other => {
                return Err(format!(
                    "external loader Start from stage {other:?}; load must complete first"
                ))
            }
        }
        if state.auto_start || state.running {
            let error = "external loader Start refused: already running".to_string();
            fail_locked(&mut state, error.clone());
            return Err(error);
        }
        if !(state.scene.ingame && state.scene.scene_state == 2) {
            let error = "external loader Start without ingame && scene_state == 2".to_string();
            fail_locked(&mut state, error.clone());
            return Err(error);
        }
        state.distinct_burials.clear();
        state.saw_onstop = false;
        state.current.burial_logs = 0;
        state.current.distinct_burial_logs = 0;
        state.initial = Some(state.current);
        state.start_at = Some(now);
        state.running = true;
        state.completed = Some(Operation::Start);
        state.requested = Some(Operation::ObserveBurials);
        state.stage = Stage::Run;
        Ok(())
    }

    pub fn fail_start(&self, error: impl Into<String>) {
        self.fail(error);
    }

    pub fn poll_deadlines(&self, now: Instant) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        if state.stage == Stage::Run {
            if let Some(start) = state.start_at {
                if now.saturating_duration_since(start) >= START_DEADLINE {
                    fail_locked(
                        &mut state,
                        format!(
                            "external loader did not observe {MIN_DISTINCT_BURIALS}+ distinct burials and inventory/Prayer progress within {}ms",
                            START_DEADLINE.as_millis()
                        ),
                    );
                    return;
                }
            }
        }
        if state.stage == Stage::Stop {
            if let Some(stop) = state.stop_at {
                if now.saturating_duration_since(stop) >= STOP_DEADLINE {
                    let reason = stop_missing_facts(&state, now);
                    fail_locked(&mut state, reason);
                }
            }
        }
    }

    pub fn request_stop(&self, now: Instant) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if state.stage != Stage::Run {
            return;
        }
        state.stop_at = Some(now);
        state.requested = Some(Operation::Stop);
        state.stage = Stage::Stop;
    }

    pub fn qualify(&self) -> Result<Arc<Value>, String> {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if let Some(existing) = &state.terminal {
            if state.stage == Stage::Qualified {
                return Ok(Arc::clone(existing));
            }
            if state.stage == Stage::Failed {
                return Err(state
                    .failure
                    .clone()
                    .unwrap_or_else(|| "external loader failed".into()));
            }
        }
        if state.stage != Stage::Qualified {
            let error = match &state.failure {
                Some(reason) => reason.clone(),
                None => format!("external loader stage {:?} is not qualified", state.stage),
            };
            if state.stage != Stage::Failed {
                fail_locked(&mut state, error.clone());
            }
            return Err(error);
        }
        Ok(state
            .terminal
            .clone()
            .expect("qualified watch caches a receipt"))
    }

    pub fn evidence(&self) -> Value {
        let state = self.inner.lock().expect("inner mutex poisoned");
        state
            .terminal
            .as_ref()
            .map(|v| (**v).clone())
            .unwrap_or_else(|| receipt_locked(&state))
    }
}

fn try_advance_run_locked(state: &mut WatchState, now: Instant) {
    if state.stage != Stage::Run {
        return;
    }
    if !(state.scene.ingame && state.scene.scene_state == 2) {
        return;
    }
    let Some(start) = state.start_at else {
        return;
    };
    if now.saturating_duration_since(start) >= START_DEADLINE {
        fail_locked(
            state,
            format!(
                "external loader did not observe {MIN_DISTINCT_BURIALS}+ distinct burials and inventory/Prayer progress within {}ms",
                START_DEADLINE.as_millis()
            ),
        );
        return;
    }
    let Some(initial) = state.initial else {
        return;
    };
    let burials = state.distinct_burials.len() >= MIN_DISTINCT_BURIALS;
    let inventory = state.current.bones < initial.bones;
    let prayer = state.current.prayer_xp > initial.prayer_xp;
    if burials && inventory && prayer {
        state.completed = Some(Operation::ObserveBurials);
        state.requested = Some(Operation::Stop);
        state.stage = Stage::Stop;
        if state.stop_at.is_none() {
            state.stop_at = Some(now);
        }
    }
}

fn fail_locked(state: &mut WatchState, reason: impl Into<String>) {
    if matches!(state.stage, Stage::Qualified | Stage::Failed) {
        return;
    }
    state.failure = Some(reason.into());
    state.stage = Stage::Failed;
    state.failed_at = Some(Instant::now());
    state.terminal = Some(Arc::new(receipt_locked(state)));
}

fn stop_missing_facts(state: &WatchState, now: Instant) -> String {
    let elapsed = state
        .stop_at
        .map(|t| now.saturating_duration_since(t).as_millis())
        .unwrap_or(0);
    let mut missing = Vec::new();
    if state.running {
        missing.push("Idle");
    }
    if state.paint_present {
        missing.push("Canvas clear");
    }
    if !state.saw_onstop {
        missing.push("onStop log");
    }
    if missing.is_empty() {
        format!(
            "external loader Stop did not finish inside {}ms (elapsed {elapsed}ms)",
            STOP_DEADLINE.as_millis()
        )
    } else {
        format!(
            "external loader Stop missing {} inside {}ms (elapsed {elapsed}ms)",
            missing.join(", "),
            STOP_DEADLINE.as_millis()
        )
    }
}

fn receipt_locked(state: &WatchState) -> Value {
    json!({
        "stage": state.stage,
        "requested_operation": state.requested,
        "completed_operation": state.completed,
        "failure_reason": state.failure,
        "script": {
            "name": state.script_name,
            "version": state.script_version,
            "sha256": state.source_sha,
            "path": state.source_path.display().to_string(),
            "identity_key": state.identity_key,
            "compiled_sha": state.compiled_sha,
        },
        "registration_count": state.registration_count,
        "registration_count_after_reload": state.registration_after_reload,
        "scene_gate": state.scene,
        "initial": state.initial,
        "final": state.current,
        "start_deadline_ms": START_DEADLINE.as_millis() as u64,
        "stop_deadline_ms": STOP_DEADLINE.as_millis() as u64,
        "stop_elapsed_ms": state.stop_elapsed_ms,
        "capture_requested": state.capture_requested,
        "reload_unchanged": state.reload_unchanged,
        "source_sha_after": state.source_sha_after,
        "compiled_sha_after": state.compiled_sha_after,
        "cleanup_outcome": state.cleanup_outcome,
        "auto_start": state.auto_start,
        "account": state.account,
    })
}
