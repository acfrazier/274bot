//! Projection of a loadout into the gear, supplies and weapon a frontend shows.

use super::*;

/// Hat-first worn names, then unassigned, after trim and empty filter.
pub fn project_gear<'a, I>(worn: impl Fn(&str) -> Option<&'a str>, unassigned: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut out = Vec::new();
    for slot in WornSlot::ALL {
        if let Some(item) = worn(slot.id())
            .map(str::trim)
            .filter(|item| !item.is_empty())
        {
            out.push(item.to_string());
        }
    }
    for item in unassigned {
        let item = item.trim();
        if !item.is_empty() {
            out.push(item.to_string());
        }
    }
    out
}

/// Trimmed righthand, otherwise the caller fallback (including empty).
pub fn project_weapon(righthand: Option<&str>, fallback: Option<&str>) -> Option<String> {
    if let Some(name) = righthand.map(str::trim).filter(|name| !name.is_empty()) {
        return Some(name.to_string());
    }
    fallback.map(str::to_string)
}

/// One carry row after trim. Empty item names are dropped.
pub fn carry_entry(item: &str, qty: u32) -> Option<CarryEntry> {
    let item = item.trim();
    if item.is_empty() {
        None
    } else {
        Some(CarryEntry::new(item, qty))
    }
}

pub fn gear_of(loadout: &serde_json::Value) -> Vec<String> {
    if loadout.is_null() {
        return Vec::new();
    }
    let worn = loadout.get("worn").and_then(|v| v.as_object());
    let unassigned = loadout
        .get("unassigned")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| row.as_str());
    project_gear(|slot| worn_item(worn, slot), unassigned)
}

pub fn supplies_of(loadout: &serde_json::Value) -> Vec<CarryEntry> {
    if loadout.is_null() {
        return Vec::new();
    }
    loadout
        .get("carry")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(carry_row)
        .collect()
}

/// One saved supply row: its item name and quantity, where a missing or zero
/// quantity counts as one.
fn carry_row(row: &serde_json::Value) -> Option<CarryEntry> {
    let item = row.get("item").and_then(|v| v.as_str())?;
    let qty = row
        .get("qty")
        .and_then(|v| v.as_u64())
        .filter(|n| *n > 0)
        .unwrap_or(1) as u32;
    carry_entry(item, qty)
}

/// The worn item a saved `worn` map names in `slot`.
fn worn_item<'a>(
    worn: Option<&'a serde_json::Map<String, serde_json::Value>>,
    slot: &str,
) -> Option<&'a str> {
    worn?.get(slot)?.as_str()
}

pub fn weapon_of(loadout: &serde_json::Value, fallback: Option<&str>) -> serde_json::Value {
    match project_weapon(
        loadout
            .get("worn")
            .and_then(|v| v.get("righthand"))
            .and_then(|v| v.as_str()),
        fallback,
    ) {
        Some(name) => serde_json::Value::String(name),
        None => serde_json::Value::Null,
    }
}
