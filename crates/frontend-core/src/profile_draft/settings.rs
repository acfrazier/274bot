//! The staged settings draft: a copy of one profile's settings whose
//! `_mut` accessors are the edit buffers a toolkit widget writes into,
//! plus the raster mode's vault conversion.

use crate::command::RasterMode;
use vault::ProfileSettings;

use super::guardian::GuardianPolicy;
use super::survival::{SurvivalDraft, SurvivalSettings};

impl RasterMode {
    pub(crate) fn from_vault(mode: vault::RasterMode) -> Self {
        match mode {
            vault::RasterMode::Off => Self::Off,
            vault::RasterMode::Gpu => Self::Gpu,
            vault::RasterMode::Cpu => Self::Cpu,
        }
    }

    pub(crate) fn to_vault(self) -> vault::RasterMode {
        match self {
            Self::Off => vault::RasterMode::Off,
            Self::Gpu => vault::RasterMode::Gpu,
            Self::Cpu => vault::RasterMode::Cpu,
        }
    }
}

/// A staged copy of one profile's settings. The `_mut` accessors are the
/// edit buffers a toolkit widget writes into; nothing is saved until a
/// command commits the draft.
#[derive(Debug, PartialEq, Default)]
pub struct SettingsDraft {
    settings: ProfileSettings,
}

impl SettingsDraft {
    pub(crate) fn from_settings(settings: ProfileSettings) -> Self {
        Self { settings }
    }

    pub(crate) fn settings(&self) -> &ProfileSettings {
        &self.settings
    }

    /// Low-memory handshake for the next login.
    pub fn lowmem(&self) -> bool {
        self.settings.lowmem
    }

    /// Edit buffer of [`Self::lowmem`].
    pub fn lowmem_mut(&mut self) -> &mut bool {
        &mut self.settings.lowmem
    }

    /// Auto-login.
    pub fn auto_login(&self) -> bool {
        self.settings.auto_login
    }

    /// Edit buffer of [`Self::auto_login`].
    pub fn auto_login_mut(&mut self) -> &mut bool {
        &mut self.settings.auto_login
    }

    /// The public world, or `None` for automatic selection.
    pub fn world(&self) -> Option<u16> {
        self.settings.world
    }

    /// Edit buffer of [`Self::world`].
    pub fn world_mut(&mut self) -> &mut Option<u16> {
        &mut self.settings.world
    }

    /// Incoming random events.
    pub fn random_events(&self) -> bool {
        self.settings.random_events
    }

    /// Edit buffer of [`Self::random_events`].
    pub fn random_events_mut(&mut self) -> &mut bool {
        &mut self.settings.random_events
    }

    /// The lamp reward skill.
    pub fn lamp_skill(&self) -> &str {
        &self.settings.lamp_skill
    }

    /// Edit buffer of [`Self::lamp_skill`].
    pub fn lamp_skill_mut(&mut self) -> &mut String {
        &mut self.settings.lamp_skill
    }

    /// Lamp auto-use.
    pub fn lamp_auto(&self) -> bool {
        self.settings.lamp_auto
    }

    /// Edit buffer of [`Self::lamp_auto`].
    pub fn lamp_auto_mut(&mut self) -> &mut bool {
        &mut self.settings.lamp_auto
    }

    /// Clue 3554's Duel Arena partner.
    pub fn clue_duel_partner(&self) -> &str {
        &self.settings.clue_duel_partner
    }

    /// Edit buffer of [`Self::clue_duel_partner`].
    pub fn clue_duel_partner_mut(&mut self) -> &mut String {
        &mut self.settings.clue_duel_partner
    }

    /// The response to the hostile random `event` (a
    /// [`super::guardian::GUARDIAN_EVENTS`] key).
    pub fn random_event_policy(&self, event: &str) -> GuardianPolicy {
        GuardianPolicy::from_vault(self.settings.random_event_policy(event))
    }

    /// Stage the response to `event`.
    pub fn set_random_event_policy(&mut self, event: &str, policy: GuardianPolicy) {
        self.settings
            .set_random_event_policy(event, policy.to_vault());
    }

    /// The Survival and supplies group.
    pub fn survival(&self) -> SurvivalSettings {
        SurvivalSettings::from_vault(self.settings.survival)
    }

    /// Edit buffer of [`Self::survival`].
    pub fn survival_mut(&mut self) -> SurvivalDraft<'_> {
        SurvivalDraft {
            settings: &mut self.settings.survival,
        }
    }

    /// The game image raster mode.
    pub fn raster(&self) -> RasterMode {
        RasterMode::from_vault(self.settings.raster)
    }

    /// Cached TutSkip result (`None` until read).
    pub fn tutorial_skipped(&self) -> Option<bool> {
        self.settings.tutorial_skipped
    }
}
