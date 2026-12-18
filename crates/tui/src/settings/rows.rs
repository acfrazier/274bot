//! The settings popup's rows as one declarative table: each row's identity,
//! the handler group its Enter/Space goes to, its lead-in, and the saved
//! settings whose pending or failed state shows beside it.

use frontend_core::nav_prefs::{NavInterface, NavWalk};
use frontend_core::{NavPreference, Setting};

/// One row of the settings popup, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum SettingsRow {
    #[default]
    RandomEvents,
    LampSkill,
    LampAuto,
    Event,
    EventPolicy,
    Teleports,
    Wilderness,
    BankFetch,
    DangerZones,
    PrereqDialogue,
    QuestStart,
    ManualWalkPause,
    MapBake,
    Memory,
    PathsEnabled,
    PathsFolder,
    ReloadPaths,
    CurePoison,
    StartFights,
    CombatEngine,
    ViewportResidency,
    TreatVaultFriendly,
    ExtraFriendly,
}

/// Which Enter/Space handler a row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowGroup {
    Profile,
    Event,
    Walk,
    Shared,
    Survival,
    Quester,
    Optional,
}

/// The lead-in drawn above a row: fixed text, or text the popup builds per
/// frame from its current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowHeader {
    None,
    Note(&'static str),
    Heading(&'static str),
    PolicyHelp,
    QuesterHeading,
    CombatNote,
}

/// One row's descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsRowSpec {
    pub row: SettingsRow,
    pub group: RowGroup,
    pub header: RowHeader,
    /// The saved settings the row changes (the core shows their pending and
    /// failed state beside the row).
    pub settings: &'static [Setting],
}

const fn row(row: SettingsRow, group: RowGroup, settings: &'static [Setting]) -> SettingsRowSpec {
    SettingsRowSpec {
        row,
        group,
        header: RowHeader::None,
        settings,
    }
}

const fn headed(
    row: SettingsRow,
    group: RowGroup,
    header: RowHeader,
    settings: &'static [Setting],
) -> SettingsRowSpec {
    SettingsRowSpec {
        row,
        group,
        header,
        settings,
    }
}

const fn walk(walk: NavWalk) -> Setting {
    Setting::Nav(NavPreference::Walk(walk))
}

/// Every row in drawing order.
pub const SETTINGS_ROWS: [SettingsRowSpec; SettingsRow::COUNT] = {
    use RowGroup as G;
    use SettingsRow as R;
    [
        row(R::RandomEvents, G::Profile, &[]),
        row(R::LampSkill, G::Profile, &[]),
        row(R::LampAuto, G::Profile, &[]),
        row(R::Event, G::Event, &[]),
        headed(R::EventPolicy, G::Event, RowHeader::PolicyHelp, &[]),
        headed(
            R::Teleports,
            G::Walk,
            RowHeader::Note(frontend_core::ROUTING_SCOPE_NOTE),
            &[walk(NavWalk::AllowTeleports)],
        ),
        row(R::Wilderness, G::Walk, &[walk(NavWalk::AllowWilderness)]),
        row(R::BankFetch, G::Walk, &[walk(NavWalk::AllowBankFetch)]),
        row(R::DangerZones, G::Walk, &[Setting::DangerRouting]),
        headed(
            R::PrereqDialogue,
            G::Walk,
            RowHeader::Note(frontend_core::PREREQ_SCOPE_NOTE),
            &[walk(NavWalk::AllowPrereqDialogue)],
        ),
        row(R::QuestStart, G::Walk, &[walk(NavWalk::AllowQuestStart)]),
        row(
            R::ManualWalkPause,
            G::Shared,
            &[Setting::Nav(NavPreference::Interface(
                NavInterface::PauseScriptOnManualWalkAbort,
            ))],
        ),
        row(R::MapBake, G::Shared, &[Setting::MapBake]),
        row(R::Memory, G::Survival, &[]),
        headed(
            R::PathsEnabled,
            G::Quester,
            RowHeader::QuesterHeading,
            &[Setting::QuesterPaths],
        ),
        row(R::PathsFolder, G::Quester, &[Setting::QuesterPaths]),
        row(R::ReloadPaths, G::Quester, &[]),
        headed(
            R::CurePoison,
            G::Survival,
            RowHeader::Heading("Survival and supplies"),
            &[],
        ),
        headed(
            R::StartFights,
            G::Optional,
            RowHeader::CombatNote,
            &[Setting::PvpStartFights],
        ),
        headed(
            R::CombatEngine,
            G::Optional,
            RowHeader::Note(frontend_core::COMBAT_ENGINE_NOTE),
            &[Setting::CombatEngine],
        ),
        headed(
            R::ViewportResidency,
            G::Optional,
            RowHeader::Note("3D viewport and world residency across slots"),
            &[Setting::ViewportResidency],
        ),
        headed(
            R::TreatVaultFriendly,
            G::Optional,
            RowHeader::Note(frontend_core::TREAT_VAULT_FRIENDLY_NOTE),
            &[Setting::FriendlyTargets],
        ),
        headed(
            R::ExtraFriendly,
            G::Optional,
            RowHeader::Note(frontend_core::EXTRA_FRIENDLY_NOTE),
            &[Setting::FriendlyTargets],
        ),
    ]
};

const _: () = {
    let mut index = 0;
    while index < SettingsRow::COUNT {
        assert!(SETTINGS_ROWS[index].row.index() == index);
        index += 1;
    }
};

impl SettingsRow {
    /// How many rows the popup has.
    pub const COUNT: usize = Self::LAST.index() + 1;
    /// The bottom row.
    pub const LAST: Self = Self::ExtraFriendly;

    /// This row's position from the top.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The row at `index` from the top, if there is one.
    pub fn at(index: usize) -> Option<Self> {
        SETTINGS_ROWS.get(index).map(|spec| spec.row)
    }

    /// This row's descriptor.
    pub const fn spec(self) -> &'static SettingsRowSpec {
        &SETTINGS_ROWS[self.index()]
    }

    /// The row above, or this one at the top.
    pub fn up(self) -> Self {
        self.index()
            .checked_sub(1)
            .and_then(Self::at)
            .unwrap_or(self)
    }

    /// The row below, or this one at the bottom.
    pub fn down(self) -> Self {
        Self::at(self.index() + 1).unwrap_or(self)
    }
}
