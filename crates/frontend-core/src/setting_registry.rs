//! The one declarative table of saved operator settings and the per-poll
//! pending summary every front end reads.
//!
//! [`Setting::index`] matches every variant exhaustively, so a new setting
//! fails to compile until it has a slot; the table's round trip through
//! that index is asserted at compile time.

use crate::command::DrawSwitch;
use crate::nav_prefs::{NavInterface, NavPreference, NavWalk};
use crate::session::Notice;
use crate::setting::Setting;

/// One saved setting and its stable event-record identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingSpec {
    pub setting: Setting,
    pub identity: &'static str,
}

/// How many distinct [`Setting`] values exist.
pub const SETTING_COUNT: usize = 25;

const fn nav(preference: NavPreference) -> SettingSpec {
    SettingSpec {
        setting: Setting::Nav(preference),
        identity: preference.setting_identity(),
    }
}

const fn spec(setting: Setting, identity: &'static str) -> SettingSpec {
    SettingSpec { setting, identity }
}

/// Every setting in [`Setting::index`] order.
pub const SETTING_SPECS: [SettingSpec; SETTING_COUNT] = [
    spec(Setting::Draw(DrawSwitch::GameRenderer), "game renderer"),
    spec(Setting::Draw(DrawSwitch::CaptureInput), "capture"),
    spec(Setting::Draw(DrawSwitch::SidecarFullRate), "sidecar_50"),
    spec(Setting::Draw(DrawSwitch::FocusedFullRate), "focused_50"),
    spec(Setting::Draw(DrawSwitch::LiveFullRate), "live full rate"),
    spec(Setting::ViewportResidency, "viewport residency"),
    nav(NavPreference::Interface(NavInterface::ShowSpecialAreas)),
    nav(NavPreference::Interface(
        NavInterface::PauseScriptOnManualWalkAbort,
    )),
    nav(NavPreference::Walk(NavWalk::AllowTeleports)),
    nav(NavPreference::Walk(NavWalk::AllowWilderness)),
    nav(NavPreference::Walk(NavWalk::AllowBankFetch)),
    nav(NavPreference::Walk(NavWalk::AllowDangerZones)),
    nav(NavPreference::Walk(NavWalk::AllowPrereqDialogue)),
    nav(NavPreference::Walk(NavWalk::AllowQuestStart)),
    spec(Setting::DangerRouting, "danger routing"),
    spec(Setting::SessionLog, "session file setting"),
    spec(Setting::PvpStartFights, "start fights with players"),
    spec(Setting::FriendlyTargets, "friendly target lockout"),
    spec(Setting::CombatEngine, "combat engine"),
    spec(Setting::MapBake, "map bake choice"),
    spec(Setting::QuesterPaths, "Quest Paths settings"),
    spec(
        Setting::Notice(Notice::BackgroundBots),
        "background bots notice",
    ),
    spec(
        Setting::Notice(Notice::RenderAllWarning),
        "render all warning",
    ),
    spec(Setting::Notice(Notice::QuesterPaths), "Quest Paths notice"),
    spec(Setting::ProfileOrder, "profile order"),
];

const _: () = {
    let mut index = 0;
    while index < SETTING_COUNT {
        assert!(SETTING_SPECS[index].setting.index() == index);
        index += 1;
    }
    assert!(SETTING_COUNT <= u32::BITS as usize);
};

impl Setting {
    /// Every setting identity, in registry order.
    pub const ALL: [Self; SETTING_COUNT] = {
        let mut all = [Self::ProfileOrder; SETTING_COUNT];
        let mut index = 0;
        while index < SETTING_COUNT {
            all[index] = SETTING_SPECS[index].setting;
            index += 1;
        }
        all
    };

    /// This setting's slot in [`SETTING_SPECS`].
    pub const fn index(self) -> usize {
        match self {
            Self::Draw(switch) => draw_index(switch),
            Self::ViewportResidency => 5,
            Self::Nav(preference) => 6 + nav_index(preference),
            Self::DangerRouting => 14,
            Self::SessionLog => 15,
            Self::PvpStartFights | Self::FriendlyTargets | Self::CombatEngine => combat_index(self),
            Self::MapBake => 19,
            Self::QuesterPaths => 20,
            Self::Notice(notice) => 21 + notice_index(notice),
            Self::ProfileOrder => 24,
        }
    }

    /// This setting's registry descriptor.
    pub const fn spec(self) -> &'static SettingSpec {
        &SETTING_SPECS[self.index()]
    }
}

const fn draw_index(switch: DrawSwitch) -> usize {
    match switch {
        DrawSwitch::GameRenderer => 0,
        DrawSwitch::CaptureInput => 1,
        DrawSwitch::SidecarFullRate => 2,
        DrawSwitch::FocusedFullRate => 3,
        DrawSwitch::LiveFullRate => 4,
    }
}

const fn nav_index(preference: NavPreference) -> usize {
    match preference {
        NavPreference::Interface(NavInterface::ShowSpecialAreas) => 0,
        NavPreference::Interface(NavInterface::PauseScriptOnManualWalkAbort) => 1,
        NavPreference::Walk(NavWalk::AllowTeleports) => 2,
        NavPreference::Walk(NavWalk::AllowWilderness) => 3,
        NavPreference::Walk(NavWalk::AllowBankFetch) => 4,
        NavPreference::Walk(NavWalk::AllowDangerZones) => 5,
        NavPreference::Walk(NavWalk::AllowPrereqDialogue) => 6,
        NavPreference::Walk(NavWalk::AllowQuestStart) => 7,
    }
}

const fn combat_index(setting: Setting) -> usize {
    match setting {
        Setting::PvpStartFights => 16,
        Setting::FriendlyTargets => 17,
        _ => 18,
    }
}

const fn notice_index(notice: Notice) -> usize {
    match notice {
        Notice::BackgroundBots => 0,
        Notice::RenderAllWarning => 1,
        Notice::QuesterPaths => 2,
    }
}

/// Which settings have an accepted write without a terminal result, read
/// once per poll. A bit per [`Setting::index`]: copying it allocates nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PendingSettingMap {
    bits: u32,
}

impl PendingSettingMap {
    /// Every setting pending: a run that saves nothing holds every draft.
    pub const fn all() -> Self {
        Self {
            bits: u32::MAX >> (u32::BITS as usize - SETTING_COUNT),
        }
    }

    /// Mark `setting` pending.
    pub fn insert(&mut self, setting: Setting) {
        self.bits |= 1 << setting.index();
    }

    /// Whether `setting` has a write pending.
    pub const fn contains(self, setting: Setting) -> bool {
        self.bits & (1 << setting.index()) != 0
    }

    /// Whether no setting has a write pending.
    pub const fn is_empty(self) -> bool {
        self.bits == 0
    }

    /// Drop the unsettled `draft` of `setting` once its write is no longer
    /// pending (it landed or failed): the control then shows the saved value.
    pub fn settle_draft<T>(self, setting: Setting, draft: &mut Option<T>) {
        if !self.contains(setting) {
            *draft = None;
        }
    }
}

const LAMP_SKILL_COUNT: usize = {
    let mut count = 0;
    let mut index = 0;
    while index < api::Skill::count {
        if !is_placeholder(api::Skill::names[index]) {
            count += 1;
        }
        index += 1;
    }
    count
};

const LAMP_SKILLS: [&str; LAMP_SKILL_COUNT] = {
    let mut skills = [""; LAMP_SKILL_COUNT];
    let mut next = 0;
    let mut index = 0;
    while index < api::Skill::count {
        let name = api::Skill::names[index];
        if !is_placeholder(name) {
            skills[next] = name;
            next += 1;
        }
        index += 1;
    }
    skills
};

const fn is_placeholder(name: &str) -> bool {
    matches!(name.as_bytes().first(), Some(b'-'))
}

/// The skills a Genie lamp reward can name, in the client skill table's
/// order without its unused slots. Every front end offers exactly these.
pub const fn lamp_skill_names() -> &'static [&'static str] {
    &LAMP_SKILLS
}

#[cfg(test)]
#[path = "setting_registry_tests.rs"]
mod tests;
