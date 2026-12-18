//! Walk option, permission and danger policy types for native requests.

use super::*;

/// Why the host's latest walk ended, as the `isolate.fbs` `WalkCancelReason` enum reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WalkCancelReason {
    #[default]
    None,
    /// A manual movement took the walk over.
    UserInput,
}

/// Largest packable walk outcome sequence (bits 0-62); counted from 1, never wraps.
pub const WALK_OUTCOME_SEQ_MAX: u64 = u64::MAX >> 1;

/// A walk-local permission bit: Allow adds, Forbid narrows; Forbid on the danger bit reads as Inherit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WalkBit {
    #[default]
    Inherit,
    Allow,
    Forbid,
}

/// The two grants a walk bit resolves against: the global permission and the
/// script's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitGrants {
    pub global: bool,
    pub script: bool,
}

impl WalkBit {
    pub const fn resolve(self, grants: BitGrants) -> bool {
        let BitGrants { global, script } = grants;
        match self {
            Self::Inherit => global || script,
            Self::Allow => true,
            Self::Forbid => false,
        }
    }

    pub(crate) const fn explicit(self) -> Option<bool> {
        match self {
            Self::Inherit => None,
            Self::Allow => Some(true),
            Self::Forbid => Some(false),
        }
    }
}

impl From<Option<bool>> for WalkBit {
    fn from(value: Option<bool>) -> Self {
        match value {
            None => Self::Inherit,
            Some(true) => Self::Allow,
            Some(false) => Self::Forbid,
        }
    }
}
/// How the host judges a walk that may meet danger zones. `Proceed` walks
/// without the survival check (the global override); `Avoid` keeps the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskPolicy {
    Proceed,
    Avoid,
}

/// Native navigation permissions for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WalkOptions {
    pub allow_teleports: WalkBit,
    pub allow_wilderness: WalkBit,
    pub allow_bank_fetch: WalkBit,
    pub allow_danger_zones: WalkBit,
    pub allow_prereq_dialogue: WalkBit,
    pub allow_quest_start: WalkBit,
    /// Quester-only opt-in: `(quest_id, stage)` whose in-window quest gates nav may bypass.
    /// Never exposed to user preferences, JS/Luau APIs, or non-Quester scripts.
    pub bypass_quest: Option<(&'static str, Option<i32>)>,
}

/// Path-level grants; an explicit walk-request `Forbid` is the only restriction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PrereqOptions {
    pub dialogue: bool,
    pub quest_start: bool,
}

impl PrereqOptions {
    pub(super) fn apply(self, options: &mut WalkOptions) {
        if self.dialogue && options.allow_prereq_dialogue == WalkBit::Inherit {
            options.allow_prereq_dialogue = WalkBit::Allow;
        }
        if self.quest_start && options.allow_quest_start == WalkBit::Inherit {
            options.allow_quest_start = WalkBit::Allow;
        }
    }
}

/// The validated, per-script permission bits frozen into a prepared card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WalkPermissions {
    pub allow_teleports: bool,
    pub allow_wilderness: bool,
    pub allow_bank_fetch: bool,
    pub allow_danger_zones: bool,
    pub allow_prereq_dialogue: bool,
    pub allow_quest_start: bool,
}

/// Operator's global PvP setting (`pvp.start_fights`), read once at `begin` for named-player fights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PvpGlobals {
    /// Whether any script may start a fight with a player without asking.
    pub start_fights: bool,
}

impl PvpGlobals {
    /// Reads as no global permission when the preference store is cold, refused or malformed.
    pub const fn fail_closed() -> Self {
        Self {
            start_fights: false,
        }
    }
}

/// The host's danger decision for a candidate's actual walk access tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkDanger<'a> {
    Allowed,
    Denied { zone: &'a str },
    Unavailable,
}

/// Wilderness level of a tile (0 outside every zone); host-lent so the combat machine reads no nav type.
pub trait WildernessLevels: std::fmt::Debug {
    fn level(&self, tile: WorldTile) -> i32;
}

/// Tick-borrowed query over effective native walk permissions; resolves lazily, retains no state.
pub trait WalkDangerQuery {
    fn check(
        &self,
        target: WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> WalkDanger<'_>;

    /// Restrict only the chosen target's access goals; `None` keeps the approach, and nothing is
    /// allocated when no access tile is denied.
    fn safe_access_goals(
        &self,
        target: WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
        existing: Option<&WalkGoals>,
    ) -> Result<Option<WalkGoals>, WalkGoalsError>;

    /// This query for a request naming zones to cross; the host applies the same danger decision.
    fn crossing(&self) -> &dyn WalkDangerQuery;
}

/// Test fixtures with no host danger policy explicitly allow every access tile.
#[cfg(any(test, feature = "test-hooks"))]
pub struct AllowWalkDanger;

#[cfg(any(test, feature = "test-hooks"))]
impl WalkDangerQuery for AllowWalkDanger {
    fn check(
        &self,
        _target: WorldTile,
        _loc_id: Option<i32>,
        _radius: u16,
        _arrival: nav_planner::contract::ArrivalKind,
    ) -> WalkDanger<'_> {
        WalkDanger::Allowed
    }

    fn safe_access_goals(
        &self,
        _target: WorldTile,
        _loc_id: Option<i32>,
        _radius: u16,
        _arrival: nav_planner::contract::ArrivalKind,
        _existing: Option<&WalkGoals>,
    ) -> Result<Option<WalkGoals>, WalkGoalsError> {
        Ok(None)
    }

    fn crossing(&self) -> &dyn WalkDangerQuery {
        self
    }
}

impl WalkPermissions {
    pub(super) fn from_bag(card: CompiledId, bag: &SettingsBag) -> Self {
        let (teleports, wilderness, bank_fetch, danger_zones) = if card == CompiledId("Gatherer") {
            (
                "allowTeleports",
                "allowWilderness",
                "allowBankFetch",
                "allowDangerZones",
            )
        } else {
            (
                "allow_teleports",
                "allow_wilderness",
                "allow_bank_fetch",
                "allow_danger_zones",
            )
        };
        let read = |key| {
            bag.get(key)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        };
        Self {
            allow_teleports: read(teleports),
            allow_wilderness: read(wilderness),
            allow_bank_fetch: read(bank_fetch),
            allow_danger_zones: read(danger_zones),
            allow_prereq_dialogue: read("allow_prereq_dialogue")
                || (card == CompiledId("Gatherer") && read("allowPrereqDialogue")),
            allow_quest_start: read("allow_quest_start")
                || (card == CompiledId("Gatherer") && read("allowQuestStart")),
        }
    }
}
