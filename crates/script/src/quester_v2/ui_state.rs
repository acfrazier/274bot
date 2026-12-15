//! Per-account isolated UI telemetry for the Questionable-style floating ImGui
//! window (`panel`) and TUI pane (`tui`).
//!
//! Strictly keyed by account/profile name so flipping between accounts in the
//! fleet immediately swaps to that account's exact quest, progress, shortages,
//! remaining tasks, and queue without cross-account leakage.

use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

/// Read-only snapshot of one account's Quester state rendered by Panel and TUI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuesterUiSnapshot {
    pub active_quest_id: Option<String>,
    pub active_quest_display: Option<String>,
    pub stage: Option<i32>,
    pub step_index: usize,
    pub step_total: usize,
    pub current_task: String,
    pub comment: String,
    pub running: bool,
    pub in_combat: bool,
    pub neural_combat: bool,
    pub preflight_shortages: Vec<String>,
    pub remaining_tasks: Vec<String>,
    pub queue: Vec<String>,
}

static UI_STATES: LazyLock<RwLock<BTreeMap<String, QuesterUiSnapshot>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

/// Publish the latest [`QuesterUiSnapshot`] for `account`.
pub fn publish_ui_state(account: &str, snapshot: QuesterUiSnapshot) {
    if account.is_empty() {
        return;
    }
    if let Ok(mut map) = UI_STATES.write() {
        map.insert(account.to_owned(), snapshot);
    }
}

/// Read the latest [`QuesterUiSnapshot`] for `account`, or `None` if never started.
pub fn read_ui_state(account: &str) -> Option<QuesterUiSnapshot> {
    UI_STATES
        .read()
        .ok()
        .and_then(|map| map.get(account).cloned())
}

/// Remove the published UI snapshot for `account` (e.g. on account removal/reset).
pub fn clear_ui_state(account: &str) {
    if let Ok(mut map) = UI_STATES.write() {
        map.remove(account);
    }
}
