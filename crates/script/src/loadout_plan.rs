//! Typed loadout planning helpers shared by v1 JSON wrappers and v2 V8.
//!
//! These functions recommend food/gear/supplies/weapon names. They do not
//! drink, equip, withdraw, or invent a snapshot loadout field.

use std::collections::BTreeMap;

use api::game_data::SelectedGameData;

use crate::loadouts_store;
use api::loadout::CarryEntry;

/// One caller-supplied carry row after typed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadoutCarry {
    pub item: String,
    /// Present only when the caller supplied `qty`. Omitted defaults to 1.
    pub qty: Option<u32>,
}

/// Caller-supplied loadout. Not a snapshot field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadoutInput {
    pub name: Option<String>,
    pub worn: BTreeMap<String, String>,
    pub carry: Option<Vec<LoadoutCarry>>,
    pub unassigned: Option<Vec<String>>,
}

/// Finite `n` that is a positive integer `<= u32::MAX`.
pub fn positive_u32(n: f64) -> Option<u32> {
    if n.is_finite() && n.fract() == 0.0 && n >= 1.0 && n <= f64::from(u32::MAX) {
        Some(n as u32)
    } else {
        None
    }
}

/// Finite observation used by boost arithmetic. Negatives are kept.
pub fn finite_number(n: f64) -> Option<f64> {
    n.is_finite().then_some(n)
}

/// Held pack count: finite and `>= 0`. Fractions are allowed.
pub fn held_count(n: f64) -> Option<f64> {
    (n.is_finite() && n >= 0.0).then_some(n)
}

/// First fixed-heal food named by alias or display name, or `None` when no
/// selected match exists. The result uses the selected display name.
pub fn food_of_name<'a, I>(data: Option<&SelectedGameData>, names: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let data = data?;
    for name in names {
        let Some(item) = data.resolve_item_name(name) else {
            continue;
        };
        let Some(display) = item.name.as_deref() else {
            continue;
        };
        if let Some((known, _)) = data
            .fixed_food_heals()
            .find(|(known, _)| known.eq_ignore_ascii_case(display))
        {
            return Some(known.to_string());
        }
    }
    None
}

/// First edible carry name, otherwise `fallback`.
pub fn food_of<'a, I>(data: Option<&SelectedGameData>, names: I, fallback: &str) -> String
where
    I: IntoIterator<Item = &'a str>,
{
    food_of_name(data, names).unwrap_or_else(|| fallback.to_string())
}

pub fn food_of_input(
    data: Option<&SelectedGameData>,
    loadout: Option<&LoadoutInput>,
    fallback: &str,
) -> String {
    let names = loadout
        .and_then(|row| row.carry.as_ref())
        .into_iter()
        .flatten()
        .map(|row| row.item.as_str());
    food_of(data, names, fallback)
}

pub fn gear_of_input(loadout: Option<&LoadoutInput>) -> Vec<String> {
    let Some(loadout) = loadout else {
        return Vec::new();
    };
    loadouts_store::project_gear(
        |slot| loadout.worn.get(slot).map(String::as_str),
        loadout.unassigned.iter().flatten().map(String::as_str),
    )
}

pub fn supplies_of_input(loadout: Option<&LoadoutInput>) -> Vec<CarryEntry> {
    let Some(loadout) = loadout else {
        return Vec::new();
    };
    let Some(carry) = loadout.carry.as_ref() else {
        return Vec::new();
    };
    carry
        .iter()
        .filter_map(|row| {
            let qty = row.qty.unwrap_or(1);
            loadouts_store::carry_entry(&row.item, qty)
        })
        .collect()
}

pub fn weapon_of_input(loadout: Option<&LoadoutInput>, fallback: Option<&str>) -> Option<String> {
    let righthand = loadout
        .and_then(|row| row.worn.get("righthand"))
        .map(String::as_str);
    loadouts_store::project_weapon(righthand, fallback)
}
