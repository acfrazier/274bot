//! The stored profile model: settings groups, script assignment and the
//! account profile with its secret password.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::format::Credential;
use crate::Secret;

/// How this slot paints the scene. Off is `set_draw` only. Gpu↔Cpu on a
/// live slot reattaches the `Renderer` without a logout. Memory mode is a
/// separate setting applied at the next login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RasterMode {
    Off,
    #[default]
    Gpu,
    Cpu,
}

/// Last successfully started script for a profile. Identity is source kind
/// plus canonical catalog/file/compiled id — never a display-name fallback.
/// A missing source stays present with [`ScriptAssignment::unavailable`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ScriptAssignment {
    /// `catalog`, `file`, `builtin`, or `compiled`.
    pub source_kind: String,
    /// Canonical identity: register name, stored file path, or compiled id.
    pub identity: String,
    /// Picker label only. Never used to look up or substitute a card.
    #[serde(default)]
    pub display_name: String,
    /// Present when the stored identity cannot currently be resolved.
    #[serde(default)]
    pub unavailable: Option<String>,
}

impl ScriptAssignment {
    pub fn key(&self) -> String {
        assignment_key(&self.source_kind, &self.identity)
    }
}

/// Stable persistence key for a script identity.
pub fn assignment_key(source_kind: &str, identity: &str) -> String {
    format!("{source_kind}:{identity}")
}

/// Per-event response policy. `Flee` is the default and the only supported
/// response; a stored `Fight` value is saved as `Fight` and currently treated
/// as `Flee` by the Guardian.
///
/// A 0.2.9 file's `"ignore"` value reads as `Flee` through the
/// deserialize-only alias below; serialization writes only `flee` and
/// `fight`, so the next ordinary save drops the legacy spelling. Remove the
/// alias when the preceding release's format no longer needs reading.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RandomEventPolicy {
    #[default]
    #[serde(alias = "ignore")]
    Flee,
    Fight,
}

/// When a script drinks a held antipoison. The stored form of the
/// profile's Cure poison setting.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CurePoison {
    /// Drink when the poison's worst case would take the bot below its
    /// eating line or kill it.
    #[default]
    WhenNeeded,
    /// Drink as soon as the game reports the poison.
    Always,
    /// Never drink.
    Never,
}

/// The profile's Survival and supplies group. Phase 1 stores one field;
/// later phases extend the group without a migration (`#[serde(default)]`
/// loads a row that predates each new field).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct SurvivalSettings {
    /// When a script drinks a held antipoison.
    pub cure_poison: CurePoison,
}

/// Stable event keys and their profile-settings labels, shared by the panel
/// and TUI. Keys are lowercase NPC names so profile files remain readable.
pub const RANDOM_EVENT_POLICY_EVENTS: [(&str, &str); 8] = [
    ("river troll", "River troll"),
    ("swarm", "Swarm"),
    ("rock golem", "Rock golem"),
    ("zombie", "Zombie"),
    ("shade", "Shade"),
    ("watchman", "Watchman"),
    ("tree spirit", "Tree spirit"),
    ("strange plant", "Strange plant"),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileSettings {
    pub lowmem: bool,
    #[serde(default)]
    pub auto_login: bool,
    /// Public world number, or automatic selection when absent.
    #[serde(default)]
    pub world: Option<u16>,
    /// Cached TutSkip. `None` = never read (`getvar tutorial` pending).
    /// `Some(true)` = skipped (`>= 1000` or TutSkip pressed). `Some(false)`
    /// = engine reported the tutorial still open.
    #[serde(default)]
    pub tutorial_skipped: Option<bool>,
    #[serde(default)]
    pub raster: RasterMode,
    /// Incoming random events (sandwich lady, genie, …). On by default so
    /// pre-0.1.2 vaults keep them flowing.
    #[serde(default = "default_random_events")]
    pub random_events: bool,
    /// Per-hostile-random NPC response; absent entries default to Flee.
    #[serde(default)]
    pub random_event_policies: BTreeMap<String, RandomEventPolicy>,
    /// Lamp skill set from the lamp dialogue.
    #[serde(default = "default_lamp_skill")]
    pub lamp_skill: String,
    /// Lamp auto-use: claim the reward without a confirmation click.
    #[serde(default = "default_lamp_auto")]
    pub lamp_auto: bool,
    /// Account-wide partner used by clue 3554's Duel Arena traversal.
    #[serde(default)]
    pub clue_duel_partner: String,
    /// Last successfully started assignment. Absence is a legacy unassigned profile.
    #[serde(default)]
    pub script_assignment: Option<ScriptAssignment>,
    /// Per-profile parameter overrides keyed by [`assignment_key`].
    #[serde(default)]
    pub script_settings: BTreeMap<String, Map<String, Value>>,
    /// The Survival and supplies group. Absent in pre-0.2.6 vault rows,
    /// which load with the default (cure when needed).
    #[serde(default)]
    pub survival: SurvivalSettings,
}

fn default_random_events() -> bool {
    true
}

fn default_lamp_skill() -> String {
    "strength".into()
}

fn default_lamp_auto() -> bool {
    true
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            lowmem: true,
            world: None,
            auto_login: false,
            tutorial_skipped: None,
            raster: RasterMode::Gpu,
            random_events: true,
            random_event_policies: BTreeMap::new(),
            lamp_skill: "strength".into(),
            lamp_auto: true,
            clue_duel_partner: String::new(),
            script_assignment: None,
            script_settings: BTreeMap::new(),
            survival: SurvivalSettings::default(),
        }
    }
}

impl ProfileSettings {
    pub fn random_event_policy(&self, event: &str) -> RandomEventPolicy {
        self.random_event_policies
            .get(&event.trim().to_ascii_lowercase())
            .copied()
            .unwrap_or_default()
    }

    pub fn set_random_event_policy(&mut self, event: &str, policy: RandomEventPolicy) {
        self.random_event_policies
            .insert(event.trim().to_ascii_lowercase(), policy);
    }
}

/// A stored login profile, keyed by username. The password is a [`Secret`]:
/// zeroed when the profile is dropped and never printed by `Debug`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub username: String,
    pub password: Secret,
    pub uid: i32,
    pub settings: ProfileSettings,
}

/// The password never appears in `{:?}` output, so a profile formatted into
/// a log line or a panic message cannot leak it.
impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Profile")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("uid", &self.uid)
            .field("settings", &self.settings)
            .finish()
    }
}

/// The credentials of `profiles`: exact usernames and passwords only.
pub fn credentials_of(profiles: &BTreeMap<String, Profile>) -> BTreeMap<String, Credential> {
    profiles
        .iter()
        .map(|(name, profile)| {
            (
                name.clone(),
                Credential {
                    username: profile.username.clone(),
                    password: profile.password.clone(),
                },
            )
        })
        .collect()
}
