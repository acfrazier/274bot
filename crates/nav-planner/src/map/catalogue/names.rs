//! POI naming and priority helpers shared by placement processing.
//!
//! Mapfunction legend entries come from rev 225/289/377 `all.loc` `mapfunction=`
//! marker definitions (`0..=49` in rev 225/274, `50` added in rev 289, `51..=62`
//! added in rev 377). Unknown mapfunction IDs outside the legend receive a
//! deterministic fallback label rather than silently dropping the POI.

use crate::map::cache_revision::CatalogueLocDefinition as LocDefinition;
use crate::map::poi::{Definition, EntityKind, PoiKind};
use crate::map::{MapError, Text};

pub(super) fn borrowed(definition: &LocDefinition) -> Definition<'_> {
    Definition {
        entity: EntityKind::Loc,
        name: &definition.name,
        operations: std::array::from_fn(|index| definition.operations[index].as_deref()),
        active: definition.active,
        mapfunction: definition.mapfunction,
    }
}

const MAPFUNCTION_LEGEND: [Option<&str>; 63] = [
    Some("General Store"),
    Some("Sword Shop"),
    Some("Magic Shop"),
    Some("Axe Shop"),
    Some("Helmet Shop"),
    Some("Bank"),
    Some("Quest Start"),
    Some("Amulet Shop"),
    Some("Mining Site"),
    Some("Furnace"),
    Some("Anvil"),
    Some("Combat Training"),
    Some("Dungeon"),
    Some("Staff Shop"),
    Some("Platebody Shop"),
    Some("Platelegs Shop"),
    Some("Scimitar Shop"),
    Some("Archery Shop"),
    Some("Shield Shop"),
    Some("Altar"),
    Some("Herbalist"),
    Some("Jewelery"),
    Some("Gem Shop"),
    Some("Crafting Shop"),
    Some("Candle Shop"),
    Some("Fishing Shop"),
    Some("Fishing Spot"),
    Some("Clothes Shop"),
    Some("Apothecary"),
    Some("Silk Trader"),
    Some("Kebab Seller"),
    Some("Pub/Bar"),
    Some("Mace Shop"),
    Some("Tannery"),
    Some("Rare Trees"),
    Some("Spinning Wheel"),
    Some("Food Shop"),
    Some("Cookery Shop"),
    Some("Minigames"),
    Some("Water Source"),
    Some("Cooking Range"),
    Some("Skirt Shop"),
    Some("Potters Wheel"),
    Some("Windmill"),
    Some("Mining Shop"),
    Some("Chainmail Shop"),
    Some("Silver Shop"),
    Some("Fur Trader"),
    Some("Spice Shop"),
    Some("Agility Training"),
    Some("Vegetable Store"),
    Some("Slayer Master"),
    Some("Hairdresser"),
    Some("Farming Patch"),
    Some("Makeover Mage"),
    Some("Stronghold of Security"),
    Some("Transportation"),
    None,
    Some("Farming Shop"),
    Some("Loom"),
    Some("Brewery"),
    Some("Dairy Churn"),
    Some("Stagnant Water"),
];

fn mapfunction_legend_name(revision: u16, symbol: u16) -> Option<&'static str> {
    let max_known = match revision {
        ..=274 => 49,
        275..=289 => 50,
        _ => 62,
    };
    if symbol > max_known {
        return None;
    }
    MAPFUNCTION_LEGEND
        .get(usize::from(symbol))
        .copied()
        .flatten()
}

pub(super) fn poi_name(
    revision: u16,
    definition: &LocDefinition,
) -> Result<Option<Text>, MapError> {
    if !definition.name.is_empty() {
        return Text::new(&definition.name).map(Some);
    }
    let Some(symbol) = definition.mapfunction else {
        return Ok(None);
    };
    match mapfunction_legend_name(revision, symbol) {
        Some(name) => Text::new(name).map(Some),
        None => Text::new(&format!("Map Symbol {symbol}")).map(Some),
    }
}

pub(super) fn poi_priority(kind: PoiKind) -> u8 {
    match kind {
        PoiKind::Bank => 0,
        PoiKind::Shop => 1,
        PoiKind::Altar => 2,
        PoiKind::MapSymbol { .. } => 3,
        PoiKind::Label { .. } => 4,
        PoiKind::Transport => 5,
        PoiKind::Teleport => 6,
    }
}

#[cfg(test)]
#[path = "names_tests.rs"]
mod tests;
