//! Preference and notice rows of the command seam: the draw policy, the
//! shared navigation preferences and danger level, the session log file,
//! the map-bake choice, the Quester Paths settings and reload, the one-time
//! notices and Save log.
//!
//! Every operator preference is written here, through the process
//! local-state service's preferences document; a front end writes only its
//! own presentation state ([`crate::UiPreferences::begin_patch`]).

use api::identity::RequestId;
use host_play::local_state::QueuedUpdate;

use super::commands::{no_model, Applied};
use crate::command::{DrawSwitch, Rejection};
use crate::map_bake::MapBakeChoice;
use crate::nav_prefs::NavPreference;
use crate::setting::Setting;
use crate::walk_permissions::DangerLevel;

mod policy;
mod rows;
mod sync;

/// The panel preference key of "capture input" (absent = on).
pub const CAPTURE_KEY: &str = "capture";
/// The panel preference key of "sidecar 50 fps" (absent = off).
pub const SIDECAR_50_KEY: &str = "sidecar_50";
/// The panel preference key of "focused 50 fps" (absent = on).
pub const FOCUSED_50_KEY: &str = "focused_50";
/// The panel preference key of the render-all warning's "Don't show again".
pub const RENDER_ALL_WARNING_ACK_KEY: &str = "render_all_warning_ack";

/// One preference row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrefRow {
    Draw(DrawSwitch, bool),
    ViewportResidency(crate::prefs::ViewportResidency),
    Nav(NavPreference, bool),
    Danger(DangerLevel),
    SessionLog(bool),
    PvpStartFights(bool),
    TreatVaultFriendly(bool),
    AddExtraFriendly,
    RemoveExtraFriendly,
    LuauRuntime(bool),
    MapBake(MapBakeChoice),
    QuesterPaths,
    ReloadQuesterPaths,
    AcknowledgeNotice,
    SaveLog,
}

/// The one-time notices [`OperatorCommand::AcknowledgeNotice`] answers
/// (staged with [`OperatorSession::stage_notice`]). The walk-permission
/// notice is a navigation preference ([`NavPreference::ScriptScopeNoticeAck`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// "Other profiles keep running in the background": don't show again.
    BackgroundBots,
    /// The render-all warning: don't show again.
    RenderAllWarning,
    /// The Quester Paths status line: dismiss it.
    QuesterPaths,
    /// The first-enable experimental Luau warning.
    ExperimentalLuau,
}

/// Maximum saved-setting transitions kept for a watching front end. If a
/// producer reaches this bound, the drained batch reports that it is
/// incomplete.
pub const SETTING_EVENTS_CAP: usize = 256;

/// The save state one [`SettingEvent`] reports for its setting. Owners
/// report accepted writes, durable writes, failures, and explicit failure
/// removal. A failure that still belongs to its owner stays failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingEventState {
    /// An accepted write has not reached its terminal result.
    Pending,
    /// A write failed; the event's error text says why.
    Failed,
    /// The owner removed a retained failure, including by expiry.
    Cleared,
    /// A write became durable.
    Saved,
}

/// One saved-setting transition, recorded only while a front end watches
/// ([`OperatorSession::watch_setting_events`]) and drained with
/// [`OperatorSession::take_setting_events`]. `setting` is a stable identity,
/// separate from the descriptive `what` used in command failure details.
#[derive(Debug, PartialEq, Eq)]
pub struct SettingEvent {
    setting: String,
    state: SettingEventState,
    error: Option<String>,
}

impl SettingEvent {
    /// One transition of `setting` into `state`; `error` is the failure
    /// text for [`SettingEventState::Failed`], `None` otherwise.
    pub fn new(setting: String, state: SettingEventState, error: Option<String>) -> Self {
        Self {
            setting,
            state,
            error,
        }
    }

    /// The setting the write saves.
    pub fn setting(&self) -> &str {
        &self.setting
    }

    /// The state the write entered.
    pub fn state(&self) -> SettingEventState {
        self.state
    }

    /// The failure text; `Some` only for [`SettingEventState::Failed`].
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// The panel's draw policy: the saved draw switches and the run-only full
/// rate. A front end reads it to mirror the switches onto its renderer; it
/// changes only through [`OperatorCommand::SetDraw`].
#[derive(Debug, PartialEq, Eq)]
pub struct DrawPolicy {
    capture: bool,
    sidecar_50: bool,
    focused_50: bool,
    live_full_rate: bool,
    persist: bool,
}

/// The draw switches a [`DrawPolicy`] starts from, and whether changes persist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawSettings {
    pub capture: bool,
    pub sidecar_50: bool,
    pub focused_50: bool,
    pub persist: bool,
}

impl DrawPolicy {
    /// A policy with these saved values. With `persist` false (a live
    /// harness run) changes are not written.
    pub fn new(settings: DrawSettings) -> Self {
        let DrawSettings {
            capture,
            sidecar_50,
            focused_50,
            persist,
        } = settings;
        Self {
            capture,
            sidecar_50,
            focused_50,
            live_full_rate: false,
            persist,
        }
    }

    /// The saved policy in `preferences` (absent keys take their
    /// defaults: capture on, sidecar 50 fps off, focused 50 fps on).
    pub fn restore(preferences: &crate::UiPreferences, persist: bool) -> Self {
        Self::new(DrawSettings {
            capture: saved_bool(preferences, CAPTURE_KEY, true),
            sidecar_50: saved_bool(preferences, SIDECAR_50_KEY, false),
            focused_50: saved_bool(preferences, FOCUSED_50_KEY, true),
            persist,
        })
    }

    /// Whether changes are written (off for a live harness run, whose
    /// draw setup is never the operator's).
    pub fn set_persist(&mut self, persist: bool) {
        self.persist = persist;
    }

    /// "capture input".
    pub fn capture(&self) -> bool {
        self.capture
    }

    /// "sidecar 50 fps".
    pub fn sidecar_50(&self) -> bool {
        self.sidecar_50
    }

    /// "focused 50 fps".
    pub fn focused_50(&self) -> bool {
        self.focused_50
    }

    /// "full rate (this run)".
    pub fn live_full_rate(&self) -> bool {
        self.live_full_rate
    }

    /// The saved preference key of `switch`; `None` for a switch that is
    /// not saved (the per-member renderer, this run's full rate).
    pub const fn key(switch: DrawSwitch) -> Option<&'static str> {
        match switch {
            DrawSwitch::CaptureInput => Some(CAPTURE_KEY),
            DrawSwitch::SidecarFullRate => Some(SIDECAR_50_KEY),
            DrawSwitch::FocusedFullRate => Some(FOCUSED_50_KEY),
            DrawSwitch::GameRenderer | DrawSwitch::LiveFullRate => None,
        }
    }

    /// Set `switch`; `true` when the value changed.
    fn set(&mut self, switch: DrawSwitch, on: bool) -> bool {
        let slot = match switch {
            DrawSwitch::CaptureInput => &mut self.capture,
            DrawSwitch::SidecarFullRate => &mut self.sidecar_50,
            DrawSwitch::FocusedFullRate => &mut self.focused_50,
            DrawSwitch::LiveFullRate => &mut self.live_full_rate,
            DrawSwitch::GameRenderer => return true,
        };
        std::mem::replace(slot, on) != on
    }

    /// The current value of a saved `switch`; `None` for one that is not
    /// saved.
    fn value(&self, switch: DrawSwitch) -> Option<bool> {
        match switch {
            DrawSwitch::CaptureInput => Some(self.capture),
            DrawSwitch::SidecarFullRate => Some(self.sidecar_50),
            DrawSwitch::FocusedFullRate => Some(self.focused_50),
            DrawSwitch::GameRenderer | DrawSwitch::LiveFullRate => None,
        }
    }

    /// The value `document` holds for a saved `switch` (absent keys take
    /// their defaults: capture on, sidecar 50 fps off, focused 50 fps on).
    fn saved_in(document: &serde_json::Map<String, serde_json::Value>, switch: DrawSwitch) -> bool {
        let default = !matches!(switch, DrawSwitch::SidecarFullRate);
        Self::key(switch)
            .and_then(|key| document.get(key))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(default)
    }
}

/// The saved bool at `key`; absent or non-bool keys take `default`.
fn saved_bool(preferences: &crate::UiPreferences, key: &str, default: bool) -> bool {
    preferences
        .value(key)
        .and_then(|value| value.as_bool())
        .unwrap_or(default)
}

fn luau_unavailable() -> Applied {
    Applied::Rejected(
        Rejection::NotApplicable,
        Some(crate::luau_prefs::UNAVAILABLE_REFUSAL.into()),
    )
}

fn no_store() -> Applied {
    Applied::Rejected(
        Rejection::NotApplicable,
        Some("preferences: no preferences store is bound".into()),
    )
}

fn not_staged(what: &str) -> Applied {
    Applied::Rejected(
        Rejection::NotStaged,
        Some(format!("{what}: nothing staged")),
    )
}

/// A saved-setting command whose write is still queued on the writer
/// thread.
pub(super) struct PrefWriteWatch {
    pub(super) request: RequestId,
    pub(super) queued: QueuedUpdate,
    /// The setting that shows this write's pending and failed state.
    pub(super) setting: Setting,
    /// What the write saves, for a failure's detail.
    pub(super) what: &'static str,
    /// Viewport residency to apply and audit-log once this write is durable.
    pub(super) residency_log: Option<crate::prefs::ViewportResidency>,
}

/// A saved-setting write the preference queue refused before accepting it:
/// the command is refused (one `info` line at the command boundary), not
/// failed.
fn write_refused(text: String) -> Applied {
    Applied::Rejected(Rejection::WriteRefused, Some(text))
}

fn not_accepted(what: &str, error: &crate::prefs::PreferenceError) -> Applied {
    write_refused(format!("{what}: {error}"))
}

/// What a setting shows for a save that failed. A save whose COMMIT ended in
/// a disk error that the database could not settle may be stored, so it is
/// neither "not saved" nor retried: it says its outcome is unknown (plan
/// §4.2). `subject` names what the save was for when the setting has no row
/// of its own.
pub(super) fn save_failure_text(
    subject: Option<&str>,
    error: &crate::prefs::PreferenceError,
) -> String {
    match (subject, error.outcome_unknown()) {
        (None, false) => format!("Not saved: {error}"),
        (None, true) => format!("Save outcome unknown: {error}"),
        (Some(subject), false) => format!("{subject} not saved: {error}"),
        (Some(subject), true) => format!("{subject} save outcome unknown: {error}"),
    }
}
