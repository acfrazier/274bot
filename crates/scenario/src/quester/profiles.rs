//! Qualification profiles and the operator's standard kits.

use script::quester::path::{LoadoutCarryDocument, QuestLoadoutDocument};
use serde::Serialize;

/// Qualification floor, not an eligibility gate or a claim of live PASS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TestProfile {
    Base40,
    Base60,
}

impl TestProfile {
    pub const fn combat_level(self) -> u16 {
        match self {
            Self::Base40 => 40,
            Self::Base60 => 60,
        }
    }
}

/// Add one row per authored quest, in release order. Move to Base60 only
/// when the operator names it or a recorded live run establishes the need.
/// `display` is the selected quest-tab display; fixture builds check it
/// against selected content, so drift fails closed instead of seeding the
/// wrong quest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuestFixtureProfile {
    pub quest: &'static str,
    pub display: &'static str,
    pub profile: TestProfile,
}

pub const FIXTURE_PROFILES: &[QuestFixtureProfile] = &[
    QuestFixtureProfile {
        quest: "cook",
        display: "Cook's Assistant",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "sheep",
        display: "Sheep Shearer",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "runemysteries",
        display: "Rune Mysteries Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "romeojuliet",
        display: "Romeo & Juliet",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "imp",
        display: "Imp Catcher",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "prince",
        display: "Prince Ali Rescue",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "hunt",
        display: "Pirate's Treasure",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "priest",
        display: "The Restless Ghost",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "vampire",
        display: "Vampire Slayer",
        profile: TestProfile::Base40,
    },
    // PATHS-OVERNIGHT folder Paths. Base40 unless the operator names Base60
    // or a recorded live run establishes the need.
    QuestFixtureProfile {
        quest: "arthur",
        display: "Merlin's Crystal",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "cog",
        display: "Clock Tower",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "death",
        display: "Death Plateau",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "demon",
        display: "Demon Slayer",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "desertrescue",
        display: "The Tourist Trap",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "doric",
        display: "Doric's Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "gobdip",
        display: "Goblin Diplomacy",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "hetty",
        display: "Witch's Potion",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "priestperil",
        display: "Priest in Peril",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "squire",
        display: "The Knight's Sword",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "drunkmonk",
        display: "Monk's Friend",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "hazeelcult",
        display: "Hazeel Cult",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "elena",
        display: "Plague City",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "druid",
        display: "Druidic Ritual",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "fluffs",
        display: "Gertrude's Cat",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "junglepotion",
        display: "Jungle Potion",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "seaslug",
        display: "Sea Slug Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "totem",
        display: "Tribal Totem",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "itexam",
        display: "Digsite Quest",
        profile: TestProfile::Base40,
    },
    // Operator-mandated Base60 quests (README, Q-RESET qualification floor).
    QuestFixtureProfile {
        quest: "dragon",
        display: "Dragon Slayer",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "ikov",
        display: "Temple of Ikov",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "upass",
        display: "Underground Pass",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "legends",
        display: "Legends Quest",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "elemental_workshop",
        display: "Elemental Workshop",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "horror",
        display: "Horror from the Deep",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "blackarmgang",
        display: "Shield of Arrav",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "hero",
        display: "Hero's Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "barcrawl",
        display: "Alfred Grimhand's Barcrawl",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "fortress",
        display: "Black Knight's Fortress",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "haunted",
        display: "Ernest the Chicken",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "fishingcompo",
        display: "Fishing Contest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "zanaris",
        display: "Lost City",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "tree",
        display: "Tree Gnome Village",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "scorpcatcher",
        display: "Scorpion Catcher",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "itgronigen",
        display: "Observatory Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "grail",
        display: "Holy Grail",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "itwatchtower",
        display: "Watch Tower",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "biohazard",
        display: "Biohazard",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "murder",
        display: "Murder Mystery",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "ball",
        display: "Witch's House",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "chompybird",
        display: "Big Chompy Bird Hunting",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "mcannon",
        display: "Dwarf Cannon",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "crest",
        display: "Family Crest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "arena",
        display: "Fight Arena",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "grandtree",
        display: "The Grand Tree",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "zombiequeen",
        display: "Shilo Village",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "tbwt",
        display: "Tai Bwo Wannai Trio",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "druidspirit",
        display: "Nature Spirit",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "routequest",
        display: "In Search of the Myreque",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "troll",
        display: "Troll Stronghold",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "eadgar",
        display: "Eadgar's Ruse",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "troll_love",
        display: "Troll Romance",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "misc",
        display: "Throne of Miscellania",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "waterfall",
        display: "Waterfall Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "sheepherder",
        display: "Sheep Herder",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "regicide",
        display: "Regicide",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "mortton",
        display: "Shades of Mortton",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "viking",
        display: "The Fremennik Trials",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "mm",
        display: "Monkey Madness",
        profile: TestProfile::Base40,
    },
];

pub fn fixture_profile(quest: &str) -> Result<TestProfile, String> {
    fixture_row(quest).map(|row| row.profile)
}

/// The full harness row for a quest: static id, display and profile, so
/// env-driven cells need no allocation to satisfy fixture lifetimes.
pub fn fixture_row(quest: &str) -> Result<QuestFixtureProfile, String> {
    FIXTURE_PROFILES
        .iter()
        .find(|row| row.quest == quest)
        .copied()
        .ok_or_else(|| format!("no qualification profile for quest {quest}"))
}

/// The operator's three starting kits. These are item seeds, not permission
/// to raise stats to an item's wearing requirement. A Base40 ranged fixture
/// still has Ranged40; any refused black-d'hide/yew piece must be reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandardKit {
    Melee,
    Magic,
    Ranged,
}

pub fn standard_kit(style: StandardKit) -> QuestLoadoutDocument {
    let (worn, carry) = match style {
        StandardKit::Melee => (
            &[
                ("hat", "rune_full_helm"),
                ("torso", "rune_chainbody"),
                ("legs", "rune_platelegs"),
                ("lefthand", "rune_kiteshield"),
                ("righthand", "rune_scimitar"),
            ][..],
            &[][..],
        ),
        StandardKit::Magic => (
            &[("righthand", "staff_of_air")][..],
            &[("airrune", 600), ("chaosrune", 300)][..],
        ),
        StandardKit::Ranged => (
            &[
                ("torso", "black_dragonhide_body"),
                ("legs", "black_dragonhide_chaps"),
                ("hands", "black_dragon_vambraces"),
                ("righthand", "yew_shortbow"),
                ("quiver", "rune_arrow"),
            ][..],
            &[("rune_arrow", 300)][..],
        ),
    };
    QuestLoadoutDocument {
        worn: worn
            .iter()
            .map(|(slot, obj)| ((*slot).into(), (*obj).into()))
            .collect(),
        carry: carry
            .iter()
            .map(|(item, qty)| LoadoutCarryDocument {
                item: (*item).into(),
                qty: *qty,
            })
            .collect(),
    }
}

/// A fixture's loadout is either an actual named Path kit or one of the
/// operator's standard kits. None seeds no gear; it does not invent a kit.
#[derive(Debug, Clone, Copy)]
pub enum FixtureLoadout<'a> {
    Path(&'a str),
    Standard(StandardKit),
}
