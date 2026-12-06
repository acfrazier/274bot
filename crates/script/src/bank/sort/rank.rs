//! In-category ranks: the frozen name tables and their rank functions.

use super::*;

pub(super) const METALS: &[&str] = &[
    "dragon", "rune", "adamant", "mithril", "black", "steel", "iron", "bronze",
];
pub(super) const ORES_BARS_KEYS_GEMS: &[&str] = &[
    "copper ore",
    "tin ore",
    "iron ore",
    "silver ore",
    "coal",
    "gold ore",
    "mithril ore",
    "adamantite ore",
    "runite ore",
    "bronze bar",
    "iron bar",
    "silver bar",
    "steel bar",
    "gold bar",
    "mithril bar",
    "adamantite bar",
    "runite bar",
    "half of a key",
    "crystal key",
    "dragonstone",
    "diamond",
    "ruby",
    "emerald",
    "sapphire",
    "uncut dragonstone",
    "uncut diamond",
    "uncut ruby",
    "uncut emerald",
    "uncut sapphire",
];
pub(super) const STAVES: &[&str] = &[
    "mystic lava staff",
    "mystic fire staff",
    "mystic water staff",
    "mystic earth staff",
    "mystic air staff",
    "lava battlestaff",
    "fire battlestaff",
    "water battlestaff",
    "earth battlestaff",
    "air battlestaff",
    "battlestaff",
    "staff of saradomin",
    "staff of guthix",
    "staff of zamorak",
    "staff of iban",
    "staff of fire",
    "staff of water",
    "staff of earth",
    "staff of air",
    "magic staff",
    "dramen staff",
    "staff",
];
pub(super) const AMMUNITION: &[&str] = &[
    "dragon arrow",
    "rune arrow",
    "adamant arrow",
    "mithril arrow",
    "black arrow",
    "steel arrow",
    "iron arrow",
    "bronze arrow",
    "dragon arrowtips",
    "rune arrowtips",
    "adamant arrowtips",
    "mithril arrowtips",
    "black arrowtips",
    "steel arrowtips",
    "iron arrowtips",
    "bronze arrowtips",
    "headless arrow",
    "barbed bolts",
    "pearl bolts",
    "opal bolts",
    "bolts",
    "barb bolttips",
    "pearl bolttips",
    "opal bolttips",
    "dragon dart",
    "rune dart",
    "adamant dart",
    "mithril dart",
    "black dart",
    "steel dart",
    "iron dart",
    "bronze dart",
    "dragon dart tip",
    "rune dart tip",
    "adamant dart tip",
    "mithril dart tip",
    "black dart tip",
    "steel dart tip",
    "iron dart tip",
    "bronze dart tip",
    "dragon javelin",
    "rune javelin",
    "adamant javelin",
    "mithril javelin",
    "black javelin",
    "steel javelin",
    "iron javelin",
    "bronze javelin",
    "dragon knife",
    "rune knife",
    "adamant knife",
    "mithril knife",
    "black knife",
    "steel knife",
    "iron knife",
    "bronze knife",
    "dragon thrownaxe",
    "rune thrownaxe",
    "adamant thrownaxe",
    "mithril thrownaxe",
    "black thrownaxe",
    "steel thrownaxe",
    "iron thrownaxe",
    "bronze thrownaxe",
    "cannonball",
];
pub(super) const WEAPONS: &[&str] = &[
    "dragon",
    "rune",
    "adamant",
    "mithril",
    "black",
    "steel",
    "iron",
    "bronze",
    "magic longbow",
    "magic shortbow",
    "yew longbow",
    "yew shortbow",
    "maple longbow",
    "maple shortbow",
    "willow longbow",
    "willow shortbow",
    "oak longbow",
    "oak shortbow",
    "longbow",
    "shortbow",
];
pub(super) const LOGS: &[&str] = &[
    "logs",
    "achey tree logs",
    "oak logs",
    "willow logs",
    "maple logs",
    "yew logs",
    "magic logs",
];
pub(super) const HERBS: &[&str] = &[
    "guam leaf",
    "snake weed",
    "ardrigal",
    "sito foil",
    "volencia moss",
    "rogues purse",
    "marrentill",
    "tarromin",
    "harralander",
    "ranarr weed",
    "toadflax",
    "irit leaf",
    "avantoe",
    "kwuarm",
    "snapdragon",
    "cadantine",
    "lantadyme",
    "dwarf weed",
    "torstol",
];
pub(super) const RANGED_ARMOUR: &[&str] = &[
    "dragonhide body",
    "dragonhide chaps",
    "dragon vambraces",
    "studded body",
    "studded chaps",
    "hardleather body",
    "leather body",
    "leather chaps",
    "leather vambraces",
    "leather gloves",
    "leather boots",
    "coif",
    "leather cowl",
];
pub(super) const FOOD: &[&str] = &[
    "manta ray",
    "shark",
    "swordfish",
    "bass",
    "lobster",
    "tuna",
    "salmon",
    "pike",
    "cod",
    "trout",
    "mackerel",
    "herring",
    "sardine",
    "anchovies",
    "shrimps",
    "chocolate cake",
    "cake",
    "meat pie",
    "apple pie",
    "redberry pie",
    "stew",
    "pitta bread",
    "bread",
    "chicken",
    "meat",
    "ugthanki kebab",
    "kebab",
    "jug of wine",
    "beer",
];
pub(super) const POTIONS: &[&str] = &[
    "super attack",
    "super strength",
    "super defence",
    "attack potion",
    "strength potion",
    "defence potion",
    "ranging potion",
    "magic potion",
    "zamorak potion",
    "prayer potion",
    "super restore",
    "restore potion",
    "superantipoison",
    "antipoison",
    "antifire potion",
    "super energy",
    "energy potion",
    "agility potion",
    "fishing potion",
];
pub(super) const RUNES: &[&str] = &[
    "blood rune",
    "death rune",
    "soul rune",
    "chaos rune",
    "mind rune",
    "body rune",
    "nature rune",
    "cosmic rune",
    "law rune",
    "air rune",
    "earth rune",
    "water rune",
    "fire rune",
    "rune essence",
];
pub(super) const ARMOUR: &[&str] = METALS;
pub(super) const DOSES: i32 = 4;
pub(super) const DHIDE_RANKS: i32 = 12;

pub(super) const UNID_HERB_RANK: &[(i32, i32)] = &[
    (199, 19),
    (200, 19),
    (1525, 20),
    (1527, 21),
    (1529, 22),
    (1531, 23),
    (1533, 24),
    (201, 25),
    (202, 25),
    (203, 26),
    (204, 26),
    (205, 27),
    (206, 27),
    (207, 28),
    (208, 28),
    (3049, 29),
    (3050, 29),
    (209, 30),
    (210, 30),
    (211, 31),
    (212, 31),
    (213, 32),
    (214, 32),
    (3051, 33),
    (3052, 33),
    (215, 34),
    (216, 34),
    (2485, 35),
    (2486, 35),
    (217, 36),
    (218, 36),
    (219, 37),
    (220, 37),
];

pub(super) const DHIDE_RANK: &[(i32, i32)] = &[
    (2503, 0),
    (2504, 0),
    (2501, 1),
    (2502, 1),
    (2499, 2),
    (2500, 2),
    (1135, 3),
    (1136, 3),
    (2497, 4),
    (2498, 4),
    (2495, 5),
    (2496, 5),
    (2493, 6),
    (2494, 6),
    (1099, 7),
    (1100, 7),
    (2491, 8),
    (2492, 8),
    (2489, 9),
    (2490, 9),
    (2487, 10),
    (2488, 10),
    (1065, 11),
    (1066, 11),
];

pub(super) fn name_order(category: BankCategory) -> Option<&'static [&'static str]> {
    match category {
        BankCategory::OresBarsGems => Some(ORES_BARS_KEYS_GEMS),
        BankCategory::Staves => Some(STAVES),
        BankCategory::Ammunition => Some(AMMUNITION),
        BankCategory::Weapons => Some(WEAPONS),
        BankCategory::Armour => Some(ARMOUR),
        BankCategory::RangedArmour => Some(RANGED_ARMOUR),
        BankCategory::Runes => Some(RUNES),
        BankCategory::Logs => Some(LOGS),
        BankCategory::Herbs => Some(HERBS),
        BankCategory::Coins
        | BankCategory::Food
        | BankCategory::Potions
        | BankCategory::Jewellery
        | BankCategory::Supplies
        | BankCategory::Tools
        | BankCategory::Teleports
        | BankCategory::QuestLive
        | BankCategory::QuestObsolete
        | BankCategory::Junk => None,
    }
}

pub(super) fn table_rank(order: &[&str], name: &LowercaseName<'_>, start: usize) -> i32 {
    if let Some(index) = order.iter().position(|entry| name.equal_at(start, entry)) {
        return index as i32;
    }
    order
        .iter()
        .position(|entry| {
            name.starts_with_at(start, entry) && word_ends_at(name, start + entry.len())
        })
        .map_or(UNRANKED, |index| index as i32)
}

/// Whether the name has a space or an opening parenthesis at byte `at`.
pub(super) fn word_ends_at(name: &LowercaseName<'_>, at: usize) -> bool {
    name.as_str()
        .as_bytes()
        .get(at)
        .is_some_and(|&byte| byte == b' ' || byte == b'(')
}

pub(super) fn food_rank(name: &LowercaseName<'_>) -> i32 {
    let (prefix_len, block) = if name.starts_with_at(0, "raw ") {
        (4, 1)
    } else if name.starts_with_at(0, "burnt ") {
        (6, 2)
    } else if name.starts_with_at(0, "cooked ") {
        (7, 0)
    } else {
        (0, 0)
    };
    let rank = table_rank(FOOD, name, prefix_len);
    if rank == UNRANKED {
        UNRANKED
    } else {
        rank + block * FOOD.len() as i32
    }
}

pub(super) fn potion_rank(name: &LowercaseName<'_>) -> i32 {
    let Some(without_close) = name.as_str().strip_suffix(')') else {
        return UNRANKED;
    };
    let Some((potion, dose)) = without_close.rsplit_once('(') else {
        return UNRANKED;
    };
    if dose.len() != 1 || !dose.as_bytes()[0].is_ascii_digit() {
        return UNRANKED;
    }
    let Some(potion_rank) = POTIONS
        .iter()
        .position(|entry| potion.eq_ignore_ascii_case(entry))
    else {
        return UNRANKED;
    };
    potion_rank as i32 * DOSES + (DOSES - i32::from(dose.as_bytes()[0] - b'0'))
}

/// Returns an item's position inside its category; unknown names sort after the tables.
pub fn rank_within<R: BankSortRow + ?Sized>(category: BankCategory, item: &R) -> i32 {
    let by_id = match category {
        BankCategory::Herbs => UNID_HERB_RANK
            .iter()
            .find_map(|&(id, rank)| (id == item.id()).then_some(rank)),
        BankCategory::RangedArmour => DHIDE_RANK
            .iter()
            .find_map(|&(id, rank)| (id == item.id()).then_some(rank)),
        _ => None,
    };
    if let Some(rank) = by_id {
        return rank;
    }

    let name = LowercaseName::new(item.name().unwrap_or(""));
    if name.as_str().is_empty() {
        return UNRANKED;
    }
    if category == BankCategory::Food {
        return food_rank(&name);
    }
    if category == BankCategory::Potions {
        return potion_rank(&name);
    }
    let Some(order) = name_order(category) else {
        return UNRANKED;
    };
    let rank = table_rank(order, &name, 0);
    if category == BankCategory::RangedArmour && rank != UNRANKED {
        rank + DHIDE_RANKS
    } else {
        rank
    }
}
