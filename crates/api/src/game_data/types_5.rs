use super::*;

/// Whether the progress varp is sent by content updates or remains local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transmission {
    PostedByContent,
    NotTransmitted,
    #[default]
    Unknown,
}

pub(super) const QUEST_IDENTITY_UNKNOWN_SIDES: &[&str] = &[
    "progress_operand",
    "varp_pack_id",
    "completion_operand",
    "quest_points",
    "requirements",
];

/// A numeric guide key proved from every content page matching its positive needles.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JournalStageKeyProof {
    pub stage: String,
    pub all: Vec<String>,
    pub any: Vec<String>,
    pub minimum: i32,
}

/// One seed join. `id` is the seed id; `complete` is one constant, not a range.
/// `unknown_sides` names unproved aspects: `progress_operand`, `varp_pack_id`,
/// `completion_operand`, `quest_points`, or `requirements`. Enum index is not a field.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct QuestIdentityRow {
    pub id: String,
    pub component: String,
    pub display: String,
    pub varp: String,
    pub varp_id: i32,
    pub complete: i32,
    #[serde(default)]
    pub colour_authoritative: bool,
    /// Values reachable while a completed quest-list colour remains displayed.
    #[serde(default)]
    pub completion_range: Option<crate::selected::InclusiveRange>,
    /// Values reachable after green was observed at a fresh, empty-queue login.
    #[serde(default)]
    pub completion_range_after_login: Option<crate::selected::InclusiveRange>,
    #[serde(default)]
    pub stage_domain: Option<crate::selected::InclusiveRange>,
    /// Every possible production value at and after a completed quest-list row.
    /// Missing means the writer analysis cannot prove a complete domain.
    #[serde(default)]
    pub completion_domain: Option<Vec<crate::selected::InclusiveRange>>,
    #[serde(default)]
    pub journal_stage_keys: Vec<JournalStageKeyProof>,
    #[serde(default)]
    pub transmission: Transmission,
    pub quest_points: i32,
    pub unknown_sides: Vec<String>,
    pub requirements: QuestRequirements,
    #[serde(default)]
    pub members: bool,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub journal_title: Option<String>,
    #[serde(default)]
    pub journal_script: Option<String>,
}

/// A content-script-derived quest start target. Rows are intentionally sparse:
/// no row means the map marker remains the generic `Quest Start` label.
#[derive(Debug, Deserialize, Clone)]
pub struct QuestStartRow {
    pub quest: String,
    pub target: QuestStartTarget,
    pub op: u8,
}

#[derive(Debug, Deserialize, Clone)]
pub struct QuestStartTarget {
    pub kind: String,
    pub id: i32,
}

#[derive(Debug, Deserialize, Clone)]
pub struct QuestStartFacts {
    pub schema: u16,
    pub revision: i32,
    pub rows: Vec<QuestStartRow>,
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

#[derive(Debug, Deserialize, Clone, Copy)]
pub struct StyleSequenceFact {
    pub seq_id: i32,
    pub style: u8,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StyleSpotanimFact {
    pub spotanim_id: i32,
    pub style: u8,
    #[serde(rename = "where")]
    pub location: String,
}

#[derive(Debug, Deserialize, Clone, Copy)]
pub struct CombatTabFact {
    pub tab: u8,
    pub root_id: i32,
}

/// One source-joined melee attack-style button.
///
/// `slot` is the attackstyle index passed by `player_attackstyles.rs2`;
/// `mode` is the semantic `combat_damagestyles.constant` code for that slot.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct MeleeModeFact {
    pub tab: u8,
    pub slot: u8,
    pub mode: u8,
    pub button: i32,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RangedAmmoFamily {
    Arrow,
    OgreArrow,
    Bolt,
    Thrown,
    Javelin,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct RangedWeaponFact {
    pub obj_id: i32,
    pub attackrange: u8,
    pub levelrequire: u8,
    pub ammo_family: RangedAmmoFamily,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct RangedAmmoFact {
    pub obj_id: i32,
    pub levelrequire: u8,
    pub family: RangedAmmoFamily,
}
