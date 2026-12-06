//! POI naming and priority helpers shared by placement processing.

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

/// Classic worldmap Key legend names; index = client mapfunction sprite id.
/// Verbatim `WORLDMAP_KEY_NAMES` from the frozen rs2b0t pin
/// (`src/client/mapview/worldmapKeyNames.ts`), the list its world map Key and
/// WalkTo picker (`src/bot/panel/mapPickerTheme.ts` `keyNameToTypeId`) share.
const WORLDMAP_KEY_NAMES: [&str; 49] = [
    "General Store",
    "Sword Shop",
    "Magic Shop",
    "Axe Shop",
    "Helmet Shop",
    "Bank",
    "Quest Start",
    "Amulet Shop",
    "Mining Site",
    "Furnace",
    "Anvil",
    "Combat Training",
    "Dungeon",
    "Staff Shop",
    "Platebody Shop",
    "Platelegs Shop",
    "Scimitar Shop",
    "Archery Shop",
    "Shield Shop",
    "Altar",
    "Herbalist",
    "Jewelery",
    "Gem Shop",
    "Crafting Shop",
    "Candle Shop",
    "Fishing Shop",
    "Fishing Spot",
    "Clothes Shop",
    "Apothecary",
    "Silk Trader",
    "Kebab Seller",
    "Pub/Bar",
    "Mace Shop",
    "Tannery",
    "Rare Trees",
    "Spinning Wheel",
    "Food Shop",
    "Cookery Shop",
    "???",
    "Water Source",
    "Cooking Range",
    "Skirt Shop",
    "Potters Wheel",
    "Windmill",
    "Mining Shop",
    "Chainmail Shop",
    "Silver Shop",
    "Fur Trader",
    "Spice Shop",
];

/// The Key legend name rs2b0t shows for a mapfunction. Jagex's `???` row (38)
/// is shown as "Minigames" (rs2b0t `src/bot/runtime/Settings.ts`
/// `keyIconTypes.optionLabels`). Ids past the legend have no name there.
fn mapfunction_key_name(symbol: u16) -> Option<&'static str> {
    match *WORLDMAP_KEY_NAMES.get(usize::from(symbol))? {
        "???" => Some("Minigames"),
        name => Some(name),
    }
}

/// The loc's own name, else its mapfunction's Key legend name: invisible
/// marker locs carry only a mapfunction. `None` when neither exists; rs2b0t
/// labels no such place, so it is not a POI.
pub(super) fn poi_name(definition: &LocDefinition) -> Result<Option<Text>, MapError> {
    if !definition.name.is_empty() {
        return Text::new(&definition.name).map(Some);
    }
    definition
        .mapfunction
        .and_then(mapfunction_key_name)
        .map(Text::new)
        .transpose()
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
