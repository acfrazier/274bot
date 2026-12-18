//! Shared spellbook-teleport content and bank policy.
//!
//! Task adapters own callback sequencing and waits. This module owns the selected-content lookup,
//! spell gates, item counts, and the bank/pack affordability decisions they share.

use crate::bank::ops::{self, BankRow};
use api::game_data::{SelectedGameData, TeleportSpell};
use api::snapshot::WorldTile;
use serde::Deserialize;

/// `BANK_TELEPORT_OPTIONS` (`BankTeleport.ts:17`).
pub const OPTIONS: [&str; 5] = ["Off", "Varrock", "Falador", "Camelot", "Ardougne"];
/// `SPELL_MAX_WILDERNESS` (`wilderness.ts:28`); the spell script blocks casts above level 20
/// (`scripts/skill_magic/scripts/spells/teleport.rs2:17`).
pub const MAX_WILDERNESS: i32 = 20;
/// `BankTeleport.ts:81`: a cast this close to its landing is pointless.
pub const NEAR_LANDING_TILES: i32 = 40;
/// `BankTeleport.depart` casts nothing below Magic 25.
pub const DEPART_MIN_MAGIC: i32 = 25;
/// `BankTeleport.depart` walks a destination this close.
pub const DEPART_WALK_TILES: i32 = 12;
/// `BankTeleport.depart` tracks these rune names when calculating bank stock.
pub const TRACKED_RUNES: [&str; 5] = [
    "Law rune",
    "Air rune",
    "Earth rune",
    "Water rune",
    "Fire rune",
];
/// Jewellery ids in upstream `teleportCatalog.ts:141-206`.
pub const JEWELLERY_IDS: [&str; 6] = [
    "dueling_arena",
    "games_burthorpe",
    "glory_edgeville",
    "glory_karamja",
    "glory_draynor",
    "glory_alkharid",
];
/// `Skills.effective` throws while the stats page is not posted.
pub const MAGIC_UNPOSTED: &str = "Skills.effective";

/// What upstream's spell catalog does not carry in selected game data.
pub struct SpellDefinition {
    pub id: &'static str,
    pub name: &'static str,
    pub source: &'static str,
    pub quest: Option<&'static str>,
}

const CATALOG: [SpellDefinition; 7] = [
    SpellDefinition {
        id: "varrock",
        name: "Varrock",
        source: "magic_spell_teleport_varrock",
        quest: None,
    },
    SpellDefinition {
        id: "lumbridge",
        name: "Lumbridge",
        source: "magic_spell_teleport_lumbridge",
        quest: None,
    },
    SpellDefinition {
        id: "falador",
        name: "Falador",
        source: "magic_spell_teleport_falador",
        quest: None,
    },
    SpellDefinition {
        id: "camelot",
        name: "Camelot",
        source: "magic_spell_teleport_camelot",
        quest: None,
    },
    SpellDefinition {
        id: "ardougne",
        name: "Ardougne",
        source: "magic_spell_teleport_ardougne",
        quest: Some("Plague City"),
    },
    SpellDefinition {
        id: "watchtower",
        name: "Watchtower",
        source: "magic_spell_teleport_watchtower",
        quest: Some("Watch Tower"),
    },
    SpellDefinition {
        id: "trollheim",
        name: "Trollheim",
        source: "magic_spell_teleport_trollheim",
        quest: Some("Eadgar's Ruse"),
    },
];

/// Catalog definition for an exact teleport id, independent of whether selected content has a row.
pub fn definition(id: &str) -> Option<&'static SpellDefinition> {
    CATALOG.iter().find(|entry| entry.id == id)
}

/// Whether `name` names a catalog spell under upstream's case-folded name comparison.
pub fn catalog_id(name: &str) -> Option<&'static str> {
    CATALOG
        .iter()
        .find(|entry| ops::same_name(entry.id, name))
        .map(|entry| entry.id)
}

/// A catalog spell on selected content.
pub struct Spell<'a> {
    definition: &'static SpellDefinition,
    row: &'a TeleportSpell,
}

impl<'a> Spell<'a> {
    fn of(data: &'a SelectedGameData, definition: &'static SpellDefinition) -> Option<Self> {
        data.teleports()
            .iter()
            .find(|row| row.source_row == definition.source)
            .map(|row| Self { definition, row })
    }

    pub fn id(&self) -> &'static str {
        self.definition.id
    }

    pub fn name(&self) -> &'static str {
        self.definition.name
    }

    pub fn source(&self) -> &'static str {
        self.definition.source
    }

    pub fn quest(&self) -> Option<&'static str> {
        self.definition.quest
    }

    pub fn members(&self) -> bool {
        self.row.members
    }

    pub fn level(&self) -> i32 {
        self.row.level
    }

    /// The landing (`to`); `plane` is its level.
    pub fn to(&self) -> WorldTile {
        WorldTile {
            x: self.row.x,
            z: self.row.z,
            level: self.row.plane,
        }
    }

    /// `requires.items`: the runes of one cast, in content order.
    pub fn needs(&self) -> impl Iterator<Item = (&str, i32)> {
        self.row
            .runes
            .iter()
            .map(|rune| (rune.name.as_str(), rune.count))
    }

    /// Own the content-backed facts needed by a task that outlives the selected-data borrow.
    pub fn pick(&self) -> SpellPick {
        SpellPick {
            definition: self.definition,
            to: self.to(),
            level: self.level(),
            quest: self.quest(),
            needs: self
                .needs()
                .map(|(item, count)| Need {
                    item: item.to_owned(),
                    count,
                })
                .collect(),
        }
    }
}

/// A spell's owned facts for a task that outlives the selected-content borrow.
pub struct SpellPick {
    definition: &'static SpellDefinition,
    to: WorldTile,
    level: i32,
    quest: Option<&'static str>,
    needs: Vec<Need>,
}

impl SpellPick {
    pub fn definition(&self) -> &'static SpellDefinition {
        self.definition
    }

    pub fn to(&self) -> WorldTile {
        self.to
    }

    pub fn level(&self) -> i32 {
        self.level
    }

    pub fn quest(&self) -> Option<&'static str> {
        self.quest
    }

    pub fn needs(&self) -> &[Need] {
        &self.needs
    }

    /// Move the owned rune requirements into the task that will withdraw them.
    pub fn into_needs(self) -> Vec<Need> {
        self.needs
    }
}

/// One rune needed for a cast.
pub struct Need {
    item: String,
    count: i32,
}

impl Need {
    pub fn item(&self) -> &str {
        &self.item
    }

    pub fn count(&self) -> i32 {
        self.count
    }
}

/// No posted Magic level; upstream's `Skills.effective('magic')` access throws.
pub struct MagicUnposted;

/// Find the selected-content row for an exact catalog id.
pub fn spell_by_id<'a>(data: &'a SelectedGameData, id: &str) -> Option<Spell<'a>> {
    Spell::of(data, definition(id)?)
}

/// Iterate catalog spells whose content rows exist, in catalog order.
pub fn spells(data: &SelectedGameData) -> impl Iterator<Item = Spell<'_>> + '_ {
    CATALOG
        .iter()
        .filter_map(move |definition| Spell::of(data, definition))
}

/// `BankTeleport.unlocked`: Magic first, then the quest. Members is not checked upstream.
pub fn unlocked(
    magic: Option<i32>,
    level: i32,
    quest: Option<&str>,
    quest_complete: impl FnMut(&str) -> bool,
) -> Result<bool, MagicUnposted> {
    let magic = magic.ok_or(MagicUnposted)?;
    Ok(magic >= level && quest.is_none_or(quest_complete))
}

/// `teleportAllowedFromOrigin(spell, tile).ok`: every catalog spell's wilderness ceiling.
pub fn allowed_from(wilderness_level: i32) -> bool {
    wilderness_level <= MAX_WILDERNESS
}

/// Total count of all rows named `item`; absent pages count as zero.
pub fn count_named<R: BankRow>(rows: Option<&[R]>, item: &str) -> i64 {
    rows.map_or(0, |rows| ops::named_counts(rows, item).map(i64::from).sum())
}

pub struct Stock<'a, R> {
    pub inventory: Option<&'a [R]>,
    pub inventory_size: Option<i32>,
    pub bank: Option<&'a [R]>,
}

/// `Inventory.free()`: zero until the pack size is posted.
pub fn free_slots<R: BankRow>(inventory: Option<&[R]>, size: Option<i32>) -> i64 {
    let size = i64::from(size.unwrap_or(0));
    let used = inventory.map_or(0, occupied_count);
    if size > 0 {
        (size - tally(used)).max(0)
    } else {
        0
    }
}

fn occupied_count<R: BankRow>(rows: &[R]) -> usize {
    rows.iter()
        .filter(|row| row.name().is_some_and(|name| !name.is_empty()))
        .count()
}

/// Whether the gate is open, all runes exist between pack and bank, and missing stacks fit.
pub fn stock_possible<R: BankRow>(
    pick: &SpellPick,
    magic: Option<i32>,
    quest_complete: impl FnMut(&str) -> bool,
    stock: Stock<'_, R>,
) -> Result<bool, MagicUnposted> {
    if !unlocked(magic, pick.level, pick.quest, quest_complete)? {
        return Ok(false);
    }
    let Stock {
        inventory,
        inventory_size,
        bank,
    } = stock;
    let supplied = pick.needs.iter().all(|need| {
        count_named(inventory, &need.item) + count_named(bank, &need.item) >= i64::from(need.count)
    });
    let stacks = pick
        .needs
        .iter()
        .filter(|need| count_named(inventory, &need.item) == 0)
        .count();
    Ok(supplied && tally(stacks) <= free_slots(inventory, inventory_size))
}

/// Whether the inventory lacks any rune needed for one cast.
pub fn short_of<R: BankRow>(inventory: Option<&[R]>, needs: &[Need]) -> bool {
    needs
        .iter()
        .any(|need| count_named(inventory, &need.item) < i64::from(need.count))
}

/// One `keep` row used by `BankTeleport.depart`.
#[derive(Deserialize)]
pub struct Keep {
    item: String,
    count: f64,
}

/// `available[item]`: bank count less what `keep` still needs after the pack.
pub fn available<R: BankRow>(
    inventory: Option<&[R]>,
    bank: Option<&[R]>,
    keep: &[Keep],
    item: &str,
) -> Option<f64> {
    if !TRACKED_RUNES.contains(&item) {
        return None;
    }
    let required = keep
        .iter()
        .filter(|need| ops::same_name(&need.item, item))
        .fold(0.0_f64, |most, need| most.max(need.count));
    Some(count_named(bank, item) as f64 - (required - count_named(inventory, item) as f64).max(0.0))
}

pub fn can_supply<R: BankRow>(
    inventory: Option<&[R]>,
    bank: Option<&[R]>,
    keep: &[Keep],
    item: &str,
    count: i32,
) -> bool {
    available(inventory, bank, keep, item).is_some_and(|have| have >= f64::from(count))
}

/// Whether a catalog spell can be cast from this wilderness origin with the kept bank stock.
pub fn affordable<R: BankRow>(
    spell: &Spell<'_>,
    magic: Option<i32>,
    quest_complete: impl FnMut(&str) -> bool,
    wilderness_level: i32,
    stock: Stock<'_, R>,
    keep: &[Keep],
) -> bool {
    if !unlocked(magic, spell.level(), spell.quest(), quest_complete).unwrap_or(false)
        || !allowed_from(wilderness_level)
    {
        return false;
    }
    let Stock {
        inventory,
        inventory_size,
        bank,
    } = stock;
    let supplied = spell
        .needs()
        .all(|(item, count)| can_supply(inventory, bank, keep, item, count));
    let stacks = spell
        .needs()
        .filter(|(item, _)| count_named(inventory, item) == 0)
        .count();
    supplied && tally(stacks) <= free_slots(inventory, inventory_size)
}

fn tally(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}
