//! Setting resolution for one Grinch start: the items, radius, bank and permissions.

use super::*;
use crate::native::{PrepareContext, SettingsBag};

pub(super) fn prepare(
    cx: &mut PrepareContext<'_>,
    revision: u64,
    bag: Arc<SettingsBag>,
) -> Result<Arc<PreparedConfig>, StartError> {
    let ids = item_ids(&bag)?;
    if ids.is_empty() {
        return Err(config_error(
            "items",
            "empty-items",
            "select at least one item",
        ));
    }
    if ids.iter().any(|id| cx.selected.item_by_id(*id).is_none()) {
        return Err(config_error(
            "items",
            "unavailable-item",
            "a selected item is unavailable in this revision",
        ));
    }
    let radius = radius_of(&bag)?;
    let bank = bank_choice(&bag, cx)?;
    check_permissions(&bag)?;
    let prepared = Arc::new(Prepared {
        ids: ids.into(),
        radius,
        bank,
        banks: Arc::clone(&cx.banks),
        selected: Arc::clone(&cx.selected),
    });
    Ok(PreparedConfig::new(
        CARD.id,
        CARD.schema_version,
        revision,
        bag,
        prepared,
    ))
}

/// The item ids the bag selects, in order and without repeats; the whole
/// Grinch list when the setting is unset.
fn item_ids(bag: &SettingsBag) -> Result<Vec<i32>, StartError> {
    let mut ids = Vec::with_capacity(ITEMS.len());
    match bag.get("items") {
        None => ids.extend(ITEMS.iter().map(|(id, _)| *id)),
        Some(serde_json::Value::Array(values)) => {
            if values.len() > u32::BITS as usize {
                return Err(config_error(
                    "items",
                    "items-too-many",
                    "Select at most 32 item IDs",
                ));
            }
            for value in values {
                let id = listed_item(value)?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        Some(_) => {
            return Err(config_error(
                "items",
                "invalid-items",
                "items must be an array of decimal ID strings",
            ))
        }
    }
    Ok(ids)
}

/// One selected item: a decimal id that the Grinch list names.
fn listed_item(value: &serde_json::Value) -> Result<i32, StartError> {
    value
        .as_str()
        .and_then(|value| value.parse::<i32>().ok())
        .filter(is_listed)
        .ok_or_else(|| {
            config_error(
                "items",
                "unknown-item",
                "choose base item IDs from the Grinch list",
            )
        })
}

/// Whether the Grinch list names item `id`.
fn is_listed(id: &i32) -> bool {
    ITEMS.iter().any(|(known, _)| known == id)
}

/// The radius from 1 through 16, defaulting to 12 when unset.
fn radius_of(bag: &SettingsBag) -> Result<u16, StartError> {
    let Some(value) = bag.get("radius") else {
        return Ok(12);
    };
    let radius = value
        .as_i64()
        .filter(|value| (1..=16).contains(value))
        .ok_or_else(|| {
            config_error(
                "radius",
                "invalid-radius",
                "radius must be an integer from 1 through 16",
            )
        })?;
    Ok(radius as u16)
}

/// The named bank the setting selects; `None` for Nearest, which picks the
/// nearest routable bank.
fn bank_choice(bag: &SettingsBag, cx: &PrepareContext<'_>) -> Result<Option<Arc<str>>, StartError> {
    match bag.get("bank") {
        None => Ok(None),
        Some(value) if value.as_str() == Some("Nearest") => Ok(None),
        Some(value) => {
            let name = value.as_str().ok_or_else(|| {
                config_error("bank", "invalid-bank", "choose a named bank or Nearest")
            })?;
            let bank = cx
                .banks
                .banks()
                .iter()
                .find(|bank| bank.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| {
                    config_error("bank", "unknown-bank", "the named bank is unavailable")
                })?;
            Ok(Some(Arc::from(bank.name)))
        }
    }
}

/// The walk permissions are booleans when set.
fn check_permissions(bag: &SettingsBag) -> Result<(), StartError> {
    for key in ["allow_wilderness", "allow_danger_zones", "allow_teleports"] {
        if bag.get(key).is_some_and(|value| !value.is_boolean()) {
            return Err(config_error(
                key,
                "invalid-permission",
                "walk permissions must be boolean",
            ));
        }
    }
    Ok(())
}
