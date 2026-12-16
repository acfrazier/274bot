use super::*;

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

/// The approach mode of an item used on a target with these triggers.
pub(super) fn approach_use<T: std::ops::Deref<Target = ApTriggers>>(
    ap: Option<&T>,
) -> ApproachMode {
    ap.map_or(ApproachMode::Never, |ap| ap.mode_for_use())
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
        approach_use(self.ap_triggers.as_ref())
    }
}

#[derive(Debug, Deserialize, Clone)]
pub struct LocNameFacts {
    pub rows: Vec<LocNameRow>,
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
