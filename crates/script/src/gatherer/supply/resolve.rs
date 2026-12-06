//! Selected item facts for food, bait, the tick kit and the reserve teleport,
//! resolved from the selected cache and the gathering methods.

use super::{ReserveSpell, RuneCost, SupplyItemFact, TickKit, MAX_RESERVE_RUNES};
use crate::gatherer::settings::GathererSettings;
use crate::native::ConfigError;
use api::game_data::{GameItem, SelectedGameData, TeleportSpell};
use api::gather_methods::{known_rows, GatherCatalog};
use std::sync::Arc;

pub(super) fn resolve_tick_kit(
    settings: &GathererSettings,
    selected: &SelectedGameData,
) -> Result<Option<TickKit>, ConfigError> {
    if settings.tick_method != "Knife" {
        return Ok(None);
    }
    Ok(Some(TickKit {
        knife: resolve_tick_item(selected, "knife")?,
        logs: resolve_tick_item(selected, "logs")?,
    }))
}

pub(super) fn resolve_tick_item(
    selected: &SelectedGameData,
    alias: &str,
) -> Result<SupplyItemFact, ConfigError> {
    selected
        .resolve_item_name(alias)
        .and_then(named_fact)
        .ok_or_else(|| {
            ConfigError::new(
                "tickMethod",
                "item-unavailable",
                format!("the selected cache has no named {alias} item"),
            )
        })
}

/// The item as a supply fact when it has a non-blank name.
pub(super) fn named_fact(item: &GameItem) -> Option<SupplyItemFact> {
    let name = item
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())?;
    Some(SupplyItemFact {
        id: item.id,
        name: Arc::from(name),
    })
}

pub(super) fn has_name(item: &GameItem) -> bool {
    item.name
        .as_deref()
        .is_some_and(|name| !name.trim().is_empty())
}

pub(super) fn resolve_food(
    settings: &mut GathererSettings,
    selected: &SelectedGameData,
) -> Result<Option<SupplyItemFact>, ConfigError> {
    let requested = settings.food.as_str();
    if requested.is_empty() {
        return Ok(None);
    }
    let item = selected
        .resolve_item_name(requested)
        .filter(|item| has_name(item))
        .ok_or_else(|| {
            ConfigError::new(
                "food",
                "unknown-item",
                format!("food {requested:?} is not a selected item alias or name"),
            )
        })?;
    let name = item.name.as_deref().expect("resolved named item");
    settings.food = name.to_string();
    Ok(Some(SupplyItemFact {
        id: item.id,
        name: Arc::from(name),
    }))
}

pub(super) fn resolve_bait(
    settings: &GathererSettings,
    selected: &SelectedGameData,
    catalog: &GatherCatalog,
    methods: &[usize],
) -> Result<Option<SupplyItemFact>, ConfigError> {
    let mut bait_id = None;
    for &index in methods {
        let method = catalog.methods().get(index).ok_or_else(|| {
            ConfigError::new(
                settings.resources_field(),
                "method-index",
                "selected gathering method is unavailable",
            )
        })?;
        for amount in known_rows(&method.consumes) {
            if let Some(existing) = bait_id {
                if existing != amount.item {
                    return Err(ConfigError::new(
                        settings.resources_field(),
                        "unsupported-supplies",
                        "one Gatherer method cannot provision multiple consumed items",
                    ));
                }
            } else {
                bait_id = Some(amount.item);
            }
        }
    }
    bait_id
        .map(|id| selected_item(selected, id, settings.resources_field(), "consumed item"))
        .transpose()
}

pub(super) fn selected_item(
    selected: &SelectedGameData,
    id: i32,
    field: &str,
    description: &str,
) -> Result<SupplyItemFact, ConfigError> {
    let name = selected
        .item_by_id(id)
        .and_then(|item| item.name.as_deref())
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| {
            ConfigError::new(
                field,
                "item-unavailable",
                format!("selected {description} id {id} has no object name"),
            )
        })?;
    Ok(SupplyItemFact {
        id,
        name: Arc::from(name),
    })
}

pub(super) fn resolve_reserve(
    settings: &mut GathererSettings,
    selected: &SelectedGameData,
) -> Result<Option<ReserveSpell>, ConfigError> {
    let requested = settings.reserve_teleport.trim();
    if requested.eq_ignore_ascii_case("off") {
        settings.reserve_teleport = "Off".into();
        return Ok(None);
    }
    let spell = selected
        .teleports()
        .iter()
        .find(|spell| spell.available() && spell.name.eq_ignore_ascii_case(requested))
        .ok_or_else(|| {
            ConfigError::new(
                "reserveTeleport",
                "unknown-spell",
                format!("{requested:?} is not an available selected teleport spell"),
            )
        })?;
    settings.reserve_teleport.clone_from(&spell.name);
    Ok(Some(reserve_spell(spell)?))
}

pub(super) fn reserve_spell(spell: &TeleportSpell) -> Result<ReserveSpell, ConfigError> {
    let mut runes: [Option<RuneCost>; MAX_RESERVE_RUNES] = std::array::from_fn(|_| None);
    let mut rune_len = 0_usize;
    for rune in &spell.runes {
        let per_cast = (rune.count > 0).then_some(rune.count);
        if rune.id < 0 || rune.name.trim().is_empty() || per_cast.is_none() {
            return Err(ConfigError::new(
                "reserveTeleport",
                "invalid-spell-facts",
                format!("{} has an invalid selected rune cost", spell.name),
            ));
        }
        let per_cast = per_cast.expect("checked above");
        if let Some(existing) = runes[..rune_len]
            .iter_mut()
            .filter_map(Option::as_mut)
            .find(|existing| existing.id == rune.id)
        {
            existing.per_cast = existing.per_cast.checked_add(per_cast).ok_or_else(|| {
                ConfigError::new(
                    "reserveTeleport",
                    "invalid-spell-facts",
                    format!("{} has an overflowing selected rune cost", spell.name),
                )
            })?;
            continue;
        }
        if rune_len == MAX_RESERVE_RUNES {
            return Err(ConfigError::new(
                "reserveTeleport",
                "unsupported-spell",
                format!("{} requires more than three rune types", spell.name),
            ));
        }
        runes[rune_len] = Some(RuneCost {
            id: rune.id,
            name: Arc::from(rune.name.as_str()),
            per_cast,
        });
        rune_len += 1;
    }
    if rune_len == 0 {
        return Err(ConfigError::new(
            "reserveTeleport",
            "invalid-spell-facts",
            format!("{} has no selected rune costs", spell.name),
        ));
    }
    Ok(ReserveSpell {
        name: Arc::from(spell.name.as_str()),
        runes,
        rune_len: rune_len as u8,
    })
}
