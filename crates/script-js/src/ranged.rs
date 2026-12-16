//! Pure ranged supply predicate shared by RockCrab, MossGiant, and Brimhaven.
//!
//! Frozen source (`api/combat/ranged.ts`):
//! `rangeSupplyEmpty(equipped, carried, ground) =>
//!     equipped <= 0 && carried <= 0 && ground <= 0`.
//!
//! Ownership stays in `script` (shared helper). Callers still compute the three
//! counts; this module only answers the depletion predicate. No host wire,
//! scene scan, or loadout policy.
//!
//! Exported JS marshals with native `Number` before the JSON bridge (which
//! would otherwise turn undefined/NaN/±Infinity into null). This module keeps
//! the `<= 0` decision and accepts finite JSON numbers, null→0, missing→NaN,
//! and IEEE string tags from that shim.

use api::game_data::GameItem;
use serde_json::Value;

/// Resolve one catalog ranged setting before selecting the loadout. Frozen
/// `src/bot/api/combat/rangedSettings.ts:8-13`: `Other` requires a nonblank
/// custom name; all other selections (including the fallback) are trimmed.
pub fn ranged_item<'a>(
    selected: Option<&'a str>,
    custom: Option<&'a str>,
    fallback: &'a str,
    bow: bool,
) -> Result<&'a str, &'static str> {
    let selected = selected.unwrap_or(fallback).trim();
    if selected != "Other" {
        return Ok(selected);
    }
    let custom = custom.unwrap_or("").trim();
    if custom.is_empty() {
        return Err(if bow {
            "Enter a custom ranged weapon name"
        } else {
            "Enter a custom ammunition name"
        });
    }
    Ok(custom)
}

/// Thrown when the weapon is a selected dart or the wanted weapon equals the ammo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeLoadout {
    pub weapon: String,
    pub projectile: String,
    pub thrown: bool,
}

/// A selected `*_dart` uses its canonical name for both slots. Otherwise the
/// raw weapon/ammo are preserved; matching trimmed names are thrown.
/// Frozen `src/bot/api/combat/ranged.ts:20-28`.
pub fn range_loadout_of<'a, I>(items: I, weapon: &str, ammo: &str) -> RangeLoadout
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let wanted = weapon.trim().to_lowercase();
    for (alias, name) in items {
        if alias.ends_with("_dart") && name.to_lowercase() == wanted {
            return RangeLoadout {
                weapon: name.to_string(),
                projectile: name.to_string(),
                thrown: true,
            };
        }
    }
    RangeLoadout {
        weapon: weapon.to_string(),
        projectile: ammo.to_string(),
        thrown: !wanted.is_empty() && wanted == ammo.trim().to_lowercase(),
    }
}

pub fn range_loadout_of_items(items: &[GameItem], weapon: &str, ammo: &str) -> RangeLoadout {
    range_loadout_of(
        items
            .iter()
            .filter_map(|item| Some((item.alias.as_deref()?, item.name.as_deref()?))),
        weapon,
        ammo,
    )
}

/// True when no projectile remains equipped, carried, or on the ground.
///
/// Uses IEEE relational `<= 0.0` (same outcome as JS Number `<=` for finite
/// values and NaN). Does not saturate into integers.
pub fn range_supply_empty(equipped: f64, carried: f64, ground: f64) -> bool {
    equipped <= 0.0 && carried <= 0.0 && ground <= 0.0
}

/// Decode one bridge arg into the f64 operand the predicate compares.
///
/// Exported shim path: JS `Number(value)` then finite number or `"NaN"` /
/// `"Infinity"` / `"-Infinity"`. Direct bind path still sees:
/// - missing → NaN (undefined-like; `NaN <= 0` is false)
/// - null → 0.0 (`null <= 0` is true)
/// - JSON number → as f64 (non-finite never arrives via JSON number)
/// - IEEE string tags → parse
/// - other → NaN (number signature; no object fidelity claim)
pub fn bridge_relational_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => s.parse::<f64>().unwrap_or(f64::NAN),
        Some(_) => f64::NAN,
    }
}

/// Isolate binding entry: three positional JSON args → frozen predicate.
pub fn range_supply_empty_args(args: &[Value]) -> bool {
    range_supply_empty(
        bridge_relational_number(args.first()),
        bridge_relational_number(args.get(1)),
        bridge_relational_number(args.get(2)),
    )
}
