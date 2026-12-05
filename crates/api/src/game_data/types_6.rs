use super::*;

/// One source-joined ranged attack-style button (`mode`: accurate 0, rapid 1, long-range 2).
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct RangedModeFact {
    pub tab: u8,
    pub slot: u8,
    pub mode: u8,
    pub button: i32,
}

/// One selected-content style slot per weapon, preserving table order. Damage
/// type/style codes come from C `combat_damagetypes.constant:1-6` and
/// `combat_damagestyles.constant:1-9`, with slot order from the selected
/// `combat_style_table` (C `combat.dbtable:1-3`, `combat.dbrow`); `style_bonus`
/// is attack/strength/defence from C `scripts/skill_combat/scripts/combat.rs2:51-61`.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct WeaponStyleFact {
    pub obj_id: i32,
    pub style: u8,
    pub attackrate: u8,
    pub category: u8,
    #[serde(default)]
    pub tab: Option<u8>,
    pub style_slot: u8,
    pub damagetype: u8,
    pub damagestyle: u8,
    pub style_bonus: (u8, u8, u8),
}

fn deserialize_required_max_dealt<'de, D>(deserializer: D) -> Result<Option<i32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    i32::deserialize(deserializer).map(Some)
}

/// A source-proven NPC awakening that changes which combat facts apply.
///
/// This metadata affects combat interpretation only. It does not rename the
/// selected NPC kind or change its navigation geometry.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NpcCombatTransform {
    /// The NPC awakens as another selected NPC type.
    Known { npc_id: i32 },
    /// The content indicates an awakening but its combat target is unsupported.
    Unknown,
}

/// Pack-joined NPC identity for Path compile (`npc:cook`).
#[derive(Debug, Deserialize, Clone)]
pub struct NpcNameRow {
    pub id: i32,
    pub config: String,
    pub display: Option<String>,
    pub ops: Vec<String>,
    /// Approach-trigger facts; absent for almost every NPC.
    #[serde(default)]
    pub ap_triggers: Option<Box<ApTriggers>>,
    pub size: i32,
    /// Decoded wander range, including the supported engines' five-tile default.
    pub wanderrange: i32,
    /// Decoded tether range. Revision 274 defaults to seven; revision 289 derives
    /// an absent value as `wanderrange + 2` and clamps it to at least `wanderrange`.
    pub maxrange: i32,
    pub attackrange: i32,
    pub huntrange: i32,
    pub vislevel: i32,
    pub hitpoints: i32,
    /// NPC levels are `NpcType.stats` order attack/defence/strength/hitpoints/
    /// ranged/magic; defaults are E `NpcType.ts:107` (274) and `:106` (289).
    pub attack: i32,
    pub defence: i32,
    pub magic: i32,
    /// Selected damage-type constant. Omitted NPC params use the declared
    /// `npc_combat.param:1-3` default, resolved through `combat_damagetypes.constant`.
    pub damagetype: Option<String>,
    /// Selected-content NPC headicon **sprite index**, not a bitmask (unlike
    /// `PlayerView::headicons`): 3 protect melee, 4 protect missiles,
    /// 5 protect magic, 8 protect missiles + magic. Absent content is unknown.
    /// In 289 the icon is visual only; no server script grants the matching
    /// damage immunity.
    #[serde(default)]
    pub headicon: Option<i32>,
    #[serde(default)]
    pub strength: Option<i32>,
    #[serde(default)]
    pub ranged: Option<i32>,
    /// Signed attack/defence params read by C
    /// `scripts/skill_combat/scripts/npc/npc_combat.rs2:315-343`; absent values
    /// use selected `combat.param` defaults (C `combat.param:16-48,56-58`).
    pub attackbonus: i32,
    pub rangeattack: i32,
    pub magicattack: i32,
    pub stabdefence: i32,
    pub slashdefence: i32,
    pub crushdefence: i32,
    pub magicdefence: i32,
    pub rangedefence: i32,
    #[serde(default)]
    pub strengthbonus: Option<i32>,
    #[serde(default)]
    pub rangebonus: Option<i32>,
    #[serde(default)]
    pub undead: Option<i32>,
    #[serde(default)]
    pub ap_attack: bool,
    #[serde(default)]
    pub attack_kind: Option<NpcAttackKind>,
    #[serde(default)]
    pub forced_max_hit: Option<i32>,
    #[serde(default, deserialize_with = "deserialize_dragonfire")]
    pub dragonfire: Option<DragonfireKind>,
    /// NPC damage cap from `npc_param(max_dealt)` (C `npc_combat.rs2:391-428`);
    /// the selected `combat.param:159-162` default is 1000.
    #[serde(deserialize_with = "deserialize_required_max_dealt")]
    pub max_dealt: Option<i32>,
    #[serde(default)]
    pub attackrate: Option<i32>,
    #[serde(default)]
    pub bespoke: bool,
    /// True when an attack body reads `~check_protect_prayer` and will switch
    /// onto whatever protect we are not using. Combat holds one protect.
    #[serde(default)]
    pub counter_protect: bool,
    /// True when the NPC's attack records its combat variables
    /// (`npc_set_attack_vars`) only on a hit, so a second NPC may attack the
    /// player after the first one's misses (content `mortton_shades.rs2:239-246`).
    /// Every shared attack records them on every attack (`npc_combat_melee.rs2:38`).
    #[serde(default)]
    pub combat_vars_on_hit: bool,
    /// Source poison severity before conversion to per-tick damage. Absent means
    /// that this selected row carries no explicit poison severity fact.
    #[serde(default)]
    pub poison_severity: Option<i32>,
    /// Selected `npc_forcemulti` content parameter.
    #[serde(default)]
    pub forcemulti: bool,
    /// Source-proven awakening target for combat facts; absent when no
    /// awakening is known. `Unknown` fails closed during risk assessment.
    #[serde(default)]
    pub combat_transform: Option<NpcCombatTransform>,
}

/// The family version is checked before strict selected-data decoding.
#[derive(Debug, Deserialize, Clone)]
pub struct NpcNameFacts {
    #[serde(default)]
    pub combat_facts_version: u32,
    pub rows: Vec<NpcNameRow>,
}

#[derive(Deserialize)]
struct CombatVersionProbe {
    #[serde(default)]
    npc_names: Option<NpcCombatVersionProbe>,
}

#[derive(Deserialize)]
struct NpcCombatVersionProbe {
    #[serde(default)]
    combat_facts_version: u32,
    rows: IgnoredAny,
}

pub(super) fn validate_combat_facts_version(version: Option<u32>) -> Result<(), GameDataError> {
    if version == Some(NPC_COMBAT_FACTS_VERSION) {
        Ok(())
    } else {
        Err(GameDataError::CombatFacts)
    }
}

pub(super) fn preflight_combat_facts_version(reader: impl Read) -> Result<(), GameDataError> {
    let probe: CombatVersionProbe = serde_json::from_reader(reader).map_err(|error| {
        GameDataError::InvalidData(Arc::from(format!("generated game data decode: {error}")))
    })?;
    validate_combat_facts_version(probe.npc_names.map(|facts| {
        let _ = facts.rows;
        facts.combat_facts_version
    }))
}

/// Pack-joined loc identity for Path compile (`loc:hopper_lumbridge`).
#[derive(Debug, Deserialize, Clone)]
pub struct LocNameRow {
    pub id: i32,
    pub config: String,
    pub display: Option<String>,
    pub ops: Vec<String>,
    /// Approach-trigger facts; absent for almost every loc. Boxed so a row
    /// without them pays one pointer.
    #[serde(default)]
    pub ap_triggers: Option<Box<ApTriggers>>,
}

/// The approach-trigger (`[aploc…]`, `[apnpc…]`) facts of one loc or NPC config.
///
/// The engine runs a click's operate script when the player stands at the target and
/// its approach script from anywhere inside the approach range with line of sight
/// (`engine/src/engine/entity/Player.ts:1168-1217` `tryInteract`,
/// `PathingEntity.ts:422-436` `inApproachDistance`). The generator lists a slot
/// by the operation text of that slot's `opN` config line.
#[derive(Debug, Deserialize, Clone, Default)]
pub struct ApTriggers {
    /// Operations whose slot has an approach script and no operate script.
    #[serde(default)]
    pub ops: Vec<String>,
    /// Operations whose slot has both scripts.
    #[serde(default)]
    pub ops_also_op: Vec<String>,
    /// The item-on-target slot (`[aplocu,…]`, `[apnpcu,…]`).
    #[serde(default)]
    pub use_item: Option<ApUse>,
    /// The smallest constant `p_aprange(n)` an approach script of this config calls: the
    /// range at which the script serves the click when its first run asks for a closer
    /// one (`death_barman.rs2:1-4`). Absent: the engine default
    /// ([`crate::query::loc_approach::APPROACH_RANGE`]).
    #[serde(default)]
    pub range: Option<u8>,
}

/// Whether an item-on-target approach script stands alone or beside an operate script.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ApUse {
    /// No `[oploc…u]` or `[opnpc…u]` script exists.
    Only,
    /// An operate script exists as well.
    Also,
}

/// How the Quester treats an operation whose slot has an approach script. The
/// payload is the range the script serves the click at, in tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApproachMode {
    /// No approach script: the player stands at the target.
    #[default]
    Never,
    /// Only an approach script: it serves the click from range, never from a stand.
    Always(u8),
    /// Both scripts: the operate script serves a player at a reachable stand, so the
    /// approach script serves the click only when no stand is reachable.
    Unreachable(u8),
}

impl ApproachMode {
    /// Whether the approach rule governs a target with this reachability.
    pub fn applies(self, reachable: bool) -> bool {
        match self {
            Self::Never => false,
            Self::Always(_) => true,
            Self::Unreachable(_) => !reachable,
        }
    }

    /// The range the approach script serves the click at.
    pub fn range(self) -> i32 {
        match self {
            Self::Never => crate::query::loc_approach::APPROACH_RANGE,
            Self::Always(range) | Self::Unreachable(range) => i32::from(range),
        }
    }
}

impl ApTriggers {
    fn range(&self) -> u8 {
        self.range
            .unwrap_or(crate::query::loc_approach::APPROACH_RANGE as u8)
    }

    /// The mode of `op` (any letter case).
    pub fn mode_for_op(&self, op: &str) -> ApproachMode {
        if ops_contain(&self.ops, op) {
            ApproachMode::Always(self.range())
        } else if ops_contain(&self.ops_also_op, op) {
            ApproachMode::Unreachable(self.range())
        } else {
            ApproachMode::Never
        }
    }

    /// The mode of an item used on the target.
    pub fn mode_for_use(&self) -> ApproachMode {
        match self.use_item {
            Some(ApUse::Only) => ApproachMode::Always(self.range()),
            Some(ApUse::Also) => ApproachMode::Unreachable(self.range()),
            None => ApproachMode::Never,
        }
    }
}

fn ops_contain(ops: &[String], op: &str) -> bool {
    ops.iter().any(|name| name.eq_ignore_ascii_case(op))
}

impl NpcNameRow {
    /// The approach mode of `op`.
    pub fn approach_op(&self, op: &str) -> ApproachMode {
        self.ap_triggers
            .as_ref()
            .map_or(ApproachMode::Never, |ap| ap.mode_for_op(op))
    }

    /// The approach mode of an item used on this NPC.
    pub fn approach_use(&self) -> ApproachMode {
        self.ap_triggers
            .as_ref()
            .map_or(ApproachMode::Never, |ap| ap.mode_for_use())
    }
}

impl LocNameRow {
    /// The approach mode of `op`.
    pub fn approach_op(&self, op: &str) -> ApproachMode {
        match self.ap_triggers.as_ref() {
            Some(ap) => ap.mode_for_op(op),
            None => ApproachMode::Never,
        }
    }

    /// The approach mode of an item used on this loc.
    pub fn approach_use(&self) -> ApproachMode {
        self.ap_triggers
            .as_ref()
            .map_or(ApproachMode::Never, |ap| ap.mode_for_use())
    }
}

#[derive(Debug, Deserialize, Clone)]
pub struct LocNameFacts {
    pub rows: Vec<LocNameRow>,
}

/// Salvaged jm2 NPC placements.
#[derive(Debug, Deserialize, Clone)]
pub struct NpcPlacementRow {
    pub npc_id: i32,
    pub x: i32,
    pub z: i32,
    pub plane: i32,
    pub mapsquare: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct NpcPlacementFacts {
    pub rows: Vec<NpcPlacementRow>,
}

/// One `OBJ` row of a map file: a ground item that the engine places at load.
/// The generator writes these in map order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjSpawn {
    /// The object config id placed on the tile.
    pub obj_id: i32,
    /// World x of the tile.
    pub x: i32,
    /// World z of the tile.
    pub z: i32,
    /// The level (plane) of the tile, 0..=3.
    pub plane: i32,
    /// The stack size the engine places (one byte in the map file).
    pub count: u8,
    /// The engine loads this row on a free world (`GameMap.ts` `isFreeToPlay`
    /// ignores the level, so the zone is looked up at level 0).
    pub free: bool,
}
