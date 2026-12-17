//! Setting-local feedback for the saved operator settings: which setting
//! has an accepted write still pending, and which one holds a retained
//! failure the front end shows beside it.
//!
//! The book is core state, so closing and reopening a settings window or a
//! popup reconstructs its pending and failed state: dropping the surface
//! cannot swallow a late failure. A failure leaves by the rule of every UI
//! error message (operator 2026-10-23): a later action on the same setting
//! clears it (a new accepted write, or a durable one), and otherwise it
//! expires by itself after [`crate::ERROR_MESSAGE_TIMEOUT`].
//!
//! The book never decides an effect. A setting's effect follows the latest
//! durable snapshot ([`crate::OperatorSession::poll_preferences`]); this
//! book only reports whether a write for it is pending or failed.

use crate::nav_prefs::{NavInterface, NavWalk};
use std::time::Instant;

use crate::command::DrawSwitch;
use crate::error_expiry::ERROR_MESSAGE_TIMEOUT;
use crate::nav_prefs::NavPreference;
use crate::session::Notice;

/// A saved operator setting a front end changes through a command or a
/// core-owned quiet write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// A saved draw switch (capture input, sidecar 50 fps, focused 50 fps).
    Draw(DrawSwitch),
    /// How 3D viewport worlds and render heads stay resident across slots.
    ViewportResidency,
    /// One shared navigation preference (including its acknowledgements).
    Nav(NavPreference),
    /// The danger-routing level (the compound grant and routing members).
    DangerRouting,
    /// The session log file switch (and the sink it opens).
    SessionLog,
    /// Whether combat may start fights with players.
    PvpStartFights,
    /// Friend-or-foe combat target lockout (`friendly_targets`).
    FriendlyTargets,
    /// Which combat engine runs fights (`combat_engine`): legacy state machine or neural policy.
    CombatEngine,
    /// The remembered map-bake warning choice.
    MapBake,
    /// The Quester Paths source folder and its switch.
    QuesterPaths,
    /// A one-time notice's "don't show again".
    Notice(Notice),
    /// The saved Load order, written by a reorder or quietly by a reconcile.
    ProfileOrder,
}

impl Setting {
    /// Every setting identity, for bounded failure expiry reporting.
    pub(crate) const ALL: [Self; 23] = [
        Self::Draw(DrawSwitch::CaptureInput),
        Self::Draw(DrawSwitch::SidecarFullRate),
        Self::Draw(DrawSwitch::FocusedFullRate),
        Self::ViewportResidency,
        Self::Nav(NavPreference::Interface(NavInterface::ShowSpecialAreas)),
        Self::Nav(NavPreference::Interface(
            NavInterface::PauseScriptOnManualWalkAbort,
        )),
        Self::Nav(NavPreference::Walk(NavWalk::AllowTeleports)),
        Self::Nav(NavPreference::Walk(NavWalk::AllowWilderness)),
        Self::Nav(NavPreference::Walk(NavWalk::AllowBankFetch)),
        Self::Nav(NavPreference::Walk(NavWalk::AllowDangerZones)),
        Self::Nav(NavPreference::Walk(NavWalk::AllowPrereqDialogue)),
        Self::Nav(NavPreference::Walk(NavWalk::AllowQuestStart)),
        Self::DangerRouting,
        Self::SessionLog,
        Self::PvpStartFights,
        Self::FriendlyTargets,
        Self::CombatEngine,
        Self::MapBake,
        Self::QuesterPaths,
        Self::Notice(Notice::BackgroundBots),
        Self::Notice(Notice::RenderAllWarning),
        Self::Notice(Notice::QuesterPaths),
        Self::ProfileOrder,
    ];

    /// Stable identity for a setting-event record.
    pub(crate) const fn identity(self) -> &'static str {
        match self {
            Self::Draw(_) | Self::ViewportResidency => render_setting_identity(self),
            Self::Nav(preference) => preference.setting_identity(),
            Self::DangerRouting => "danger routing",
            Self::SessionLog => "session file setting",
            Self::PvpStartFights | Self::FriendlyTargets | Self::CombatEngine => {
                combat_setting_identity(self)
            }
            Self::MapBake => "map bake choice",
            Self::QuesterPaths => "Quest Paths settings",
            Self::Notice(notice) => notice_identity(notice),
            Self::ProfileOrder => "profile order",
        }
    }
}

/// Stable identity for a PvP or friend-or-foe combat setting.
const fn combat_setting_identity(setting: Setting) -> &'static str {
    match setting {
        Setting::PvpStartFights => "start fights with players",
        Setting::FriendlyTargets => "friendly target lockout",
        Setting::CombatEngine => "combat engine",
        _ => unreachable!(),
    }
}

/// Stable identity for a draw or viewport-residency setting.
const fn render_setting_identity(setting: Setting) -> &'static str {
    match setting {
        Setting::Draw(switch) => switch_identity(switch),
        Setting::ViewportResidency => "viewport residency",
        _ => unreachable!(),
    }
}

/// The stable identity of one draw switch.
const fn switch_identity(switch: DrawSwitch) -> &'static str {
    match switch {
        DrawSwitch::CaptureInput => "capture",
        DrawSwitch::SidecarFullRate => "sidecar_50",
        DrawSwitch::FocusedFullRate => "focused_50",
        DrawSwitch::GameRenderer => "game renderer",
        DrawSwitch::LiveFullRate => "live full rate",
    }
}

/// The stable identity of one notice acknowledgement.
const fn notice_identity(notice: Notice) -> &'static str {
    match notice {
        Notice::BackgroundBots => "background bots notice",
        Notice::RenderAllWarning => "render all warning",
        Notice::QuesterPaths => "Quest Paths notice",
    }
}

/// What a front end shows beside a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingStatus<'a> {
    /// No write is pending and no failure is retained.
    Saved,
    /// An accepted write has not reached its terminal result.
    Pending,
    /// The retained failure text (a write that was refused or failed, or a
    /// runtime effect of a saved choice that could not start).
    Failed(&'a str),
}

#[derive(Debug)]
struct Failure {
    text: Box<str>,
    since: Instant,
}

#[derive(Debug)]
struct Entry {
    setting: Setting,
    pending: u32,
    failure: Option<Failure>,
}

/// Pending counts and retained failures of every setting. At most one entry
/// per [`Setting`] value, so the book is bounded by the enum.
#[derive(Debug, Default)]
pub(crate) struct SettingBook {
    entries: Vec<Entry>,
}

impl SettingBook {
    fn entry(&mut self, setting: Setting) -> &mut Entry {
        match self.entries.iter().position(|e| e.setting == setting) {
            Some(index) => &mut self.entries[index],
            None => {
                self.entries.push(Entry {
                    setting,
                    pending: 0,
                    failure: None,
                });
                self.entries.last_mut().expect("an entry was just pushed")
            }
        }
    }

    fn find(&self, setting: Setting) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.setting == setting)
    }

    /// A write for `setting` was accepted: it is pending, and the newer
    /// action clears the failure it resolves.
    pub(crate) fn begin(&mut self, setting: Setting) {
        let entry = self.entry(setting);
        entry.pending = entry.pending.saturating_add(1);
        entry.failure = None;
    }

    /// An accepted write for `setting` became durable.
    pub(crate) fn succeed(&mut self, setting: Setting) {
        let entry = self.entry(setting);
        entry.pending = entry.pending.saturating_sub(1);
        entry.failure = None;
    }

    /// An accepted write for `setting` failed or was cancelled.
    pub(crate) fn fail(&mut self, setting: Setting, text: String, now: Instant) {
        let entry = self.entry(setting);
        entry.pending = entry.pending.saturating_sub(1);
        entry.failure = Some(Failure {
            text: text.into(),
            since: now,
        });
    }

    /// A write for `setting` was refused before it was accepted, or its
    /// saved choice could not take effect: no pending count changes.
    pub(crate) fn fail_now(&mut self, setting: Setting, text: String, now: Instant) {
        self.entry(setting).failure = Some(Failure {
            text: text.into(),
            since: now,
        });
    }

    /// Clear a retained failure: the action that resolves it happened.
    pub(crate) fn clear_failure(&mut self, setting: Setting) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.setting == setting) {
            entry.failure = None;
        }
    }

    /// Drop every failure that has stood for the error timeout.
    pub(crate) fn expire(&mut self, now: Instant) {
        for entry in &mut self.entries {
            if entry.failure.as_ref().is_some_and(|failure| {
                now.saturating_duration_since(failure.since) >= ERROR_MESSAGE_TIMEOUT
            }) {
                entry.failure = None;
            }
        }
    }

    pub(crate) fn status(&self, setting: Setting) -> SettingStatus<'_> {
        match self.find(setting) {
            Some(Entry { pending, .. }) if *pending > 0 => SettingStatus::Pending,
            Some(Entry {
                failure: Some(failure),
                ..
            }) => SettingStatus::Failed(&failure.text),
            _ => SettingStatus::Saved,
        }
    }

    /// The retained failure text of `setting`, even while a newer write is
    /// pending (never both: a new accepted write clears the failure).
    pub(crate) fn failure(&self, setting: Setting) -> Option<&str> {
        self.find(setting)
            .and_then(|entry| entry.failure.as_ref())
            .map(|failure| &*failure.text)
    }

    /// When the earliest retained failure expires, for a front end that
    /// sleeps between frames.
    pub(crate) fn next_expiry(&self) -> Option<Instant> {
        self.entries
            .iter()
            .filter_map(|entry| entry.failure.as_ref())
            .map(|failure| failure.since + ERROR_MESSAGE_TIMEOUT)
            .min()
    }
}
