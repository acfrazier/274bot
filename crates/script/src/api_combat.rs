//! Shared wire and outcome types for native combat sessions (`api.combat`).
//!
//! The isolate decodes and validates the script's plain request object
//! ([`CombatSessionRequest::from_value`]); the FlatBuffer carries the typed
//! request to the slot, which resolves names against its selected game data
//! ([`CombatSessionRequest::resolve`]) into the native
//! [`crate::combat::CombatRequest`]. The machine itself is not changed.
use crate::combat::{
    AbortReason, Allowances, CombatReport, CombatRequest, CombatTables, MeleeMode, Pick, PrepItem,
    PrepReadiness, RangedMode, SpellRef, Style, Target, Unprotected,
};
use crate::native::ConfigError;
use api::gather_methods::SceneRegionInput;
use serde_json::{Map, Value};
use std::sync::Arc;

mod report;
mod resolve;
use report::abort_reason;
pub use report::ReportEnd;

/// The live combat session page has the gather page's shape and wire table.
pub type CombatPage = crate::api_gather::GatherPage;

/// At most this many npc names or ids in one target.
pub const MAX_TARGETS: usize = 32;
/// At most this many search boxes.
pub const MAX_AREA_BOXES: usize = 16;
/// At most this many spells in a manual order (the machine indexes 32 spells).
pub const MAX_SPELLS: usize = 32;
/// Longest accepted npc name or spell alias, in bytes.
pub const MAX_NAME_BYTES: usize = 64;

/// What the session fights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSpec {
    /// Selected npc config names or display names.
    Names(Box<[Arc<str>]>),
    /// Npc type ids.
    Ids(Box<[i32]>),
    /// Whoever is already attacking the player.
    Attackers { npcs: bool, players: bool },
    /// One named player to fight (the name as the game shows it). Starting
    /// the fight needs `pvp: true` or the operator's `pvp.start_fights`
    /// setting; the game allows it only in the Wilderness and a duel pen.
    Player(Arc<str>),
}

/// One validated `api.combat.fight` request. Defaults are the native
/// request's: nearest pick, engage radius 12, lost radius 20, 1500 ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombatSessionRequest {
    pub target: TargetSpec,
    pub pick: Pick,
    pub not_targeting_others: bool,
    /// Search boxes `[min_x, min_z, max_x, max_z, level]`.
    pub area: Box<[[i32; 5]]>,
    pub radius: u8,
    pub lost_radius: u8,
    pub style: Style,
    pub melee_mode: Option<MeleeMode>,
    pub ranged_mode: RangedMode,
    pub spells: Option<Box<[Arc<str>]>>,
    pub fallback_spells: bool,
    pub prayer: bool,
    pub food: bool,
    pub potions: bool,
    pub retaliate: bool,
    pub budget_ticks: u16,
    /// The script's opt-in to start a fight with `TargetSpec::Player`.
    pub pvp: bool,
}

impl Default for CombatSessionRequest {
    fn default() -> Self {
        let native = CombatRequest::default();
        Self {
            target: TargetSpec::Attackers {
                npcs: true,
                players: true,
            },
            pick: Pick::Nearest,
            not_targeting_others: true,
            area: Box::new([]),
            radius: native.engage_radius,
            lost_radius: native.lost_radius,
            style: Style::Melee,
            melee_mode: None,
            ranged_mode: RangedMode::default(),
            spells: None,
            fallback_spells: false,
            prayer: true,
            food: true,
            potions: true,
            retaliate: native.retaliate,
            budget_ticks: native.budget_ticks,
            pvp: false,
        }
    }
}

const KEYS: &[&str] = &[
    "target",
    "pick",
    "notTargetingOthers",
    "area",
    "radius",
    "lostRadius",
    "style",
    "meleeMode",
    "rangedMode",
    "spells",
    "fallbackSpells",
    "prayer",
    "food",
    "potions",
    "retaliate",
    "budgetTicks",
    "pvp",
];

/// A malformed or invalid native combat-session request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CombatRequestError {
    #[error("invalid-args")]
    InvalidArgs,
    #[error("invalid-settings")]
    InvalidSettings,
    #[error("invalid-setting:{field}:{code}")]
    InvalidSetting {
        field: &'static str,
        code: &'static str,
    },
}

fn setting(field: &'static str, code: &'static str) -> CombatRequestError {
    CombatRequestError::InvalidSetting { field, code }
}

/// A JS number that is an exact integer, else `invalid-settings`.
fn integer(value: &Value) -> Result<i64, CombatRequestError> {
    if let Some(value) = value.as_i64() {
        return Ok(value);
    }
    match value.as_f64() {
        Some(value) if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 => {
            Ok(value as i64)
        }
        _ => Err(CombatRequestError::InvalidSettings),
    }
}

fn boolean(value: &Value) -> Result<bool, CombatRequestError> {
    value.as_bool().ok_or(CombatRequestError::InvalidSettings)
}

fn text(value: &Value) -> Result<&str, CombatRequestError> {
    value.as_str().ok_or(CombatRequestError::InvalidSettings)
}

fn ranged_u8(value: &Value, field: &'static str) -> Result<u8, CombatRequestError> {
    let value = integer(value)?;
    u8::try_from(value)
        .ok()
        .filter(|value| *value != 0)
        .ok_or_else(|| setting(field, "out-of-range"))
}

fn one_or_many(value: &Value) -> Result<Vec<&Value>, CombatRequestError> {
    match value {
        Value::Array(items) => Ok(items.iter().collect()),
        Value::Null => Err(CombatRequestError::InvalidSettings),
        other => Ok(vec![other]),
    }
}

fn name_list(value: &Value, field: &'static str) -> Result<Box<[Arc<str>]>, CombatRequestError> {
    let items = one_or_many(value)?;
    if items.is_empty() {
        return Err(setting(field, "empty"));
    }
    if items.len() > MAX_TARGETS {
        return Err(setting(field, "too-many"));
    }
    let mut names: Vec<Arc<str>> = Vec::with_capacity(items.len());
    for item in items {
        let name = text(item)?.trim();
        if name.is_empty() {
            return Err(setting(field, "empty"));
        }
        if name.len() > MAX_NAME_BYTES {
            return Err(setting(field, "too-long"));
        }
        if names.iter().any(|known| known.eq_ignore_ascii_case(name)) {
            return Err(setting(field, "duplicate"));
        }
        names.push(Arc::from(name));
    }
    Ok(names.into_boxed_slice())
}

fn target(value: &Value) -> Result<TargetSpec, CombatRequestError> {
    let Value::Object(object) = value else {
        return Err(CombatRequestError::InvalidSettings);
    };
    single_target_key(object)?;
    if let Some(value) = object.get("npc") {
        return name_list(value, "target").map(TargetSpec::Names);
    }
    if let Some(value) = object.get("npcId") {
        return npc_ids(value).map(TargetSpec::Ids);
    }
    if let Some(value) = object.get("player") {
        return player_name(value).map(TargetSpec::Player);
    }
    attackers_target(object)
}

/// A target object names exactly one of its known keys.
fn single_target_key(object: &Map<String, Value>) -> Result<(), CombatRequestError> {
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "npc" | "npcId" | "attackers" | "player"))
    {
        return Err(CombatRequestError::InvalidSettings);
    }
    match object.len() {
        0 => Err(setting("target", "required")),
        1 => Ok(()),
        _ => Err(setting("target", "ambiguous")),
    }
}

/// Npc type ids: one or many, each a distinct non-negative integer.
fn npc_ids(value: &Value) -> Result<Box<[i32]>, CombatRequestError> {
    let items = one_or_many(value)?;
    if items.is_empty() {
        return Err(setting("target", "empty"));
    }
    if items.len() > MAX_TARGETS {
        return Err(setting("target", "too-many"));
    }
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let id = integer(item)?;
        let id = i32::try_from(id)
            .ok()
            .filter(|id| *id >= 0)
            .ok_or_else(|| setting("target", "invalid-id"))?;
        if ids.contains(&id) {
            return Err(setting("target", "duplicate"));
        }
        ids.push(id);
    }
    Ok(ids.into_boxed_slice())
}

/// One named player to fight: trimmed, nonblank and within the name limit.
fn player_name(value: &Value) -> Result<Arc<str>, CombatRequestError> {
    let name = text(value)?.trim();
    if name.is_empty() {
        return Err(setting("target", "empty"));
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(setting("target", "too-long"));
    }
    Ok(Arc::from(name))
}

/// The `attackers` target: whoever is already attacking the player.
fn attackers_target(object: &Map<String, Value>) -> Result<TargetSpec, CombatRequestError> {
    let attackers = object.get("attackers").expect("one known key");
    let (npcs, players) = match text(attackers)? {
        "npcs" => (true, false),
        "players" => (false, true),
        "any" => (true, true),
        _ => return Err(setting("target", "unsupported")),
    };
    Ok(TargetSpec::Attackers { npcs, players })
}

/// The object's value under `key`, when it is present and not null.
fn present<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    object.get(key).filter(|value| !value.is_null())
}

/// The style word: melee, ranged or magic.
fn style_of(value: &Value) -> Result<Style, CombatRequestError> {
    Ok(match text(value)? {
        "melee" => Style::Melee,
        "ranged" => Style::Ranged,
        "magic" => Style::Mage,
        _ => return Err(setting("style", "unsupported")),
    })
}

/// The pick word of an npc target.
fn pick_of(value: &Value) -> Result<Pick, CombatRequestError> {
    Ok(match text(value)? {
        "nearest" => Pick::Nearest,
        "random" => Pick::Random,
        "lowestHealth" => Pick::LowestHealth,
        _ => return Err(setting("pick", "unsupported")),
    })
}

/// The melee mode word.
fn melee_mode_of(value: &Value) -> Result<MeleeMode, CombatRequestError> {
    Ok(match text(value)? {
        "accurate" => MeleeMode::Accurate,
        "aggressive" => MeleeMode::Aggressive,
        "defensive" => MeleeMode::Defensive,
        "controlled" => MeleeMode::Controlled,
        _ => return Err(setting("meleeMode", "unsupported")),
    })
}

/// The ranged mode word.
fn ranged_mode_of(value: &Value) -> Result<RangedMode, CombatRequestError> {
    Ok(match text(value)? {
        "accurate" => RangedMode::Accurate,
        "rapid" => RangedMode::Rapid,
        "longRange" => RangedMode::LongRange,
        _ => return Err(setting("rangedMode", "unsupported")),
    })
}

/// The search boxes of a request: one or many, within the box limit.
fn area_boxes(value: &Value) -> Result<Box<[[i32; 5]]>, CombatRequestError> {
    let boxes = one_or_many(value)?;
    if boxes.is_empty() {
        return Err(setting("area", "empty"));
    }
    if boxes.len() > MAX_AREA_BOXES {
        return Err(setting("area", "too-many"));
    }
    let boxes = boxes
        .into_iter()
        .map(area_box)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(boxes.into_boxed_slice())
}

/// A name list is nonempty, within `max`, and each name passes [`name_ok`]
/// against the names before it.
fn names_ok(names: &[Arc<str>], max: usize) -> bool {
    !names.is_empty()
        && names.len() <= max
        && names
            .iter()
            .enumerate()
            .all(|(index, name)| name_ok(name, &names[..index]))
}

/// A name is nonblank, within the byte limit, and not a case-insensitive repeat
/// of a name before it.
fn name_ok(name: &str, earlier: &[Arc<str>]) -> bool {
    !name.trim().is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !earlier.iter().any(|other| other.eq_ignore_ascii_case(name))
}

/// A search box lies in the world's coordinate and level ranges, with its
/// minimum corner first.
fn area_ok(&[min_x, min_z, max_x, max_z, level]: &[i32; 5]) -> bool {
    [min_x, min_z, max_x, max_z]
        .iter()
        .all(|value| (0..=16383).contains(value))
        && (0..=3).contains(&level)
        && min_x <= max_x
        && min_z <= max_z
}

fn area_box(value: &Value) -> Result<[i32; 5], CombatRequestError> {
    let Value::Object(object) = value else {
        return Err(CombatRequestError::InvalidSettings);
    };
    if object.len() != 5 {
        return Err(CombatRequestError::InvalidSettings);
    }
    let field = |name: &str| -> Result<i64, CombatRequestError> {
        object
            .get(name)
            .ok_or(CombatRequestError::InvalidSettings)
            .and_then(integer)
    };
    let (min_x, min_z, max_x, max_z, level) = (
        field("min_x")?,
        field("min_z")?,
        field("max_x")?,
        field("max_z")?,
        field("level")?,
    );
    let coordinate = |value: i64| (0..=16383).contains(&value);
    if ![min_x, min_z, max_x, max_z].into_iter().all(coordinate)
        || !(0..=3).contains(&level)
        || min_x > max_x
        || min_z > max_z
    {
        return Err(setting("area", "invalid-box"));
    }
    Ok([
        min_x as i32,
        min_z as i32,
        max_x as i32,
        max_z as i32,
        level as i32,
    ])
}

impl CombatSessionRequest {
    /// Decode one plain request object. A non-object is `invalid-args`; an
    /// unknown key, a wrong type or a non-integer number is
    /// `invalid-settings`; a semantic failure is
    /// `invalid-setting:<field>:<code>`.
    pub fn from_value(value: &Value) -> Result<Self, CombatRequestError> {
        let Value::Object(object) = value else {
            return Err(CombatRequestError::InvalidArgs);
        };
        Self::from_object(object)
    }

    fn from_object(object: &Map<String, Value>) -> Result<Self, CombatRequestError> {
        if object.keys().any(|key| !KEYS.contains(&key.as_str())) {
            return Err(CombatRequestError::InvalidSettings);
        }
        let target = match present(object, "target") {
            Some(value) => target(value)?,
            None => return Err(setting("target", "required")),
        };
        let mut request = Self {
            target,
            ..Self::default()
        };
        if let Some(value) = present(object, "style") {
            request.style = style_of(value)?;
        }
        let npc_target = matches!(request.target, TargetSpec::Names(_) | TargetSpec::Ids(_));
        request.read_pick_and_area(object, npc_target)?;
        request.read_modes(object)?;
        request.read_flags(object)?;
        Ok(request)
    }

    /// The pick, the not-targeting-others flag, the search boxes and the engage
    /// radii. The pick and the flag need an npc target.
    fn read_pick_and_area(
        &mut self,
        object: &Map<String, Value>,
        npc_target: bool,
    ) -> Result<(), CombatRequestError> {
        if let Some(value) = present(object, "pick") {
            self.pick = pick_of(value)?;
            if !npc_target {
                return Err(setting("pick", "requires-npc-target"));
            }
        }
        if let Some(value) = present(object, "notTargetingOthers") {
            self.not_targeting_others = boolean(value)?;
            if !npc_target {
                return Err(setting("notTargetingOthers", "requires-npc-target"));
            }
        }
        if let Some(value) = present(object, "area") {
            self.area = area_boxes(value)?;
        }
        if let Some(value) = present(object, "radius") {
            self.radius = ranged_u8(value, "radius")?;
        }
        if let Some(value) = present(object, "lostRadius") {
            self.lost_radius = ranged_u8(value, "lostRadius")?;
        }
        Ok(())
    }

    /// The melee, ranged and magic options, each allowed only with its own style.
    fn read_modes(&mut self, object: &Map<String, Value>) -> Result<(), CombatRequestError> {
        if let Some(value) = present(object, "meleeMode") {
            self.melee_mode = Some(melee_mode_of(value)?);
            if self.style != Style::Melee {
                return Err(setting("meleeMode", "requires-melee"));
            }
        }
        if let Some(value) = present(object, "rangedMode") {
            self.ranged_mode = ranged_mode_of(value)?;
            if self.style != Style::Ranged {
                return Err(setting("rangedMode", "requires-ranged"));
            }
        }
        if let Some(value) = present(object, "spells") {
            self.read_spells(value)?;
        }
        if let Some(value) = present(object, "fallbackSpells") {
            self.fallback_spells = boolean(value)?;
            if self.style != Style::Mage {
                return Err(setting("fallbackSpells", "requires-magic"));
            }
        }
        Ok(())
    }

    /// The spell names of a magic request: a nonempty list, only with magic style.
    fn read_spells(&mut self, value: &Value) -> Result<(), CombatRequestError> {
        let Value::Array(items) = value else {
            return Err(CombatRequestError::InvalidSettings);
        };
        if items.is_empty() {
            return Err(setting("spells", "empty"));
        }
        if items.len() > MAX_SPELLS {
            return Err(setting("spells", "too-many"));
        }
        self.spells = Some(name_list(value, "spells")?);
        if self.style != Style::Mage {
            return Err(setting("spells", "requires-magic"));
        }
        Ok(())
    }

    /// The allowances, the budget and the PvP opt-in.
    fn read_flags(&mut self, object: &Map<String, Value>) -> Result<(), CombatRequestError> {
        for (key, slot) in [
            ("prayer", &mut self.prayer),
            ("food", &mut self.food),
            ("potions", &mut self.potions),
            ("retaliate", &mut self.retaliate),
        ] {
            if let Some(value) = present(object, key) {
                *slot = boolean(value)?;
            }
        }
        if let Some(value) = present(object, "budgetTicks") {
            let ticks = integer(value)?;
            self.budget_ticks = u16::try_from(ticks)
                .ok()
                .filter(|ticks| *ticks != 0)
                .ok_or_else(|| setting("budgetTicks", "out-of-range"))?;
        }
        if let Some(value) = present(object, "pvp") {
            self.pvp = boolean(value)?;
        }
        Ok(())
    }

    /// The invariants every admitted request holds; the host re-checks a
    /// decoded wire request with this before it resolves it.
    pub fn check(&self) -> Result<(), CombatRequestError> {
        self.check_target_and_area()?;
        self.check_ranges()?;
        self.check_modes()
    }

    /// The target and the search boxes.
    fn check_target_and_area(&self) -> Result<(), CombatRequestError> {
        let target_ok = match &self.target {
            TargetSpec::Names(names) => names_ok(names, MAX_TARGETS),
            TargetSpec::Ids(ids) => {
                !ids.is_empty()
                    && ids.len() <= MAX_TARGETS
                    && ids
                        .iter()
                        .enumerate()
                        .all(|(index, id)| *id >= 0 && !ids[..index].contains(id))
            }
            TargetSpec::Player(name) => !name.trim().is_empty() && name.len() <= MAX_NAME_BYTES,
            TargetSpec::Attackers { npcs, players } => *npcs || *players,
        };
        if !target_ok {
            return Err(setting("target", "invalid"));
        }
        if self.area.len() > MAX_AREA_BOXES || !self.area.iter().all(area_ok) {
            return Err(setting("area", "invalid-box"));
        }
        Ok(())
    }

    /// The engage, lost and budget ranges, each nonzero.
    fn check_ranges(&self) -> Result<(), CombatRequestError> {
        if self.radius == 0 {
            return Err(setting("radius", "out-of-range"));
        }
        if self.lost_radius == 0 {
            return Err(setting("lostRadius", "out-of-range"));
        }
        if self.budget_ticks == 0 {
            return Err(setting("budgetTicks", "out-of-range"));
        }
        Ok(())
    }

    /// The melee, spell and fallback options, each with its own style.
    fn check_modes(&self) -> Result<(), CombatRequestError> {
        if self.melee_mode.is_some() && self.style != Style::Melee {
            return Err(setting("meleeMode", "requires-melee"));
        }
        if let Some(spells) = &self.spells {
            if self.style != Style::Mage || !names_ok(spells, MAX_SPELLS) {
                return Err(setting("spells", "invalid"));
            }
        }
        if self.fallback_spells && self.style != Style::Mage {
            return Err(setting("fallbackSpells", "requires-magic"));
        }
        Ok(())
    }
}

/// The public, compact view of one [`CombatReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombatSummary {
    pub end: ReportEnd,
    /// The abort reason; only for [`ReportEnd::Aborted`].
    pub reason: Option<Arc<str>>,
    pub npc_type: i32,
    pub ticks: u16,
    pub swings: u16,
    pub casts: u16,
    pub damage_taken: u16,
    pub food: u8,
    pub prayer_doses: u8,
    pub boost_doses: u8,
    pub antifire_doses: u8,
    pub protect_switches: u8,
    /// Which source authorised the start of a fight with a player; `None` for
    /// every fight that did not start one (an npc, or self-defence).
    pub pvp_source: Option<crate::combat::PvpSource>,
}

impl From<&CombatReport> for CombatSummary {
    fn from(report: &CombatReport) -> Self {
        use crate::combat::CombatEnd as End;
        let (end, reason) = match report.end {
            End::Killed => (ReportEnd::Killed, None),
            End::TargetGone => (ReportEnd::TargetGone, None),
            End::NoTarget => (ReportEnd::NoTarget, None),
            End::Budget => (ReportEnd::Budget, None),
            End::Died => (ReportEnd::Died, None),
            End::Aborted(reason) => (ReportEnd::Aborted, Some(Arc::from(abort_reason(reason)))),
        };
        Self {
            end,
            reason,
            npc_type: report.engaged_npc_type,
            ticks: report.ticks,
            swings: report.swings,
            casts: report.casts,
            damage_taken: report.damage_taken,
            food: report.food,
            prayer_doses: report.prayer_doses,
            boost_doses: report.boost_doses,
            antifire_doses: report.antifire_doses,
            protect_switches: report.protect_switches,
            pvp_source: report.pvp_source,
        }
    }
}

/// Why a live fight ended before Combat settled it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptCause {
    Pause,
    UserInput,
    Died,
    Reconnect,
}

impl InterruptCause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::UserInput => "user-input",
            Self::Died => "died",
            Self::Reconnect => "reconnect",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "pause" => Self::Pause,
            "user-input" => Self::UserInput,
            "died" => Self::Died,
            "reconnect" => Self::Reconnect,
            _ => return None,
        })
    }
}

/// One retained terminal outcome, correlated to the isolate's request token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CombatEnd {
    Fought {
        token: u64,
        report: CombatSummary,
    },
    Stopped {
        token: u64,
    },
    Interrupted {
        token: u64,
        cause: InterruptCause,
    },
    Refused {
        token: u64,
        reason: Arc<str>,
    },
    Failed {
        token: u64,
        reason: Arc<str>,
    },
    /// A host-owned neural combat session ended (`api.combat.neural`).
    #[cfg(feature = "neural-combat")]
    Neural {
        token: u64,
        outcome: crate::neural_combat::NeuralOutcome,
        ticks: u32,
        error: Option<Arc<str>>,
    },
}

impl CombatEnd {
    pub fn token(&self) -> u64 {
        match self {
            Self::Fought { token, .. }
            | Self::Stopped { token }
            | Self::Interrupted { token, .. }
            | Self::Refused { token, .. }
            | Self::Failed { token, .. } => *token,
            #[cfg(feature = "neural-combat")]
            Self::Neural { token, .. } => *token,
        }
    }
}

impl From<CombatEnd> for Value {
    fn from(end: CombatEnd) -> Self {
        match end {
            CombatEnd::Fought { token, report } => serde_json::json!({
                "end": "fought",
                "token": token,
                "report": {
                    "end": report.end.as_str(),
                    "reason": report.reason.as_deref(),
                    "npcType": report.npc_type,
                    "ticks": report.ticks,
                    "swings": report.swings,
                    "casts": report.casts,
                    "damageTaken": report.damage_taken,
                    "food": report.food,
                    "prayerDoses": report.prayer_doses,
                    "boostDoses": report.boost_doses,
                    "antifireDoses": report.antifire_doses,
                    "protectSwitches": report.protect_switches,
                    "pvpSource": report.pvp_source.map(crate::combat::PvpSource::as_str),
                },
            }),
            CombatEnd::Stopped { token } => serde_json::json!({
                "end": "stopped",
                "token": token,
            }),
            CombatEnd::Interrupted { token, cause } => serde_json::json!({
                "end": "interrupted",
                "token": token,
                "cause": cause.as_str(),
            }),
            CombatEnd::Refused { token, reason } => serde_json::json!({
                "end": "refused",
                "token": token,
                "reason": reason,
            }),
            CombatEnd::Failed { token, reason } => serde_json::json!({
                "end": "failed",
                "token": token,
                "reason": reason,
            }),
            #[cfg(feature = "neural-combat")]
            CombatEnd::Neural {
                token,
                outcome,
                ticks,
                error,
            } => serde_json::json!({
                "end": "neural",
                "token": token,
                "outcome": outcome.as_str(),
                "reason": outcome.flee_reason().map(crate::neural_combat::NeuralRipcordReason::as_str),
                "ticks": ticks,
                "error": error.as_deref(),
            }),
        }
    }
}
