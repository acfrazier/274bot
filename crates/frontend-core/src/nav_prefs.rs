#[cfg(any(test, feature = "test-support"))]
use std::io;

use host::{local_state::Update, DangerLevel};

use crate::prefs::{PreferenceError, PreferencePatch, UiPreferences};

/// A boolean inside the shared `panel-ui.json` `nav` object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavPreference {
    Walk(NavWalk),
    Interface(NavInterface),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavWalk {
    /// Global permission for every walk to use teleports.
    AllowTeleports,
    /// Global permission for every walk to enter the wilderness.
    AllowWilderness,
    /// Global permission for manual WalkTo to use BankBudget fetch.
    AllowBankFetch,
    /// Global permission override for every walk to enter danger zones.
    AllowDangerZones,
    /// Global permission for every walk to run dialogue steps.
    AllowPrereqDialogue,
    /// Global permission for every walk to start quests.
    AllowQuestStart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavInterface {
    /// Whether the TUI map paints the content-defined special areas.
    ShowSpecialAreas,
    /// Whether qualifying manual movement pauses the owning script.
    PauseScriptOnManualWalkAbort,
}

impl NavPreference {
    fn key_and_default(self) -> (&'static str, bool) {
        match self {
            NavPreference::Interface(NavInterface::ShowSpecialAreas) => {
                ("show_special_areas", false)
            }
            NavPreference::Interface(NavInterface::PauseScriptOnManualWalkAbort) => {
                ("pause_script_on_manual_walk_abort", true)
            }
            NavPreference::Walk(NavWalk::AllowTeleports) => ("allow_teleports", false),
            NavPreference::Walk(NavWalk::AllowWilderness) => ("allow_wilderness", false),
            NavPreference::Walk(NavWalk::AllowBankFetch) => ("allow_bank_fetch", false),
            NavPreference::Walk(NavWalk::AllowDangerZones) => (
                "allow_danger_zones",
                DangerLevel::default() == DangerLevel::Always,
            ),
            NavPreference::Walk(NavWalk::AllowPrereqDialogue) => ("allow_prereq_dialogue", true),
            NavPreference::Walk(NavWalk::AllowQuestStart) => ("allow_quest_start", true),
        }
    }

    /// Stable recorder identity for this shared navigation setting.
    pub(crate) const fn setting_identity(self) -> &'static str {
        match self {
            NavPreference::Interface(NavInterface::ShowSpecialAreas) => "nav.show_special_areas",
            NavPreference::Interface(NavInterface::PauseScriptOnManualWalkAbort) => {
                "nav.pause_script_on_manual_walk_abort"
            }
            NavPreference::Walk(NavWalk::AllowTeleports) => "nav.allow_teleports",
            NavPreference::Walk(NavWalk::AllowWilderness) => "nav.allow_wilderness",
            NavPreference::Walk(NavWalk::AllowBankFetch) => "nav.allow_bank_fetch",
            NavPreference::Walk(NavWalk::AllowDangerZones) => "nav.allow_danger_zones",
            NavPreference::Walk(NavWalk::AllowPrereqDialogue) => "nav.allow_prereq_dialogue",
            NavPreference::Walk(NavWalk::AllowQuestStart) => "nav.allow_quest_start",
        }
    }
}
/// Read one shared nested nav boolean through the process service's
/// preferences, with its legacy default. (Changing it is the
/// `SetNavPreference` command.)
pub fn nav_preference(
    preferences: &UiPreferences,
    preference: NavPreference,
) -> Result<bool, PreferenceError> {
    let (key, default) = preference.key_and_default();
    Ok(preferences
        .document()?
        .get("nav")
        .and_then(|value| value.get(key).and_then(serde_json::Value::as_bool))
        .unwrap_or(default))
}

/// Submit one shared nested nav boolean without waiting.
/// The service merges only that member into its latest durable document.
pub(crate) fn write_nav_preference(
    preferences: &UiPreferences,
    preference: NavPreference,
    enabled: bool,
) -> Result<Update, PreferenceError> {
    let (key, _) = preference.key_and_default();
    preferences.begin_patch(PreferencePatch::member(
        &["nav", key],
        Some(serde_json::Value::Bool(enabled)),
    )?)
}

/// Fixture seam: arrange a stored nav boolean as another writer would
/// (front-end tests), durable when it returns.
#[cfg(any(test, feature = "test-support"))]
pub fn write_nav_preference_for_test(
    preferences: &UiPreferences,
    preference: NavPreference,
    enabled: bool,
) -> io::Result<()> {
    crate::prefs::settled_for_test(write_nav_preference(preferences, preference, enabled))
}
