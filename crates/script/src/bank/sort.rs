//! Pure bank categories, in-category ranks, and a bounded native sort planner.
//!
//! The game's 289 item names are ASCII. That borrowed fast path uses ASCII-insensitive
//! comparisons without allocating; non-ASCII names use Rust's Unicode lowercase fallback.

use std::borrow::Cow;
use std::cmp::Ordering;

use thiserror::Error;

/// One bank-sort category, in the same order and spelling exposed by the compatibility API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum BankCategory {
    /// Coins.
    Coins,
    /// Runes and rune essence.
    Runes,
    /// Staves.
    Staves,
    /// Ammunition.
    Ammunition,
    /// Melee weapons and bows.
    Weapons,
    /// Melee armour.
    Armour,
    /// Ranged armour.
    RangedArmour,
    /// Food.
    Food,
    /// Potions.
    Potions,
    /// Jewellery.
    Jewellery,
    /// Herbs and herb-making ingredients.
    Herbs,
    /// Ores, bars, keys, and gems.
    OresBarsGems,
    /// Logs and planks.
    Logs,
    /// General supplies.
    Supplies,
    /// Tools.
    Tools,
    /// Teleport items.
    Teleports,
    /// Live quest items.
    QuestLive,
    /// Obsolete quest items.
    QuestObsolete,
    /// Junk.
    Junk,
}

/// The compatibility API spelling of each category, in declaration order.
const API_CATEGORY_NAMES: [&str; 19] = [
    "coins",
    "runes",
    "staves",
    "ammunition",
    "weapons",
    "armour",
    "rangedArmour",
    "food",
    "potions",
    "jewellery",
    "herbs",
    "oresBarsGems",
    "logs",
    "supplies",
    "tools",
    "teleports",
    "questLive",
    "questObsolete",
    "junk",
];

impl BankCategory {
    /// Returns the exact compatibility API category spelling.
    pub const fn as_str(self) -> &'static str {
        API_CATEGORY_NAMES[self.order_index()]
    }

    const fn order_index(self) -> usize {
        self as usize
    }
}

/// The compatibility API order. Every category appears exactly once.
pub const CATEGORY_ORDER: [BankCategory; 19] = [
    BankCategory::Coins,
    BankCategory::Runes,
    BankCategory::Staves,
    BankCategory::Ammunition,
    BankCategory::Weapons,
    BankCategory::Armour,
    BankCategory::RangedArmour,
    BankCategory::Food,
    BankCategory::Potions,
    BankCategory::Jewellery,
    BankCategory::Herbs,
    BankCategory::OresBarsGems,
    BankCategory::Logs,
    BankCategory::Supplies,
    BankCategory::Tools,
    BankCategory::Teleports,
    BankCategory::QuestLive,
    BankCategory::QuestObsolete,
    BankCategory::Junk,
];

/// Borrowed item facts needed by bank sorting.
pub trait BankSortRow {
    /// The row's zero-based bank slot.
    fn slot(&self) -> i32;
    /// The item's object id.
    fn id(&self) -> i32;
    /// The item's optional display name.
    fn name(&self) -> Option<&str>;
    /// The item's catalogue cost.
    fn cost(&self) -> i32;
}

impl BankSortRow for api::snapshot::ItemView {
    fn slot(&self) -> i32 {
        self.slot
    }

    fn id(&self) -> i32 {
        self.def.id
    }

    fn name(&self) -> Option<&str> {
        self.def.name.as_deref()
    }

    fn cost(&self) -> i32 {
        self.def.base_value
    }
}

/// Rank used when no named entry matches within a category.
mod planner;
mod rank;
mod rules;

pub use planner::*;
pub use rank::*;
pub use rules::*;
