use super::*;

/// The ground-spawn rows of one revision.
#[derive(Debug, Deserialize, Clone)]
pub struct ObjSpawnFacts {
    /// One row per `OBJ` entry, in map-file order.
    pub rows: Vec<ObjSpawn>,
}

/// Selected-content facts used by the Karamja banana-plantation recovery.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct KaramjaSpawn {
    pub config: String,
    pub x: i32,
    pub z: i32,
    pub plane: i32,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct KaramjaDialogue {
    pub employment: String,
    pub paid: String,
    pub incomplete: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct KaramjaFacts {
    pub luthas_spawn: KaramjaSpawn,
    pub crate_spawn: KaramjaSpawn,
    pub banana_tree_configs: Vec<String>,
    pub banana_tree_spawns: Vec<KaramjaSpawn>,
    pub crate_capacity: i32,
    pub coin_payout: i32,
    pub dialogue: KaramjaDialogue,
}

impl KaramjaSpawn {
    pub(super) fn valid(&self) -> bool {
        !self.config.is_empty() && self.x >= 0 && self.z >= 0 && (0..4).contains(&self.plane)
    }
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

/// One raw `param=` line on a selected trail obj block. Repeated keys stay a list,
/// in file order. Values are never coerced to a boolean or a number.
#[derive(Debug, Deserialize, Clone)]
pub struct TrailParam {
    pub key: String,
    pub value: String,
}

/// One trail membership row: an enum alias joined to `pack/obj.pack`, or a casket
/// alias those rows name. `params` is part of the row shape, not a defaulted list.
/// `access` is present only on the one bounded inclusion (packed 3554).
#[derive(Debug, Deserialize, Clone)]
pub struct TrailMembershipRow {
    pub alias: String,
    pub id: i32,
    pub role: String,
    pub params: Vec<TrailParam>,
    #[serde(default)]
    pub access: Option<String>,
}

/// One selected challenge answer. The raw param string, not a coerced number.
#[derive(Debug, Deserialize, Clone)]
pub struct TrailChallengeAnswer {
    pub alias: String,
    pub id: i32,
    pub answer: String,
}

/// Trail inventory and its selected challenge answers. Absence is `None`, not an
/// empty list. `challenge_answers` has no serde default: a present family that
/// omits the sibling list is a decode error, and so is an empty list.
#[derive(Debug, Deserialize, Clone)]
pub struct TrailFacts {
    pub rows: Vec<TrailMembershipRow>,
    pub challenge_answers: Vec<TrailChallengeAnswer>,
}

/// One jm2 `==== NPC ====` spawn in world coordinates. `plane` is the scene
/// plane, never the `level` field of a coordinate triple.
#[derive(Debug, Deserialize, Clone)]
pub struct TalkKeySpawn {
    pub x: i32,
    pub z: i32,
    pub plane: i32,
}

/// The named NPC one talk step (or one type keeper) speaks to.
#[derive(Debug, Deserialize, Clone)]
pub struct TalkKeyNpcRef {
    pub alias: String,
    pub id: i32,
    pub name: String,
}

/// One keeper matcher, discriminated on `kind`. `type` is one packed npc id and
/// carries the `.npc` display name; `category` and `name` match many npcs and
/// never carry an alias or an id. `decode` refuses any other combination.
#[derive(Debug, Deserialize, Clone)]
pub struct TalkKeyKeeper {
    pub kind: String,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub id: Option<i32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
}

/// One opnpc1 talk step: the membership clue that anchors it and the NPC it names.
/// `spawn` is omitted when the jm2 spawn is not unique; a present-but-null spawn
/// is a decode error, not an absent one.
#[derive(Debug, Deserialize, Clone)]
pub struct TalkKeyTalkRow {
    pub alias: String,
    pub id: i32,
    pub npc: TalkKeyNpcRef,
    #[serde(default, deserialize_with = "deserialize_present_spawn")]
    pub spawn: Option<TalkKeySpawn>,
}

/// One key-keeper step: the membership clue, its key object, and the matcher.
#[derive(Debug, Deserialize, Clone)]
pub struct TalkKeyKeyRow {
    pub alias: String,
    pub id: i32,
    pub key_alias: String,
    pub key_id: i32,
    pub keeper: TalkKeyKeeper,
    #[serde(default, deserialize_with = "deserialize_present_spawn")]
    pub spawn: Option<TalkKeySpawn>,
}
