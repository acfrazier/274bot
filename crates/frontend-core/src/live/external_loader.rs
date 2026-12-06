//! The external-loader watch methods and its proof-operation pump.
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{ExternalReloadPending, RunnerHandle};

#[cfg(feature = "js")]
impl RunnerHandle {
    /// The external-loader account owned by the configured witness.
    pub fn external_loader_account(&self) -> Option<String> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .external
            .as_ref()
            .filter(|watch| watch.configured())
            .map(|watch| watch.account())
    }

    /// Feed the witness its account's newly polled script log lines.
    pub fn note_external_loader_logs(&self, lines: &[(String, String)]) {
        let state = self.0.lock().expect("live harness state lock poisoned");
        let Some(watch) = state.external.as_ref().filter(|watch| watch.configured()) else {
            return;
        };
        let account = watch.account();
        for (slot, line) in lines {
            if account.as_str() == slot.as_str() {
                watch.note_logs(Instant::now(), slot, std::slice::from_ref(line));
            }
        }
    }

    /// Configure the owned external-loader watch for this live account.
    pub fn configure_external_loader(&self, account: String, source: PathBuf) {
        let watch = host_play::external_loader::ExternalWatch::default();
        watch.configure(
            account,
            source,
            host_play::external_loader::FROZEN_SHA256.into(),
        );
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .external = Some(watch);
    }

    /// Whether the external-loader witness is configured.
    pub fn external_loader_configured(&self) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .external
            .as_ref()
            .is_some_and(host_play::external_loader::ExternalWatch::configured)
    }

    pub fn external_loader_cleanup_pending(&self) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .external
            .as_ref()
            .is_some_and(host_play::external_loader::ExternalWatch::cleanup_pending)
    }

    pub fn external_loader_needs_terminal_hold(&self) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .external
            .as_ref()
            .is_some_and(host_play::external_loader::ExternalWatch::needs_terminal_hold)
    }

    pub fn external_loader_terminal_capture_due(&self) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .external
            .as_ref()
            .is_some_and(host_play::external_loader::ExternalWatch::terminal_capture_due)
    }

    pub fn note_external_loader_capture_requested(&self) {
        if let Some(watch) = self
            .0
            .lock()
            .expect("live harness state lock poisoned")
            .external
            .as_ref()
        {
            watch.note_capture_requested();
        }
    }

    pub fn fail_external_loader(&self, reason: &str) {
        if let Some(watch) = self
            .0
            .lock()
            .expect("live harness state lock poisoned")
            .external
            .as_ref()
        {
            watch.fail(reason);
        }
    }

    /// Record a terminal prerequisite-runner result for the external proof.
    pub fn note_external_loader_prerequisite(&self) {
        let state = self.0.lock().expect("live harness state lock poisoned");
        let Some(watch) = state.external.as_ref() else {
            return;
        };
        match state.runner.as_ref().map(scenario::ScenarioRunner::status) {
            Some(scenario::RunnerStatus::Passed) => watch.note_prereq_passed(),
            Some(scenario::RunnerStatus::Failed(message)) => watch.note_prereq_failed(message),
            _ => {}
        }
    }

    /// Forward one failed Start for the external proof's owned account.
    pub fn fail_external_loader_start(&self, name: &str, reason: String) {
        if let Some(watch) = self
            .0
            .lock()
            .expect("live harness state lock poisoned")
            .external
            .as_ref()
        {
            if watch.configured() && watch.account() == name {
                watch.fail_start(reason);
            }
        }
    }

    pub(crate) fn pump_external_loader<Io>(
        &self,
        scripts: &mut crate::Scripts,
        core: &mut crate::OperatorSession<Io>,
        selection: &mut Option<crate::scripts::ScriptChoice>,
        statuses: &crate::StatusBuf,
        now: Instant,
    ) {
        use host_play::external_loader::Operation;

        let mut state = self.0.lock().expect("live harness state lock poisoned");
        let Some(watch) = state.external.clone() else {
            return;
        };
        if !watch.configured() {
            return;
        }
        watch.poll_deadlines(now);
        let account = watch.account();
        if let Some(slot) = statuses.get(&account) {
            watch.note_scene(slot.ingame(), slot.scene_state());
            watch.note_paint(slot.has_script_paint());
        }
        if let Some((bones, prayer)) = core.with_slot_snapshot(&account, slot_counts) {
            watch.note_inventory(now, &account, bones, prayer);
        }
        if watch.status() == host_play::external_loader::ExternalWatchStatus::Failed {
            note_failed_cleanup(core, &watch, &account, now);
            return;
        }
        match watch.dispatch_operation() {
            Some(Operation::LoadRawTs) => {
                pump_load_raw_ts(scripts, core, &watch, &account, selection);
            }
            Some(Operation::Start) => {
                pump_start(scripts, core, &watch, &account, selection, now);
            }
            Some(Operation::Stop) => {
                pump_stop(core, statuses, &watch, &account, now);
            }
            Some(Operation::ReloadUnchanged) => {
                pump_reload_unchanged(
                    scripts,
                    core,
                    &watch,
                    &account,
                    selection,
                    &mut state.external_reload_pending,
                );
            }
            Some(Operation::ReloadChanged) => {
                pump_reload_changed(
                    scripts,
                    core,
                    &watch,
                    &account,
                    selection,
                    &mut state.external_reload_pending,
                );
            }
            _ => {}
        }
    }
}

/// The account's carried bones and prayer XP from one snapshot.
fn slot_counts(snapshot: &api::snapshot::GameSnapshot) -> (i32, i32) {
    let bones = snapshot
        .inventory()
        .iter()
        .filter(|item| item.def.id == host_play::external_loader::BONES_ID)
        .map(|item| item.count)
        .sum();
    let prayer = snapshot
        .stats()
        .iter()
        .find(|stat| stat.index == host_play::external_loader::PRAYER_STAT_ID)
        .map(|stat| stat.xp)
        .unwrap_or(0);
    (bones, prayer)
}

/// The failed watch's cleanup pump: stop a running script, then note progress.
fn note_failed_cleanup<Io>(
    core: &mut crate::OperatorSession<Io>,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    now: Instant,
) {
    use crate::scripts::ScriptRunState;
    let script_state = core.script_state(account);
    let idle = script_state == ScriptRunState::Idle;
    let mut stop_invoked = false;
    if !idle && script_state != ScriptRunState::Stopping {
        core.stop_script(account);
        stop_invoked = true;
    }
    watch.note_cleanup_progress(
        now,
        host_play::external_loader::CleanupObservation { idle, stop_invoked },
    );
}

/// The LoadRawTs operation: load the source, await its transpile, and note
/// the resulting File card.
fn pump_load_raw_ts<Io>(
    scripts: &mut crate::Scripts,
    core: &crate::OperatorSession<Io>,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    selection: &mut Option<crate::scripts::ScriptChoice>,
) {
    use crate::scripts::CardSource;

    let path = watch.source_path();
    if !file_card_selected(scripts, selection, &path) {
        match scripts.load_file(&path) {
            Ok(card) => *selection = Some(card.choice()),
            Err(error) => {
                watch.fail(format!("load: {error}"));
                return;
            }
        }
    }
    let lookup = selection
        .as_ref()
        .and_then(crate::scripts::ScriptChoice::loaded_card)
        .map_or_else(
            || path.to_string_lossy().into_owned(),
            |(_, lookup)| lookup.to_owned(),
        );
    if let Some(Err(error)) =
        scripts.take_external_loader_transpile_result(CardSource::File, &lookup)
    {
        watch.fail(format!("transpile: {error}"));
        return;
    }
    if !scripts.card_is_prepared(CardSource::File, &lookup) {
        match scripts.request_external_loader_transpile(CardSource::File, &lookup) {
            Ok(_) => return,
            Err(error) => {
                watch.fail(format!("transpile: {error}"));
                return;
            }
        }
    }
    let Some(card) = scripts
        .card(CardSource::File, &lookup)
        .or_else(|| scripts.card(CardSource::File, &path.display().to_string()))
    else {
        watch.fail("external loader load did not produce a File card");
        return;
    };
    note_loaded_card(scripts, core, watch, account, selection, &card);
}

/// Whether the selection already points at the File card for `path`.
fn file_card_selected(
    scripts: &crate::Scripts,
    selection: &Option<crate::scripts::ScriptChoice>,
    path: &Path,
) -> bool {
    selection
        .as_ref()
        .and_then(crate::scripts::ScriptChoice::loaded_card)
        .is_some_and(|(source, lookup)| {
            source == crate::scripts::CardSource::File
                && lookup_is_file_card_at(scripts, lookup, path)
        })
}

/// Whether the card with `lookup` is the File card at `path`.
fn lookup_is_file_card_at(scripts: &crate::Scripts, lookup: &str, path: &Path) -> bool {
    scripts
        .card(crate::scripts::CardSource::File, lookup)
        .is_some_and(|card| card.path() == path)
}

/// Note one loaded File card against the external proof.
fn note_loaded_card<Io>(
    scripts: &crate::Scripts,
    core: &crate::OperatorSession<Io>,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    selection: &Option<crate::scripts::ScriptChoice>,
    card: &crate::scripts::LoadedCard<'_>,
) {
    use crate::scripts::CardSource;
    use host_play::external_loader::SCRIPT_NAME;

    let count = scripts
        .cards()
        .filter(|candidate| {
            candidate.source() == CardSource::File
                && (candidate.identity_key() == card.identity_key()
                    || candidate.name() == SCRIPT_NAME)
        })
        .count();
    let choice = card.choice();
    let selected =
        selection.as_ref() == Some(&choice) || scripts.pending_browse(account) == Some(&choice);
    let running = core.script_state(account) != crate::scripts::ScriptRunState::Idle;
    watch.note_load(host_play::external_loader::LoadedFile {
        registration_count: count,
        name: card.name(),
        path: card.path(),
        identity_key: &card.identity_key(),
        compiled_sha: card.sha256(),
        selected_file: selected,
        running,
    });
}

/// The Start operation: begin the witness's Start window and start the
/// selected card.
fn pump_start<Io>(
    scripts: &mut crate::Scripts,
    core: &mut crate::OperatorSession<Io>,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    selection: &Option<crate::scripts::ScriptChoice>,
    now: Instant,
) {
    if core.script_start_wait_reason().is_some() || watch.begin_start(now).is_err() {
        return;
    }
    if let Err(error) = scripts.start_selected(core, account, selection.as_ref(), None) {
        watch.fail_start(error.to_string());
    }
}

/// The Stop operation: note the stop against the script's state and paint.
fn pump_stop<Io>(
    core: &mut crate::OperatorSession<Io>,
    statuses: &crate::StatusBuf,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    now: Instant,
) {
    use crate::scripts::ScriptRunState;

    let script_state = core.script_state(account);
    let paint = statuses
        .get(account)
        .is_some_and(|slot| slot.has_script_paint());
    match script_state {
        ScriptRunState::Idle => watch.note_stop(
            now,
            host_play::external_loader::StopObservation {
                idle: true,
                paint_present: paint,
            },
        ),
        ScriptRunState::Stopping => watch.note_stop(
            now,
            host_play::external_loader::StopObservation {
                idle: false,
                paint_present: paint,
            },
        ),
        _ => {
            core.stop_script(account);
            watch.note_stop(
                now,
                host_play::external_loader::StopObservation {
                    idle: false,
                    paint_present: paint,
                },
            );
        }
    }
}

/// The ReloadUnchanged operation: begin the reload once, then note its
/// nothing-changed outcome.
fn pump_reload_unchanged<Io>(
    scripts: &mut crate::Scripts,
    core: &mut crate::OperatorSession<Io>,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    selection: &Option<crate::scripts::ScriptChoice>,
    pending: &mut Option<ExternalReloadPending>,
) {
    match pending.as_ref() {
        None => {
            *pending = Some(ExternalReloadPending::Unchanged);
            let target = scripts.reload_target(core, Some(account), selection.as_ref());
            scripts.begin_reload(core, target);
        }
        Some(ExternalReloadPending::Unchanged) => {}
        Some(ExternalReloadPending::Changed { .. }) => {
            watch.fail("external loader reload operation changed while pending");
            return;
        }
    }
    if scripts.reload_validation_pending() {
        return;
    }
    let Some(outcome) = scripts.take_reload_outcome() else {
        return;
    };
    if !matches!(pending.take(), Some(ExternalReloadPending::Unchanged)) {
        watch.fail("external loader unchanged reload lost its pending operation");
        return;
    }
    if outcome.is_nothing_changed() {
        watch.note_reload_unchanged(host_play::external_loader::NOTHING_CHANGED);
    } else {
        watch.fail(format!("unchanged reload: {outcome:?}"));
    }
}

/// The ReloadChanged operation: snapshot the source, apply the harmless
/// whitespace change, begin the reload, and note its outcome.
fn pump_reload_changed<Io>(
    scripts: &mut crate::Scripts,
    core: &mut crate::OperatorSession<Io>,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    selection: &Option<crate::scripts::ScriptChoice>,
    pending: &mut Option<ExternalReloadPending>,
) {
    use crate::scripts::CardSource;

    if pending.is_none() {
        begin_changed_reload(scripts, core, watch, account, selection, pending);
    }
    if scripts.reload_validation_pending() {
        return;
    }
    let Some(outcome) = scripts.take_reload_outcome() else {
        return;
    };
    let Some(ExternalReloadPending::Changed {
        path,
        source_before,
        source_after,
        compiled_before,
    }) = pending.take()
    else {
        watch.fail("external loader changed reload lost its pending operation");
        return;
    };
    let (applied, nothing_changed) = match changed_reload_state(&outcome) {
        ChangedReloadState::Applied => (true, false),
        ChangedReloadState::NothingChanged => (false, true),
        ChangedReloadState::Failed(message) => {
            watch.fail(message);
            return;
        }
    };
    let Some(card) = scripts.card(CardSource::File, &path.display().to_string()) else {
        watch.fail("external loader changed reload lost the File card");
        return;
    };
    note_reload_changed_card(
        scripts,
        core,
        watch,
        account,
        selection,
        &ChangedReloadNote {
            card: &card,
            applied,
            nothing_changed,
            source_before: &source_before,
            source_after: &source_after,
            compiled_before: &compiled_before,
        },
    );
}

/// The applied outcome of a changed reload, as the proof records it.
enum ChangedReloadState {
    /// The reload applied the changed source.
    Applied,
    /// The reload changed nothing.
    NothingChanged,
    /// The reload failed; carries the exact failure text the proof records.
    Failed(String),
}

/// Classify one reload outcome the way the changed-reload pump reads it.
fn changed_reload_state(outcome: &crate::scripts::ReloadOutcome) -> ChangedReloadState {
    if outcome.applied_counts().is_some() {
        ChangedReloadState::Applied
    } else if outcome.is_nothing_changed() {
        ChangedReloadState::NothingChanged
    } else if let Some(error) = outcome.failure() {
        ChangedReloadState::Failed(format!("changed reload: {error}"))
    } else {
        ChangedReloadState::Failed(format!("changed reload: {outcome:?}"))
    }
}

/// One changed-reload File card as the proof records it: the card itself,
/// the reload's applied outcome, and the source hashes the reload observed.
struct ChangedReloadNote<'a, 'b> {
    card: &'a crate::scripts::LoadedCard<'b>,
    applied: bool,
    nothing_changed: bool,
    source_before: &'a str,
    source_after: &'a str,
    compiled_before: &'a str,
}

/// Snapshot the changed source, apply the harmless whitespace change, and
/// begin the reload.
fn begin_changed_reload<Io>(
    scripts: &mut crate::Scripts,
    core: &mut crate::OperatorSession<Io>,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    selection: &Option<crate::scripts::ScriptChoice>,
    pending: &mut Option<ExternalReloadPending>,
) {
    use crate::scripts::CardSource;

    let path = watch.source_path();
    let before_bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            watch.fail(format!("changed reload read {}: {error}", path.display()));
            return;
        }
    };
    let source_before = host_play::external_loader::source_sha256(&before_bytes);
    let compiled_before = scripts
        .card(CardSource::File, &path.display().to_string())
        .map(|card| card.sha256().to_owned())
        .unwrap_or_default();
    if let Err(error) = host_play::external_loader::apply_harmless_whitespace(&path) {
        watch.fail(error);
        return;
    }
    let after_bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            watch.fail(format!("changed reload reread {}: {error}", path.display()));
            return;
        }
    };
    *pending = Some(ExternalReloadPending::Changed {
        path,
        source_before,
        source_after: host_play::external_loader::source_sha256(&after_bytes),
        compiled_before,
    });
    let target = scripts.reload_target(core, Some(account), selection.as_ref());
    scripts.begin_reload(core, target);
}

/// Note one changed-reload File card against the external proof.
fn note_reload_changed_card<Io>(
    scripts: &crate::Scripts,
    core: &crate::OperatorSession<Io>,
    watch: &host_play::external_loader::ExternalWatch,
    account: &str,
    selection: &Option<crate::scripts::ScriptChoice>,
    note: &ChangedReloadNote<'_, '_>,
) {
    use crate::scripts::CardSource;
    use host_play::external_loader::SCRIPT_NAME;

    let card = note.card;
    let count = scripts
        .cards()
        .filter(|candidate| {
            candidate.source() == CardSource::File
                && (candidate.identity_key() == card.identity_key()
                    || candidate.name() == SCRIPT_NAME)
        })
        .count();
    let choice = card.choice();
    let selected =
        selection.as_ref() == Some(&choice) || scripts.pending_browse(account) == Some(&choice);
    let running = core.script_state(account) != crate::scripts::ScriptRunState::Idle;
    watch.note_reload_changed(host_play::external_loader::ReloadedFile {
        registration_count: count,
        applied: note.applied,
        nothing_changed: note.nothing_changed,
        path: card.path(),
        identity_key: &card.identity_key(),
        source_sha_before: note.source_before,
        source_sha_after: note.source_after,
        compiled_sha_before: note.compiled_before,
        compiled_sha_after: card.sha256(),
        selected_file: selected,
        running,
    });
}
