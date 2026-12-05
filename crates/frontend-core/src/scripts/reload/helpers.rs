use std::path::Path;

use super::types::{ReloadWarning, CATALOG_CARD_NOT_CHECKED};
use crate::scripts::slot_names;
use crate::session::OperatorSession;

pub(super) fn newly_paused_during<Io>(
    core: &OperatorSession<Io>,
    warning: &ReloadWarning,
) -> Option<Vec<String>> {
    let found: Vec<String> = warning
        .running
        .iter()
        .filter(|name| is_newly_paused(core, warning, name))
        .cloned()
        .collect();
    (!found.is_empty()).then_some(found)
}

fn is_newly_paused<Io>(core: &OperatorSession<Io>, warning: &ReloadWarning, name: &str) -> bool {
    core.play()
        .is_some_and(|p| p.script_state(name) == script::RunState::Paused)
        && !warning.paused_during_prep.iter().any(|n| n == name)
}

pub(super) fn logout_pending<Io>(core: &OperatorSession<Io>, name: &str) -> bool {
    core.fleet().latched(name)
        || core
            .play()
            .and_then(|p| p.arm(name))
            .is_some_and(|arm| arm.wants_logout())
}

/// Slots whose current run is card `key`: (running or starting, paused).
pub(super) fn slots_with_identity<Io>(
    core: &OperatorSession<Io>,
    key: &str,
) -> (Vec<String>, Vec<String>) {
    let mut running = Vec::new();
    let mut paused = Vec::new();
    let Some(play) = core.play() else {
        return (running, paused);
    };
    for name in slot_names(core) {
        if play.script_source_identity(&name).as_deref() != Some(key) {
            continue;
        }
        match play.script_state(&name) {
            script::RunState::Running | script::RunState::Starting => running.push(name),
            script::RunState::Paused => paused.push(name),
            _ => {}
        }
    }
    (running, paused)
}

pub(super) fn generations_for<Io>(
    core: &OperatorSession<Io>,
    names: &[String],
) -> Vec<(String, u64)> {
    let Some(play) = core.play() else {
        return Vec::new();
    };
    let mut generations = Vec::new();
    for name in names {
        if let Some(generation) = play.script_runtime_generation(name) {
            generations.push((name.clone(), generation));
        }
    }
    generations
}

pub(super) fn lookups_match(source: script::ScriptSource, a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    source == script::ScriptSource::File
        && (script::paths_match(a, Path::new(b)) || script::paths_match(b, Path::new(a)))
}

pub(super) fn catalog_set_fingerprint(diff: &script_js::CatalogDiff) -> String {
    let mut fps = Vec::new();
    for name in diff.added.iter().chain(&diff.changed) {
        if let Some(fingerprint) = diff.current_fingerprint(name) {
            fps.push((name.clone(), fingerprint.to_string()));
        }
    }
    catalog_set_fingerprint_from_diff(&diff.added, &diff.changed, &diff.removed, &fps)
}

pub(super) fn catalog_set_fingerprint_from_diff(
    added: &[String],
    changed: &[String],
    removed: &[String],
    fps: &[(String, String)],
) -> String {
    let mut fps = fps.to_vec();
    fps.sort();
    let mut parts = vec![
        format!("a:{}", added.join(",")),
        format!("c:{}", changed.join(",")),
        format!("r:{}", removed.join(",")),
    ];
    for (name, fp) in fps {
        parts.push(format!("{name}={fp}"));
    }
    parts.join("|")
}

pub(super) fn format_reload_failures(
    restarted: usize,
    stopped_paused: usize,
    errors: &[String],
) -> String {
    format!(
        "reload: restarted {restarted}, stopped paused {stopped_paused}, failed {}: {}",
        errors.len(),
        errors.join("; ")
    )
}

/// The operator line naming cards that were loaded without validation.
pub(super) fn not_checked_line(names: &[String]) -> String {
    format!("{}: {CATALOG_CARD_NOT_CHECKED}", names.join(", "))
}

/// The confirmation text for a warning: exactly which runs are replaced.
pub(super) fn reload_warning_text(w: &ReloadWarning) -> String {
    let mut parts = vec!["reload will replace running bots".to_string()];
    if !w.running.is_empty() {
        parts.push(format!("running: {}", w.running.join(", ")));
    }
    if !w.paused.is_empty() {
        parts.push(format!(
            "paused bots will be stopped: {}",
            w.paused.join(", ")
        ));
    }
    if !w.paused_during_prep.is_empty() {
        parts.push(format!(
            "paused during prepare: {}",
            w.paused_during_prep.join(", ")
        ));
    }
    parts.push(format!("card {}", w.identity_key));
    parts.join(" — ")
}
