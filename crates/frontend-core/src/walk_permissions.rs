//! Durable walk-global permissions shared by the panel and TUI.
//!
//! Frontends render and admit manual walks from the same projection. Reads
//! fail closed; writes merge only values changed by the caller into the
//! shared preferences, through the process local-state service.

pub use host_play::DangerLevel;
use host_play::WalkGlobals as HostWalkGlobals;
use nav_planner::router::FindOptions;

/// Durable movement grants shared by the panel and TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WalkGlobals {
    allow_teleports: bool,
    allow_wilderness: bool,
    allow_bank_fetch: bool,
    allow_danger_zones: bool,
    survivable_routing: bool,
    allow_prereq_dialogue: bool,
    allow_quest_start: bool,
}

impl Default for WalkGlobals {
    fn default() -> Self {
        Self::from_host(HostWalkGlobals::default())
    }
}

impl WalkGlobals {
    pub const fn new(
        allow_teleports: bool,
        allow_wilderness: bool,
        allow_bank_fetch: bool,
        allow_danger_zones: bool,
        allow_prereq_dialogue: bool,
        allow_quest_start: bool,
    ) -> Self {
        Self {
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_danger_zones,
            survivable_routing: false,
            allow_prereq_dialogue,
            allow_quest_start,
        }
    }

    pub(crate) fn from_host(globals: HostWalkGlobals) -> Self {
        Self::new(
            globals.allow_teleports,
            globals.allow_wilderness,
            globals.allow_bank_fetch,
            globals.allow_danger_zones,
            globals.allow_prereq_dialogue,
            globals.allow_quest_start,
        )
        .with_survivable_routing(globals.survivable_routing)
    }

    pub(crate) const fn to_host(self) -> HostWalkGlobals {
        HostWalkGlobals {
            allow_teleports: self.allow_teleports,
            allow_wilderness: self.allow_wilderness,
            allow_bank_fetch: self.allow_bank_fetch,
            allow_danger_zones: self.allow_danger_zones,
            survivable_routing: self.survivable_routing,
            allow_prereq_dialogue: self.allow_prereq_dialogue,
            allow_quest_start: self.allow_quest_start,
        }
    }

    pub const fn allow_teleports(self) -> bool {
        self.allow_teleports
    }
    pub const fn allow_wilderness(self) -> bool {
        self.allow_wilderness
    }
    pub const fn allow_bank_fetch(self) -> bool {
        self.allow_bank_fetch
    }
    pub const fn allow_danger_zones(self) -> bool {
        self.allow_danger_zones
    }
    pub const fn survivable_routing(self) -> bool {
        self.survivable_routing
    }
    pub const fn allow_prereq_dialogue(self) -> bool {
        self.allow_prereq_dialogue
    }
    pub const fn allow_quest_start(self) -> bool {
        self.allow_quest_start
    }

    pub const fn fail_closed() -> Self {
        Self {
            allow_teleports: false,
            allow_wilderness: false,
            allow_bank_fetch: false,
            allow_danger_zones: false,
            allow_prereq_dialogue: false,
            allow_quest_start: false,
            survivable_routing: false,
        }
    }

    pub const fn danger_level(self) -> DangerLevel {
        self.to_host().danger_level()
    }

    /// These globals at `level`, including both stored danger-routing bits.
    pub const fn with_danger_level(self, level: DangerLevel) -> Self {
        Self {
            allow_danger_zones: matches!(level, DangerLevel::Always),
            survivable_routing: matches!(level, DangerLevel::WhenSurvivable),
            ..self
        }
    }

    /// Set the private stored middle-level bit without changing other globals.
    pub const fn with_survivable_routing(self, enabled: bool) -> Self {
        Self {
            survivable_routing: enabled,
            ..self
        }
    }

    pub fn manual_options(self, danger_this_walk: bool) -> FindOptions {
        self.to_host().manual_options(danger_this_walk)
    }
}

/// Shared explanation of how the Nav config walk grants apply to scripts.
pub const SCRIPT_SCOPE_NOTICE: &str = "Teleports and wilderness in Nav config now apply to every walk, including scripts. Bank fetch still applies only to manual WalkTo. rs2b0t-compatible scripts always allow wilderness and bank fetch.";

/// What each danger-routing level does, shared by the panel tooltip and the
/// TUI settings line.
pub const fn danger_routing_tooltip(level: DangerLevel) -> &'static str {
    match level {
        DangerLevel::Never => NEVER_DANGER_NOTE,
        DangerLevel::WhenSurvivable => WHEN_SURVIVABLE_DANGER_NOTE,
        DangerLevel::Always => GLOBAL_DANGER_WARNING,
    }
}

/// Explanation for the Never level.
pub const NEVER_DANGER_NOTE: &str = "Danger-zone routes are refused unless the walk or its script asks to cross. A script's request is checked against a death-probability bound of 1%.";

/// Explanation for the held middle level.
pub const WHEN_SURVIVABLE_DANGER_NOTE: &str = "Currently behaves exactly like Never while the runtime safety net is held. When the net is available, this level uses it.";
/// Warning shown for the global Always override and in place of the one-shot control.
pub const GLOBAL_DANGER_WARNING: &str = "Global danger-zone override is enabled. Walks proceed without the survival check. The model's death-probability bound is information only.";

/// Label for the single-admission danger-zone control.
pub const DANGER_THIS_WALK_LABEL: &str = "Route through danger zones";
/// One note above the routing grants, replacing the per-row scope suffixes.
pub const ROUTING_SCOPE_NOTE: &str = "Settings are global except where otherwise specified. rs2b0t-compatible scripts always allow wilderness and bank fetch.";
/// Bank-budget fetching is available to manual WalkTo only.
pub const BANK_FETCH_PERMISSION_SCOPE: &str = "Manual WalkTo only.";

/// Danger-routing levels in the order the drop-down lists them.
pub const DANGER_ROUTING_LEVELS: [DangerLevel; 3] = [
    DangerLevel::Never,
    DangerLevel::WhenSurvivable,
    DangerLevel::Always,
];

/// The panel and TUI follow gates share this decision: either the ordinary
/// hold or host movement ownership freezes the armed manual walk.
pub const fn manual_walk_may_follow(hold: bool, host_move_owned: bool) -> bool {
    !hold && !host_move_owned
}

/// Shared labels for the durable walk settings: preference id, label.
pub const GLOBAL_PERMISSION_LABELS: [(&str, &str); 4] = [
    ("allow_teleports", "allow teleports"),
    ("allow_wilderness", "allow wilderness"),
    ("allow_bank_fetch", "allow bank fetch"),
    ("allow_danger_zones", "Danger routing"),
];

/// Shared labels for the durable prerequisite grants: preference id, label.
pub const PREREQ_PERMISSION_LABELS: [(&str, &str); 2] = [
    ("allow_prereq_dialogue", "Allow dialogue steps on walks"),
    ("allow_quest_start", "Allow starting quests on walks"),
];

/// How the prerequisite grants compose: the global switch or the script's
/// own grant allows the step on a walk, and only a per-request Forbid
/// narrows it.
pub const PREREQ_SCOPE_NOTE: &str = "Dialogue and quest-start grants are additive: the global switch or the script's own grant allows the step, and only a per-request Forbid narrows it.";

/// One durable read of all global walk permissions and their notice acknowledgements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WalkGlobalsView {
    globals: WalkGlobals,
    script_scope_notice_ack: bool,
}

impl WalkGlobalsView {
    pub const fn new(globals: WalkGlobals, script_scope_notice_ack: bool) -> Self {
        Self {
            globals,
            script_scope_notice_ack,
        }
    }

    pub const fn globals(self) -> WalkGlobals {
        self.globals
    }
    pub const fn script_scope_notice_ack(self) -> bool {
        self.script_scope_notice_ack
    }

    /// Read the shared preferences once. A missing file is a first-run
    /// default; a refused file or a malformed `nav` denies every grant.
    pub fn read(preferences: &crate::prefs::UiPreferences) -> Self {
        let Ok(document) = preferences.document() else {
            return Self::fail_closed();
        };
        let Some(nav) = document.get("nav") else {
            return Self::default();
        };
        let Some(nav_object) = nav.as_object() else {
            return Self::fail_closed();
        };
        let globals = match serde_json::from_value::<HostWalkGlobals>(serde_json::Value::Object(
            nav_object.clone(),
        )) {
            Ok(globals) => WalkGlobals::from_host(globals),
            Err(_) => return Self::fail_closed(),
        };
        Self::new(
            globals,
            nav.get("script_scope_notice_ack")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        )
    }

    fn fail_closed() -> Self {
        Self::new(WalkGlobals::fail_closed(), false)
    }

    pub const fn danger_level(self) -> DangerLevel {
        self.globals.danger_level()
    }

    pub fn manual_options(self, danger_this_walk: bool) -> FindOptions {
        self.globals
            .manual_options(self.danger_this_walk(danger_this_walk))
    }

    pub fn danger_this_walk(self, requested: bool) -> bool {
        requested && !self.globals.allow_danger_zones
    }

    pub fn permission_enabled(self, id: &str) -> Option<bool> {
        match id {
            "allow_teleports" | "allowTeleports" => Some(self.globals.allow_teleports),
            "allow_wilderness" | "allowWilderness" => Some(self.globals.allow_wilderness),
            "allow_danger_zones" | "allowDangerZones" => Some(self.globals.allow_danger_zones),
            "allow_prereq_dialogue" | "allowPrereqDialogue" => {
                Some(self.globals.allow_prereq_dialogue)
            }
            "allow_quest_start" | "allowQuestStart" => Some(self.globals.allow_quest_start),
            _ => None,
        }
    }

    /// Submit one danger-level choice as one intent. Both stored danger bits
    /// are updated in the same write.
    pub(crate) fn persist_danger(
        preferences: &crate::prefs::UiPreferences,
        level: DangerLevel,
    ) -> Result<host_play::local_state::Update, crate::prefs::PreferenceError> {
        let allow = matches!(level, DangerLevel::Always);
        let survivable = matches!(level, DangerLevel::WhenSurvivable);
        let mut patch = crate::prefs::PreferencePatch::default();
        patch.set_member(&["nav", "allow_danger_zones"], Some(allow.into()))?;
        patch.set_member(&["nav", "survivable_routing"], Some(survivable.into()))?;
        preferences.begin_patch(patch)
    }
}
