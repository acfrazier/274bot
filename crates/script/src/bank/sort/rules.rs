//! Category rules: the id and name rule chain, and the lowercase word matchers it reads.

use super::*;

pub const UNRANKED: i32 = 9999;

pub(super) const RUNE_IDS: &[i32] = &[
    554, 555, 556, 557, 558, 559, 560, 561, 562, 563, 564, 565, 566, 1436,
];

pub(super) const AMMUNITION_WORDS: &[&str] = &[
    "arrow",
    "bolt",
    "dart",
    "javelin",
    "knife",
    "knives",
    "cannonball",
];
pub(super) const POTION_WORDS: &[&str] = &[
    "potion",
    "vial",
    "brew",
    "antipoison",
    "restore",
    "antifire",
    "super attack",
    "super strength",
    "super defence",
    "super energy",
];
pub(super) const TOOL_WORDS: &[&str] = &[
    "pickaxe",
    "hatchet",
    "hammer",
    "chisel",
    "tinderbox",
    "needle",
    "spade",
    "rope",
    "harpoon",
    "lobster pot",
    "fishing rod",
    "fishing net",
    "bucket",
    "jug",
    "tiara",
];
pub(super) const WEAPON_WORDS: &[&str] = &[
    "scimitar",
    "mace",
    "dagger",
    "battleaxe",
    "warhammer",
    "halberd",
    "spear",
    "crossbow",
    "wand",
    "claws",
    "whip",
];
pub(super) const RANGED_ARMOUR_WORDS: &[&str] = &[
    "dragonhide body",
    "dragonhide chaps",
    "dragon vambraces",
    "studded ",
    "hardleather",
    "leather ",
    "coif",
];
pub(super) const ARMOUR_WORDS: &[&str] = &[
    "platebody",
    "plateskirt",
    "platelegs",
    "chainbody",
    "helm",
    "shield",
    "boots",
    "gloves",
    "gauntlets",
    "vambraces",
    "chaps",
    "cape",
    "cloak",
    "robe",
    "hat",
    "body",
    "legs",
    "skirt",
];
pub(super) const FOOD_WORDS: &[&str] = &[
    "shark",
    "lobster",
    "swordfish",
    "tuna",
    "trout",
    "salmon",
    "bass",
    "pike",
    "shrimps",
    "anchovies",
    "herring",
    "sardine",
    "mackerel",
    "manta ray",
    "bread",
    "cake",
    "stew",
    "meat",
    "chicken",
    "kebab",
    "wine",
    "beer",
];
pub(super) const HERB_WORDS: &[&str] = &[
    "grimy",
    "clean ",
    "guam",
    "marrentill",
    "tarromin",
    "harralander",
    "ranarr",
    "irit",
    "avantoe",
    "kwuarm",
    "cadantine",
    "dwarf weed",
    "torstol",
    "lantadyme",
    "snapdragon",
    "snake weed",
    "ardrigal",
    "sito foil",
    "volencia moss",
    "rogues purse",
    "eye of newt",
    "unicorn horn",
    "limpwurt",
    "snape grass",
    "white berries",
    "red spiders",
    "chocolate dust",
    "toadflax",
];
pub(super) const GEM_WORDS: &[&str] = &[
    "sapphire",
    "emerald",
    "ruby",
    "diamond",
    "dragonstone",
    "opal",
    "jade",
    "topaz",
];
pub(super) const SUPPLY_WORDS: &[&str] = &[
    "feather",
    "leather",
    "hide",
    "thread",
    "bowstring",
    "bow string",
    "seed",
    "bait",
    "shaft",
    "wool",
    "flax",
    "molten glass",
    "soda ash",
];

/// Returns the first matching rule for a name that has not already been lowercased.
pub fn rule_for(id: i32, item_name: Option<&str>) -> Option<BankCategory> {
    rule_for_name(id, LowercaseName::new(item_name.unwrap_or("")))
}

/// Returns the first matching rule for an already-lowercased compatibility name.
///
/// This keeps the V8 binding's `String.toLowerCase()` behavior while sharing the
/// same Rust-owned rules without lowering the name a second time.
pub fn rule_for_lowercase(id: i32, item_name: &str) -> Option<BankCategory> {
    rule_for_name(
        id,
        LowercaseName {
            text: Cow::Borrowed(item_name),
        },
    )
}

pub(super) fn rule_for_name(id: i32, name: LowercaseName<'_>) -> Option<BankCategory> {
    coins_runes_ammo_teleports_potions(id, &name)
        .or_else(|| jewellery_tools_weapons(&name))
        .or_else(|| armour_food_herbs(&name))
        .or_else(|| ores_logs_supplies_junk(id, &name))
}

/// Coins, runes, ammunition, teleports and potions: the first rules of the chain.
pub(super) fn coins_runes_ammo_teleports_potions(
    id: i32,
    name: &LowercaseName<'_>,
) -> Option<BankCategory> {
    if id == api::domain::COINS_ITEM_ID {
        return Some(BankCategory::Coins);
    }
    if RUNE_IDS.contains(&id) {
        return Some(BankCategory::Runes);
    }
    if contains_any(name, AMMUNITION_WORDS) {
        return Some(BankCategory::Ammunition);
    }
    if name.contains("teleport") {
        return Some(BankCategory::Teleports);
    }
    if contains_any(name, POTION_WORDS) {
        return Some(BankCategory::Potions);
    }
    None
}

/// Jewellery, tools, bowstrings, staves and weapons.
pub(super) fn jewellery_tools_weapons(name: &LowercaseName<'_>) -> Option<BankCategory> {
    if contains_any(name, &["amulet", "necklace", "bracelet"]) || contains_word(name, "ring") {
        return Some(BankCategory::Jewellery);
    }
    if contains_any(name, TOOL_WORDS)
        || (ends_with_word(name, "axe") && !name.contains("battleaxe"))
    {
        return Some(BankCategory::Tools);
    }
    if contains_any(name, &["bowstring", "bow string"]) {
        return Some(BankCategory::Supplies);
    }
    if name.contains("staff") {
        return Some(BankCategory::Staves);
    }
    if contains_any(name, WEAPON_WORDS)
        || contains_sword_not_fish(name)
        || contains_word_after(name, "bow")
    {
        return Some(BankCategory::Weapons);
    }
    None
}

/// Armour, food and herbs.
pub(super) fn armour_food_herbs(name: &LowercaseName<'_>) -> Option<BankCategory> {
    if contains_any(name, RANGED_ARMOUR_WORDS) {
        return Some(BankCategory::RangedArmour);
    }
    if contains_any(name, ARMOUR_WORDS) {
        return Some(BankCategory::Armour);
    }
    if contains_any(name, FOOD_WORDS)
        || contains_word(name, "cod")
        || contains_word(name, "pie")
        || name.contains("strange fruit")
    {
        return Some(BankCategory::Food);
    }
    if contains_any(name, HERB_WORDS) || name.is("herb") {
        return Some(BankCategory::Herbs);
    }
    None
}

/// Ores, bars, keys, gems, logs, supplies and the junk ids.
pub(super) fn ores_logs_supplies_junk(id: i32, name: &LowercaseName<'_>) -> Option<BankCategory> {
    if name.is("half of a key") || name.is("crystal key") {
        return Some(BankCategory::OresBarsGems);
    }
    if contains_any(name, GEM_WORDS)
        || ["ore", "bar", "bars", "coal", "gem"]
            .iter()
            .any(|word| contains_word(name, word))
    {
        return Some(BankCategory::OresBarsGems);
    }
    if name.contains("logs") || name.contains("plank") {
        return Some(BankCategory::Logs);
    }
    if contains_any(name, SUPPLY_WORDS) {
        return Some(BankCategory::Supplies);
    }
    if id == 526 || id == 532 {
        return Some(BankCategory::Junk);
    }
    None
}

/// Returns the category for a row, defaulting unmatched names to `junk`.
pub fn category_of<R: BankSortRow + ?Sized>(item: &R) -> BankCategory {
    rule_for(item.id(), item.name()).unwrap_or(BankCategory::Junk)
}

/// Returns whether no rule (including an explicit junk id) matched the row.
pub fn is_unmatched<R: BankSortRow + ?Sized>(item: &R) -> bool {
    rule_for(item.id(), item.name()).is_none()
}

#[derive(Debug)]
pub(super) struct LowercaseName<'a> {
    text: Cow<'a, str>,
}

impl<'a> LowercaseName<'a> {
    pub(super) fn new(name: &'a str) -> Self {
        let text = if name.is_ascii() {
            Cow::Borrowed(name)
        } else {
            Cow::Owned(name.to_lowercase())
        };
        Self { text }
    }

    pub(super) fn as_str(&self) -> &str {
        self.text.as_ref()
    }

    pub(super) fn is(&self, expected: &str) -> bool {
        self.as_str().eq_ignore_ascii_case(expected)
    }

    pub(super) fn contains(&self, needle: &str) -> bool {
        find_ascii(self.as_str(), needle, 0).is_some()
    }

    pub(super) fn starts_with_at(&self, start: usize, prefix: &str) -> bool {
        let Some(bytes) = self
            .as_str()
            .as_bytes()
            .get(start..start.saturating_add(prefix.len()))
        else {
            return false;
        };
        bytes.eq_ignore_ascii_case(prefix.as_bytes())
    }

    pub(super) fn equal_at(&self, start: usize, expected: &str) -> bool {
        self.as_str().len() == start.saturating_add(expected.len())
            && self.starts_with_at(start, expected)
    }
}

pub(super) fn find_ascii(name: &str, needle: &str, from: usize) -> Option<usize> {
    let bytes = name.as_bytes();
    let pattern = needle.as_bytes();
    if pattern.is_empty() {
        return (from <= bytes.len()).then_some(from);
    }
    if pattern.len() > bytes.len() || from > bytes.len().saturating_sub(pattern.len()) {
        return None;
    }
    (from..=bytes.len() - pattern.len())
        .find(|&start| bytes[start..start + pattern.len()].eq_ignore_ascii_case(pattern))
}

pub(super) fn contains_any(name: &LowercaseName<'_>, fragments: &[&str]) -> bool {
    fragments.iter().any(|fragment| name.contains(fragment))
}

pub(super) fn is_js_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub(super) fn contains_word(name: &LowercaseName<'_>, word: &str) -> bool {
    let text = name.as_str();
    let mut from = 0;
    while let Some(start) = find_ascii(text, word, from) {
        let end = start + word.len();
        if (start == 0 || !is_js_word_byte(text.as_bytes()[start - 1]))
            && (end == text.len() || !is_js_word_byte(text.as_bytes()[end]))
        {
            return true;
        }
        from = start + 1;
    }
    false
}

pub(super) fn ends_with_word(name: &LowercaseName<'_>, suffix: &str) -> bool {
    let text = name.as_str();
    let Some(start) = text.len().checked_sub(suffix.len()) else {
        return false;
    };
    name.starts_with_at(start, suffix)
        && (start == 0 || !is_js_word_byte(text.as_bytes()[start - 1]))
}

pub(super) fn contains_word_after(name: &LowercaseName<'_>, fragment: &str) -> bool {
    let text = name.as_str();
    let mut from = 0;
    while let Some(start) = find_ascii(text, fragment, from) {
        let end = start + fragment.len();
        if end == text.len() || !is_js_word_byte(text.as_bytes()[end]) {
            return true;
        }
        from = start + 1;
    }
    false
}

pub(super) fn contains_sword_not_fish(name: &LowercaseName<'_>) -> bool {
    let text = name.as_str();
    let mut from = 0;
    while let Some(start) = find_ascii(text, "sword", from) {
        let end = start + "sword".len();
        if !name.starts_with_at(end, "fish") {
            return true;
        }
        from = start + 1;
    }
    false
}
