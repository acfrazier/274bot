use api::game_data::{EquipmentNameEntry, SelectedGameData};
use std::cmp::Reverse;

pub struct WeaponPick<'a> {
    pub attack: f64,
    pub prefer_stab: bool,
    pub unusable: &'a [String],
}

fn name_matches_any(names: &[String], requested: &str) -> bool {
    names
        .iter()
        .any(|name| name.eq_ignore_ascii_case(requested))
}

fn candidates<'a>(
    family: &'a [EquipmentNameEntry],
    names: &'a [String],
) -> impl Iterator<Item = &'a EquipmentNameEntry> {
    family
        .iter()
        .filter(|row| row.disposition == "resolved" && name_matches_any(names, &row.requested_name))
}

pub fn known_melee_weapon(family: &[EquipmentNameEntry], names: &[String]) -> Option<String> {
    candidates(family, names)
        .next()
        .map(|row| row.requested_name.clone())
}

pub fn best_melee_weapon(
    data: &SelectedGameData,
    family: &[EquipmentNameEntry],
    available: &[String],
    pick: &WeaponPick<'_>,
) -> Option<String> {
    candidates(family, available)
        .filter(|row| !pick.unusable.contains(&row.requested_name))
        .filter_map(|row| {
            let tier = attack_tier(data, row)?;
            (f64::from(tier) <= pick.attack).then_some((tier, &row.requested_name))
        })
        .min_by_key(|&(tier, name)| {
            let (metal, kind) = name.trim().split_once(' ').unwrap_or(("", name));
            (
                Reverse(tier),
                metal.eq_ignore_ascii_case("bronze"),
                type_rank(kind, pick.prefer_stab),
            )
        })
        .map(|(_, name)| name.clone())
}

fn attack_tier(data: &SelectedGameData, row: &EquipmentNameEntry) -> Option<u8> {
    let id = row.id?;
    if data.revision() != 274 || !data.melee_weapon_tier_rows().is_empty() {
        return Some(data.melee_weapon_tier(id)?.tier.max(1));
    }
    let (metal, _) = row.alias.as_deref()?.split_once('_')?;
    match metal {
        "bronze" | "iron" => Some(1),
        "steel" => Some(5),
        "black" => Some(10),
        "mithril" => Some(20),
        "adamant" => Some(30),
        "rune" => Some(40),
        "dragon" => Some(60),
        _ => None,
    }
}

fn type_rank(kind: &str, stab: bool) -> i8 {
    let kind = kind
        .strip_suffix("(p)")
        .or_else(|| kind.strip_suffix("(P)"))
        .unwrap_or(kind);
    let order = if stab {
        [
            "longsword",
            "battleaxe",
            "dagger",
            "sword",
            "scimitar",
            "mace",
        ]
    } else {
        [
            "scimitar",
            "sword",
            "longsword",
            "dagger",
            "battleaxe",
            "mace",
        ]
    };
    order
        .iter()
        .position(|entry| entry.eq_ignore_ascii_case(kind))
        .map_or(-1, |index| index as i8)
}
