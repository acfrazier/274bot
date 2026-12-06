//! The bundled 289 Path JSON rows and the byte lookup the registry reads.

use super::types::CompileError;
use crate::quester::path::PathDocument;

pub const COOK_JSON: &str = include_str!("../../../paths/289/cook.json");
pub const SHEEP_JSON: &str = include_str!("../../../paths/289/sheep.json");
pub const RUNE_MYSTERIES_JSON: &str = include_str!("../../../paths/289/runemysteries.json");
pub const ROMEO_AND_JULIET_JSON: &str = include_str!("../../../paths/289/romeojuliet.json");
pub const IMP_JSON: &str = include_str!("../../../paths/289/imp.json");
pub const VAMPIRE_JSON: &str = include_str!("../../../paths/289/vampire.json");
pub const DORIC_JSON: &str = include_str!("../../../paths/289/doric.json");
pub const GOBLIN_DIPLOMACY_JSON: &str = include_str!("../../../paths/289/gobdip.json");
pub const HETTY_JSON: &str = include_str!("../../../paths/289/hetty.json");
pub const PRINCE_JSON: &str = include_str!("../../../paths/289/prince.json");
pub const HUNT_JSON: &str = include_str!("../../../paths/289/hunt.json");
pub const DEMON_JSON: &str = include_str!("../../../paths/289/demon.json");
pub const SQUIRE_JSON: &str = include_str!("../../../paths/289/squire.json");
pub const DEATH_JSON: &str = include_str!("../../../paths/289/death.json");
pub const DESERT_RESCUE_JSON: &str = include_str!("../../../paths/289/desertrescue.json");
pub const PRIEST_PERIL_JSON: &str = include_str!("../../../paths/289/priestperil.json");
pub const CLOCK_TOWER_JSON: &str = include_str!("../../../paths/289/cog.json");
pub const MONKS_FRIEND_JSON: &str = include_str!("../../../paths/289/drunkmonk.json");
pub const HAZEEL_CULT_JSON: &str = include_str!("../../../paths/289/hazeelcult.json");
pub const PLAGUE_CITY_JSON: &str = include_str!("../../../paths/289/elena.json");
pub const DRUID_JSON: &str = include_str!("../../../paths/289/druid.json");
pub const FLUFFS_JSON: &str = include_str!("../../../paths/289/fluffs.json");
pub const JUNGLE_POTION_JSON: &str = include_str!("../../../paths/289/junglepotion.json");
pub const SEA_SLUG_JSON: &str = include_str!("../../../paths/289/seaslug.json");
pub const TRIBAL_TOTEM_JSON: &str = include_str!("../../../paths/289/totem.json");
pub const INDEX_JSON: &str = include_str!("../../../paths/289/index.json");

const BUNDLED_PATHS: &[(&str, &str)] = &[
    ("cook", COOK_JSON),
    ("sheep", SHEEP_JSON),
    ("runemysteries", RUNE_MYSTERIES_JSON),
    ("romeojuliet", ROMEO_AND_JULIET_JSON),
    ("imp", IMP_JSON),
    ("vampire", VAMPIRE_JSON),
    ("doric", DORIC_JSON),
    ("gobdip", GOBLIN_DIPLOMACY_JSON),
    ("hetty", HETTY_JSON),
    ("prince", PRINCE_JSON),
    ("hunt", HUNT_JSON),
    ("demon", DEMON_JSON),
    ("squire", SQUIRE_JSON),
    ("death", DEATH_JSON),
    ("desertrescue", DESERT_RESCUE_JSON),
    ("priestperil", PRIEST_PERIL_JSON),
    ("cog", CLOCK_TOWER_JSON),
    ("drunkmonk", MONKS_FRIEND_JSON),
    ("hazeelcult", HAZEEL_CULT_JSON),
    ("elena", PLAGUE_CITY_JSON),
    ("druid", DRUID_JSON),
    ("fluffs", FLUFFS_JSON),
    ("junglepotion", JUNGLE_POTION_JSON),
    ("seaslug", SEA_SLUG_JSON),
    ("totem", TRIBAL_TOTEM_JSON),
    ("priest", include_str!("../../../paths/289/priest.json")),
    ("fortress", include_str!("../../../paths/289/fortress.json")),
    ("haunted", include_str!("../../../paths/289/haunted.json")),
    (
        "fishingcompo",
        include_str!("../../../paths/289/fishingcompo.json"),
    ),
    (
        "elemental_workshop",
        include_str!("../../../paths/289/elemental_workshop.json"),
    ),
    ("arthur", include_str!("../../../paths/289/arthur.json")),
    ("zanaris", include_str!("../../../paths/289/zanaris.json")),
    ("tree", include_str!("../../../paths/289/tree.json")),
    (
        "scorpcatcher",
        include_str!("../../../paths/289/scorpcatcher.json"),
    ),
    (
        "itgronigen",
        include_str!("../../../paths/289/itgronigen.json"),
    ),
    (
        "blackarmgang",
        include_str!("../../../paths/289/blackarmgang.json"),
    ),
    ("hero", include_str!("../../../paths/289/hero.json")),
    ("ikov", include_str!("../../../paths/289/ikov.json")),
    ("grail", include_str!("../../../paths/289/grail.json")),
    (
        "itwatchtower",
        include_str!("../../../paths/289/itwatchtower.json"),
    ),
    ("itexam", include_str!("../../../paths/289/itexam.json")),
    (
        "biohazard",
        include_str!("../../../paths/289/biohazard.json"),
    ),
    ("murder", include_str!("../../../paths/289/murder.json")),
    ("ball", include_str!("../../../paths/289/ball.json")),
    (
        "chompybird",
        include_str!("../../../paths/289/chompybird.json"),
    ),
    ("mcannon", include_str!("../../../paths/289/mcannon.json")),
    ("crest", include_str!("../../../paths/289/crest.json")),
    ("arena", include_str!("../../../paths/289/arena.json")),
    (
        "grandtree",
        include_str!("../../../paths/289/grandtree.json"),
    ),
    ("dragon", include_str!("../../../paths/289/dragon.json")),
    ("horror", include_str!("../../../paths/289/horror.json")),
    (
        "zombiequeen",
        include_str!("../../../paths/289/zombiequeen.json"),
    ),
    ("tbwt", include_str!("../../../paths/289/tbwt.json")),
    (
        "druidspirit",
        include_str!("../../../paths/289/druidspirit.json"),
    ),
    (
        "routequest",
        include_str!("../../../paths/289/routequest.json"),
    ),
    ("troll", include_str!("../../../paths/289/troll.json")),
    ("eadgar", include_str!("../../../paths/289/eadgar.json")),
    (
        "troll_love",
        include_str!("../../../paths/289/troll_love.json"),
    ),
    ("misc", include_str!("../../../paths/289/misc.json")),
    (
        "waterfall",
        include_str!("../../../paths/289/waterfall.json"),
    ),
    ("legends", include_str!("../../../paths/289/legends.json")),
    (
        "sheepherder",
        include_str!("../../../paths/289/sheepherder.json"),
    ),
    ("upass", include_str!("../../../paths/289/upass.json")),
    ("regicide", include_str!("../../../paths/289/regicide.json")),
    ("mortton", include_str!("../../../paths/289/mortton.json")),
    ("viking", include_str!("../../../paths/289/viking.json")),
    ("mm", include_str!("../../../paths/289/mm.json")),
];

pub fn path_bytes(id: &str) -> Option<&'static [u8]> {
    BUNDLED_PATHS
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, json)| json.as_bytes())
}

pub fn cook_bytes() -> &'static [u8] {
    COOK_JSON.as_bytes()
}

pub fn decode_cook() -> Result<PathDocument, CompileError> {
    serde_json::from_str(COOK_JSON).map_err(|_| CompileError::code("invalid-json"))
}
