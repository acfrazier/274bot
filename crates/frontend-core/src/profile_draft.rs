//! The profile values the panel and the TUI edit and show, owned by the
//! core (T3.3): a profile form's staged draft ([`ProfileDraft`], its
//! settings in [`SettingsDraft`]), a read view of a saved profile
//! ([`ProfileView`]), the slot spawn profile a surface adjusts
//! ([`crate::surface::SpawnProfile`]) and the guardian vocabulary
//! ([`GuardianPolicy`], [`GUARDIAN_EVENTS`]). The vault types stay behind
//! these accessors; front ends never name them.

mod guardian;
mod settings;
mod survival;

pub use guardian::{
    guardian_event_help, guardian_fight_applies, GuardianPolicy, GUARDIAN_EVENTS,
    GUARDIAN_FIGHT_HELP,
};
pub use settings::SettingsDraft;
pub use survival::{CurePoison, SurvivalDraft, SurvivalSettings, SURVIVAL_FIELDS};

use crate::command::RasterMode;
use vault::{Profile, Secret};

/// A profile form's draft: username, password and settings.
#[derive(Debug, PartialEq)]
pub struct ProfileDraft {
    username: String,
    password: Secret,
    settings: SettingsDraft,
}

impl Default for ProfileDraft {
    fn default() -> Self {
        Self {
            username: String::new(),
            // Room for a normal password, so typing does not reallocate and
            // leave an unzeroed copy behind.
            password: Secret::with_capacity(256),
            settings: SettingsDraft::default(),
        }
    }
}

impl ProfileDraft {
    pub(crate) fn from_profile(profile: &Profile) -> Self {
        let mut password = Secret::with_capacity(256.max(profile.password.len()));
        password.push_str(&profile.password);
        Self {
            username: profile.username.clone(),
            password,
            settings: SettingsDraft::from_settings(profile.settings.clone()),
        }
    }

    pub(crate) fn password_secret(&self) -> &Secret {
        &self.password
    }

    /// The username field.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Edit buffer of [`Self::username`].
    pub fn username_mut(&mut self) -> &mut String {
        &mut self.username
    }

    /// Fixture seam: the password field's text.
    #[cfg(any(test, feature = "test-support"))]
    pub fn password_for_test(&self) -> &str {
        self.password.as_str()
    }

    /// Whether the password field is empty (the password is never shown).
    pub fn password_is_empty(&self) -> bool {
        self.password.is_empty()
    }

    /// The password field's length in characters, for a masked field's
    /// typing feedback (the password itself is never shown).
    pub fn password_len(&self) -> usize {
        self.password.chars().count()
    }

    /// Edit buffer of the password field. The text is zeroed when the draft
    /// is dropped or cleared.
    pub fn password_mut(&mut self) -> &mut String {
        &mut self.password
    }

    /// The draft's settings.
    pub fn settings(&self) -> &SettingsDraft {
        &self.settings
    }

    /// The draft's settings, for editing.
    pub fn settings_mut(&mut self) -> &mut SettingsDraft {
        &mut self.settings
    }
}

/// A read view of one saved profile.
#[derive(Debug, Clone, Copy)]
pub struct ProfileView<'a> {
    profile: &'a Profile,
}

impl<'a> ProfileView<'a> {
    pub(crate) fn new(profile: &'a Profile) -> Self {
        Self { profile }
    }

    /// The username (the vault key).
    pub fn username(&self) -> &'a str {
        &self.profile.username
    }

    /// The account uid.
    pub fn uid(&self) -> i32 {
        self.profile.uid
    }

    /// Low-memory handshake for the next login.
    pub fn lowmem(&self) -> bool {
        self.profile.settings.lowmem
    }

    /// Auto-login.
    pub fn auto_login(&self) -> bool {
        self.profile.settings.auto_login
    }

    /// The game image raster mode.
    pub fn raster(&self) -> RasterMode {
        RasterMode::from_vault(self.profile.settings.raster)
    }

    /// Incoming random events.
    pub fn random_events(&self) -> bool {
        self.profile.settings.random_events
    }

    /// The response to the hostile random `event`.
    pub fn random_event_policy(&self, event: &str) -> GuardianPolicy {
        GuardianPolicy::from_vault(self.profile.settings.random_event_policy(event))
    }

    /// The Survival and supplies group.
    pub fn survival(&self) -> SurvivalSettings {
        SurvivalSettings::from_vault(self.profile.settings.survival)
    }

    /// Cached TutSkip result (`None` until read).
    pub fn tutorial_skipped(&self) -> Option<bool> {
        self.profile.settings.tutorial_skipped
    }

    /// A staged copy of this profile's settings.
    pub fn settings_draft(&self) -> SettingsDraft {
        SettingsDraft::from_settings(self.profile.settings.clone())
    }

    /// A staged copy of the whole profile.
    pub fn draft(&self) -> ProfileDraft {
        ProfileDraft::from_profile(self.profile)
    }
}
