//! Per-account Quester v2 UI state & live snapshot bridge for Panel and TUI.
//!
//! Strictly keys every piece of UI state (queue draft, travel toggles, search
//! filter, minimize/collapse state) by account name in a `BTreeMap` so
//! switching focused accounts never leaks or corrupts another bot's UI state.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{CompiledCardId, Scripts};
use crate::session::OperatorSession;

/// Live Quester v2 telemetry for one account, projected from `script::quester_v2`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuesterLiveView {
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

/// Per-account editable UI state for the floating Questionable-style window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuesterAccountUi {
    pub minimized: bool,
    pub search: String,
    pub remaining_expanded: bool,
    pub picker_expanded: bool,
    pub queue_draft: Vec<String>,
    pub allow_wilderness: bool,
    pub allow_teleports: bool,
    pub allow_bank_fetch: bool,
    pub synced_generation: Option<u64>,
}

impl Default for QuesterAccountUi {
    fn default() -> Self {
        Self {
            minimized: false,
            search: String::new(),
            remaining_expanded: true,
            picker_expanded: false,
            queue_draft: Vec::new(),
            allow_wilderness: false,
            allow_teleports: true,
            allow_bank_fetch: true,
            synced_generation: None,
        }
    }
}

/// Process-local UI state store isolated strictly by account name.
#[derive(Debug, Default)]
pub struct QuesterUiStore {
    accounts: BTreeMap<String, QuesterAccountUi>,
}

impl QuesterUiStore {
    /// Borrow or lazily create the isolated UI state for `account`.
    pub fn for_account_mut(&mut self, account: &str) -> &mut QuesterAccountUi {
        if !self.accounts.contains_key(account) {
            self.accounts
                .insert(account.to_owned(), QuesterAccountUi::default());
        }
        self.accounts
            .get_mut(account)
            .expect("inserted account entry")
    }

    /// Borrow the isolated UI state for `account`, if initialized.
    pub fn for_account(&self, account: &str) -> Option<&QuesterAccountUi> {
        self.accounts.get(account)
    }

    /// Drop UI state for a removed account without touching any sibling account.
    pub fn remove_account(&mut self, account: &str) {
        self.accounts.remove(account);
    }

    /// Synchronize `account`'s queue and travel toggles from its saved
    /// `QuesterV2` settings bag whenever `profiles_generation` advances.
    pub fn sync_from_profile<Io>(
        &mut self,
        scripts: &Scripts,
        core: &OperatorSession<Io>,
        account: &str,
    ) -> &mut QuesterAccountUi {
        let generation = core.profiles_generation();
        let needs_sync = self
            .accounts
            .get(account)
            .is_none_or(|ui| ui.synced_generation != Some(generation));
        if needs_sync {
            let bag = scripts
                .compiled_bag(core, account, CompiledCardId::QUESTER_V2)
                .ok();
            let ui = self.for_account_mut(account);
            if let Some(bag) = bag {
                hydrate_from_bag(ui, &bag);
            }
            ui.synced_generation = Some(generation);
        }
        self.for_account_mut(account)
    }
}

fn hydrate_from_bag(ui: &mut QuesterAccountUi, bag: &serde_json::Map<String, Value>) {
    ui.queue_draft.clear();
    if let Some(arr) = bag.get("quests").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                ui.queue_draft.push(s.to_owned());
            }
        }
    }
    ui.allow_wilderness = bag
        .get("allow_wilderness")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    ui.allow_teleports = bag
        .get("allow_teleports")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    ui.allow_bank_fetch = bag
        .get("allow_bank_fetch")
        .and_then(Value::as_bool)
        .unwrap_or(true);
}

/// Read live Quester v2 state strictly for `account`.
pub fn live_quester_view(account: &str) -> Option<QuesterLiveView> {
    let snap = script::quester_v2::read_ui_state(account)?;
    Some(QuesterLiveView {
        active_quest_id: snap.active_quest_id,
        active_quest_display: snap.active_quest_display,
        stage: snap.stage,
        step_index: snap.step_index,
        step_total: snap.step_total,
        current_task: snap.current_task,
        comment: snap.comment,
        running: snap.running,
        in_combat: snap.in_combat,
        neural_combat: snap.neural_combat,
        preflight_shortages: snap.preflight_shortages,
        remaining_tasks: snap.remaining_tasks,
        queue: snap.queue,
    })
}

/// Bundled Quester v2 `(id, display)` catalog for UI quest pickers.
pub fn available_quester_v2_quests() -> Vec<(String, String)> {
    script::quester_v2::registry::bundled_quest_list()
}

/// Truncate one task row to Questionable's compact 44-character display width.
pub fn truncate_task_label(text: &str) -> String {
    const MAX_LEN: usize = 44;
    if text.chars().count() <= MAX_LEN {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(MAX_LEN - 3).collect();
    format!("{}...", prefix.trim_end())
}

#[cfg(test)]
#[path = "quester_ui_tests.rs"]
mod tests;
