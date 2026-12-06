use super::*;

/// Script alias from a selected handler. Not a pack-joined display name.
/// `quantity` is the `inv_del` count; a use-site check has none.
#[derive(Debug, Deserialize, Clone)]
pub struct QuestItemAlias {
    pub alias: String,
    pub quantity: Option<i32>,
    pub kind: String,
}

/// Mid-quest stat gate. Not a complete start set.
#[derive(Debug, Deserialize, Clone)]
pub struct QuestSkillGate {
    pub skill: String,
    pub level: i32,
}

/// Requirements sit on the identity row. Qualification stays `partial`.
/// Empty `mustHave` is not complete and is not unknown-as-satisfied.
#[derive(Debug, Deserialize, Clone)]
pub struct QuestRequirements {
    pub qualification: String,
    pub skills: Vec<QuestSkillGate>,
    pub items: Vec<QuestItemAlias>,
    pub empty_must_have: bool,
    pub unknown_as_satisfied: bool,
}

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

/// Revision coverage. Not an identity row and not a copied id.
#[derive(Debug, Deserialize, Clone)]
pub struct QuestCoverageRecord {
    pub class: String,
    pub alias: String,
    pub on_revision: i32,
    pub copied: bool,
    pub reason: String,
}

/// Roster identity. Absence is `None`, not an empty list.
/// A coverage record is a sibling, not a row.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct QuestIdentityFacts {
    pub rows: Vec<QuestIdentityRow>,
    #[serde(default)]
    pub coverage: Vec<QuestCoverageRecord>,
}
