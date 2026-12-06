use super::*;

/// One selected pickpocket spawn target, with the NPC's own respawn window.
#[derive(Debug, Deserialize)]
pub(super) struct PickpocketNpc {
    pub(super) id: i32,
    pub(super) name: String,
    /// `NpcType.respawnrate` in game ticks. The generator writes the engine
    /// default 100 when the config declares none (`NpcType.ts:105`).
    pub(super) respawn_ticks: u32,
}

#[derive(Debug, Deserialize)]
pub(super) struct PickpocketFact {
    pub(super) npcs: Vec<PickpocketNpc>,
    pub(super) level: i32,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NpcAttackKind {
    Ranged,
    Magic,
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragonfireKind {
    Elvarg,
    Chromatic,
    Metal,
    Other,
}

impl DragonfireKind {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "elvarg" => Some(Self::Elvarg),
            "chromatic" => Some(Self::Chromatic),
            "metal" => Some(Self::Metal),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

pub(super) fn deserialize_dragonfire<'de, D>(
    deserializer: D,
) -> Result<Option<DragonfireKind>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct DragonfireVisitor;
    impl<'de> serde::de::Visitor<'de> for DragonfireVisitor {
        type Value = Option<DragonfireKind>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a dragonfire kind, null, or a legacy boolean")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
            Ok(value.then_some(DragonfireKind::Other))
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            DragonfireKind::parse(value)
                .map(Some)
                .ok_or_else(|| E::custom(format!("unknown dragonfire kind {value}")))
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            self.visit_str(&value)
        }
    }
    deserializer.deserialize_any(DragonfireVisitor)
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
