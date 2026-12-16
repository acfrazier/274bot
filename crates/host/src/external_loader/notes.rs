//! Observation notes the panel headed adapter feeds to an [`ExternalWatch`]:
//! scene/inventory/log/paint facts plus the Load, Stop, reload and cleanup
//! transitions. Each note locks the shared [`WatchState`] once and either
//! advances the stage machine or records a failure; no I/O happens here.

use super::{
    fail_locked, receipt_locked, stop_missing_facts, try_advance_run_locked, ExternalWatch,
    Operation, SceneGate, Stage, BONES_COUNT, BURIAL_LOG_PREFIX, NOTHING_CHANGED,
    ONSTOP_LOG_NEEDLE, SCRIPT_NAME, STOP_DEADLINE,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

/// The facts one production load or select reports to the loader watch.
pub struct LoadedFile<'a> {
    pub registration_count: usize,
    pub name: &'a str,
    pub path: &'a Path,
    pub identity_key: &'a str,
    pub compiled_sha: &'a str,
    pub selected_file: bool,
    pub running: bool,
}

/// The facts one changed reload reports to the loader watch.
pub struct ReloadedFile<'a> {
    pub registration_count: usize,
    pub applied: bool,
    pub nothing_changed: bool,
    pub path: &'a Path,
    pub identity_key: &'a str,
    pub source_sha_before: &'a str,
    pub source_sha_after: &'a str,
    pub compiled_sha_before: &'a str,
    pub compiled_sha_after: &'a str,
    pub selected_file: bool,
    pub running: bool,
}

/// The facts a Stop note observes.
pub struct StopObservation {
    pub idle: bool,
    pub paint_present: bool,
}

/// The facts a cleanup-progress note observes.
pub struct CleanupObservation {
    pub idle: bool,
    pub stop_invoked: bool,
}

/// The observed facts a changed-reload validation checks, bundled so the
/// rejection helper stays within the positional-argument budget.
struct ReloadObservation<'a> {
    source_sha_before: &'a str,
    source_sha_after: &'a str,
    nothing_changed: bool,
    applied: bool,
    compiled_sha_before: &'a str,
    compiled_sha_after: &'a str,
    registration_count: usize,
    selected_file: bool,
    running: bool,
    path: &'a Path,
}

impl ExternalWatch {
    pub fn note_prereq_failed(&self, reason: impl Into<String>) {
        self.fail(format!("prerequisite: {}", reason.into()));
    }

    pub fn note_scene(&self, ingame: bool, scene_state: i32) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        state.scene = SceneGate {
            ingame,
            scene_state,
        };
        if state.stage == Stage::Prepare && ingame && scene_state == 2 {
            state.completed = Some(Operation::WaitScene);
            if state.requested == Some(Operation::PrepareFixture)
                || state.requested == Some(Operation::WaitScene)
            {
                state.requested = Some(Operation::WaitScene);
            }
        }
    }

    pub fn note_inventory(&self, now: Instant, account: &str, bones: i32, prayer_xp: i32) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        if account != state.account {
            return;
        }
        state.current.bones = bones;
        state.current.prayer_xp = prayer_xp;
        try_advance_run_locked(&mut state, now);
    }

    pub fn note_prereq_passed(&self) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        if state.stage != Stage::Prepare {
            return;
        }
        if !(state.scene.ingame && state.scene.scene_state == 2) {
            fail_locked(
                &mut state,
                "prerequisite passed without ingame && scene_state == 2",
            );
            return;
        }
        let bones = state.current.bones;
        if bones < BONES_COUNT {
            fail_locked(
                &mut state,
                format!("prerequisite passed with {bones} bones, expected {BONES_COUNT}"),
            );
            return;
        }
        state.completed = Some(Operation::PrepareFixture);
        state.requested = Some(Operation::LoadRawTs);
        state.stage = Stage::Load;
        state.distinct_burials.clear();
        state.saw_onstop = false;
        state.current.burial_logs = 0;
        state.current.distinct_burial_logs = 0;
    }

    pub fn note_logs(&self, now: Instant, account: &str, lines: &[String]) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        if account != state.account {
            return;
        }
        match state.stage {
            Stage::Run | Stage::Stop => {}
            _ => return,
        }
        for line in lines {
            let msg = line.strip_prefix("script: ").unwrap_or(line.as_str());
            if state.stage == Stage::Run && msg.starts_with(BURIAL_LOG_PREFIX) {
                state.distinct_burials.insert(msg.to_string());
            }
            if state.stage == Stage::Stop && msg.contains(ONSTOP_LOG_NEEDLE) {
                state.saw_onstop = true;
            }
        }
        state.current.burial_logs = state.distinct_burials.len();
        state.current.distinct_burial_logs = state.distinct_burials.len();
        try_advance_run_locked(&mut state, now);
    }

    pub fn note_paint(&self, present: bool) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        state.paint_present = present;
    }

    /// Record production load/select without Start.
    pub fn note_load(&self, loaded: LoadedFile<'_>) {
        let LoadedFile {
            registration_count,
            name,
            path,
            identity_key,
            compiled_sha,
            selected_file,
            running,
        } = loaded;
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        state.registration_count = registration_count;
        state.script_name = name.to_string();
        state.identity_key = identity_key.to_string();
        state.compiled_sha = compiled_sha.to_string();
        state.selected = selected_file;
        state.running = running;
        if running {
            state.auto_start = true;
            fail_locked(
                &mut state,
                "external loader auto-started; load must select without Start",
            );
            return;
        }
        if let Some(message) = load_rejection(&state, path) {
            fail_locked(&mut state, message);
            return;
        }
        state.completed = Some(Operation::LoadRawTs);
        state.requested = Some(Operation::Start);
        state.stage = Stage::Start;
    }

    pub fn note_stop(&self, now: Instant, observed: StopObservation) {
        let StopObservation {
            idle,
            paint_present,
        } = observed;
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        if state.stage != Stage::Stop {
            fail_locked(&mut state, "external loader Stop noted outside Stop stage");
            return;
        }
        let elapsed = state
            .stop_at
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or_default();
        state.stop_elapsed_ms = Some(elapsed.as_millis());
        state.running = !idle;
        state.paint_present = paint_present;
        if elapsed >= STOP_DEADLINE {
            let reason = stop_missing_facts(&state, now);
            fail_locked(&mut state, reason);
            return;
        }
        if idle && !paint_present && state.saw_onstop {
            state.completed = Some(Operation::Stop);
            state.requested = Some(Operation::ReloadUnchanged);
            state.stage = Stage::ReloadUnchanged;
        }
    }

    pub fn note_reload_unchanged(&self, message: &str) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        if state.stage != Stage::ReloadUnchanged {
            fail_locked(
                &mut state,
                "external loader unchanged reload outside ReloadUnchanged stage",
            );
            return;
        }
        if message != NOTHING_CHANGED {
            fail_locked(
                &mut state,
                format!("external loader unchanged reload returned {message:?}, expected {NOTHING_CHANGED:?}"),
            );
            return;
        }
        state.reload_unchanged = Some(message.to_string());
        state.completed = Some(Operation::ReloadUnchanged);
        state.requested = Some(Operation::ReloadChanged);
        state.stage = Stage::ReloadChanged;
    }

    pub fn note_reload_changed(&self, reload: ReloadedFile<'_>) {
        let ReloadedFile {
            registration_count,
            applied,
            nothing_changed,
            path,
            identity_key,
            source_sha_before,
            source_sha_after,
            compiled_sha_before,
            compiled_sha_after,
            selected_file,
            running,
        } = reload;
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if matches!(
            state.stage,
            Stage::Qualified | Stage::Failed | Stage::Disabled
        ) {
            return;
        }
        if state.stage != Stage::ReloadChanged {
            fail_locked(
                &mut state,
                "external loader changed reload outside ReloadChanged stage",
            );
            return;
        }
        state.registration_after_reload = Some(registration_count);
        state.source_sha_after = Some(source_sha_after.to_string());
        state.compiled_sha_after = Some(compiled_sha_after.to_string());
        let observation = ReloadObservation {
            source_sha_before,
            source_sha_after,
            nothing_changed,
            applied,
            compiled_sha_before,
            compiled_sha_after,
            registration_count,
            selected_file,
            running,
            path,
        };
        if let Some(message) = reload_rejection(&observation, &state) {
            fail_locked(&mut state, message);
            return;
        }
        if !identity_key.is_empty() {
            state.identity_key = identity_key.to_string();
        }
        state.compiled_sha = compiled_sha_after.to_string();
        state.completed = Some(Operation::ReloadChanged);
        state.requested = Some(Operation::Capture);
        state.stage = Stage::Capture;
    }

    /// Record that a native capture request was actually issued.
    /// Failed watches keep the original failure and only flip the receipt bit.
    pub fn note_capture_requested(&self) {
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        match state.stage {
            Stage::Failed => {
                state.capture_requested = true;
                state.terminal = Some(Arc::new(receipt_locked(&state)));
            }
            Stage::Capture => {
                state.capture_requested = true;
                state.completed = Some(Operation::Capture);
                state.stage = Stage::Qualified;
                state.terminal = Some(Arc::new(receipt_locked(&state)));
            }
            Stage::Qualified | Stage::Disabled => {}
            _ => {
                fail_locked(
                    &mut state,
                    "external loader capture requested outside Capture stage",
                );
            }
        }
    }

    pub fn note_cleanup_progress(&self, now: Instant, observed: CleanupObservation) {
        let CleanupObservation { idle, stop_invoked } = observed;
        let mut state = self.inner.lock().expect("inner mutex poisoned");
        if state.stage != Stage::Failed || state.cleanup_outcome.is_some() {
            return;
        }
        if stop_invoked {
            state.cleanup_invoked = true;
        }
        if idle {
            state.cleanup_outcome = Some(if state.cleanup_invoked {
                "stopped".into()
            } else {
                "already_idle".into()
            });
            state.terminal = Some(Arc::new(receipt_locked(&state)));
            return;
        }
        let Some(failed_at) = state.failed_at else {
            return;
        };
        if now.saturating_duration_since(failed_at) >= STOP_DEADLINE {
            state.cleanup_outcome = Some("stop_timeout".into());
            state.terminal = Some(Arc::new(receipt_locked(&state)));
        }
    }
}

/// The first load-validation rejection for a note whose fields are already
/// recorded on `state`, or `None` when the load may proceed to Start.
fn load_rejection(state: &super::WatchState, path: &Path) -> Option<String> {
    load_card_rejection(state, path).or(load_content_rejection(state))
}

/// Card-identity and source-path rejections, checked in load order.
fn load_card_rejection(state: &super::WatchState, path: &Path) -> Option<String> {
    if state.registration_count != 1 {
        return Some(format!(
            "external loader registration count {}, expected 1",
            state.registration_count
        ));
    }
    if state.script_name != SCRIPT_NAME {
        return Some(format!(
            "external loader registered {:?}, expected {SCRIPT_NAME}",
            state.script_name
        ));
    }
    if !state.selected {
        return Some("external loader did not select the exact File card".to_string());
    }
    if !script::paths_match(&state.source_path.display().to_string(), path)
        && path != state.source_path.as_path()
    {
        let expected = state.source_path.display().to_string();
        return Some(format!(
            "external loader loaded {} , expected {expected}",
            path.display()
        ));
    }
    None
}

/// Card-identity, compiled-hash and scene-gate rejections, checked in load order.
fn load_content_rejection(state: &super::WatchState) -> Option<String> {
    if state.identity_key.is_empty() {
        return Some("external loader load missing card identity".to_string());
    }
    if state.compiled_sha.is_empty() {
        return Some("external loader load missing compiled hash".to_string());
    }
    if !(state.scene.ingame && state.scene.scene_state == 2) {
        return Some("external loader load before ingame && scene_state == 2".to_string());
    }
    None
}

/// The first changed-reload rejection for the observed facts, or `None` when
/// the reload may advance to Capture.
fn reload_rejection(observation: &ReloadObservation, state: &super::WatchState) -> Option<String> {
    reload_hash_rejection(observation).or(reload_selection_rejection(observation, state))
}

/// Byte-change rejections (source/compiled hash, NothingChanged, apply), checked
/// in reload order.
fn reload_hash_rejection(observation: &ReloadObservation) -> Option<String> {
    if observation.source_sha_before == observation.source_sha_after {
        return Some("external loader changed reload source hash did not change".to_string());
    }
    if observation.nothing_changed {
        return Some(
            "external loader changed reload returned NothingChanged after verified byte change"
                .to_string(),
        );
    }
    if !observation.applied {
        return Some("external loader changed reload did not apply the replacement".to_string());
    }
    if observation.compiled_sha_before == observation.compiled_sha_after {
        return Some("external loader changed reload compiled identity did not change".to_string());
    }
    None
}

/// Registration, selection, execution and path rejections, checked in reload order.
fn reload_selection_rejection(
    observation: &ReloadObservation,
    state: &super::WatchState,
) -> Option<String> {
    if observation.registration_count != 1 {
        return Some(format!(
            "external loader changed reload duplicated registration ({})",
            observation.registration_count
        ));
    }
    if !observation.selected_file {
        return Some(
            "external loader changed reload did not keep the exact File card selected".to_string(),
        );
    }
    if observation.running {
        return Some("external loader changed reload left execution running".to_string());
    }
    if observation.path != state.source_path.as_path()
        && !script::paths_match(&state.source_path.display().to_string(), observation.path)
    {
        let expected = state.source_path.display().to_string();
        return Some(format!(
            "external loader changed reload path {} , expected {expected}",
            observation.path.display()
        ));
    }
    None
}
