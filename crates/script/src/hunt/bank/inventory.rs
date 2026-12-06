use super::plan::BankProj;
use super::scene::{BankObservation, BankRow};
use super::APPROACH_RADIUS;
use crate::hunt::fight::Tile;

pub(super) fn live_dist(here: Tile, tile: Tile) -> i32 {
    if here.level != tile.level {
        return 1_000_000;
    }
    (here.x - tile.x).abs().max((here.z - tile.z).abs())
}

pub(super) fn real_slot(row: &BankRow) -> bool {
    row.has_slot && row.slot >= 0
}

pub(super) fn eq_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

pub(super) fn food_forms(food: &str) -> Vec<String> {
    let key = food.trim().to_lowercase();
    let forms: &[&str] = match key.as_str() {
        "cake" => &["cake", "2/3 cake", "slice of cake"],
        "chocolate cake" => &["chocolate cake", "2/3 chocolate cake", "chocolate slice"],
        "plain pizza" => &["plain pizza", "1/2 plain pizza"],
        "meat pizza" => &["meat pizza", "1/2 meat pizza"],
        "anchovy pizza" => &["anchovy pizza", "1/2 anchovy pizza"],
        "pineapple pizza" => &["pineapple pizza", "1/2 pineapple pizza"],
        "redberry pie" => &["redberry pie", "half a redberry pie"],
        "meat pie" => &["meat pie", "half a meat pie"],
        "apple pie" => &["apple pie", "half an apple pie"],
        _ => return vec![key],
    };
    forms.iter().map(|s| (*s).to_string()).collect()
}

pub(super) fn is_food_name(name: &str, forms: &[String]) -> bool {
    forms.iter().any(|form| eq_name(form, name))
}

pub(super) fn needs_shield(proj: &BankProj) -> bool {
    proj.style.eq_ignore_ascii_case("melee") || proj.fire_at_range
}

pub(super) fn in_lair(proj: &BankProj, obs: &BankObservation) -> bool {
    let Some(here) = obs.here else {
        return false;
    };
    proj.area.contains(here, 1)
}

pub(super) fn near_bank(obs: &BankObservation, bank: Tile) -> bool {
    obs.here
        .is_some_and(|here| live_dist(here, bank) <= APPROACH_RADIUS)
}

pub(super) fn slotted(obs: &BankObservation) -> impl Iterator<Item = &BankRow> {
    obs.inv.iter().filter(|row| real_slot(row) && row.count > 0)
}

pub(super) fn count_id(rows: &[BankRow], id: i32) -> i32 {
    rows.iter()
        .filter(|row| row.id == id && row.count > 0)
        .map(|row| row.count)
        .sum()
}

pub(super) fn slotted_count_id(obs: &BankObservation, id: i32) -> i32 {
    slotted(obs)
        .filter(|row| row.id == id)
        .map(|row| row.count)
        .sum()
}

pub(super) fn slotted_has_id(obs: &BankObservation, id: i32) -> bool {
    slotted(obs).any(|row| row.id == id)
}

pub(super) fn name_count(rows: &[BankRow], name: &str) -> i32 {
    rows.iter()
        .filter(|row| row.count > 0 && eq_name(&row.name, name))
        .map(|row| row.count)
        .sum()
}

pub(super) fn slotted_has_name(obs: &BankObservation, name: &str) -> bool {
    slotted(obs).any(|row| eq_name(&row.name, name))
}

pub(super) fn equip_has_name(obs: &BankObservation, name: &str) -> bool {
    obs.equipment
        .iter()
        .any(|row| row.count > 0 && eq_name(&row.name, name))
}

pub(super) fn held_name(obs: &BankObservation, name: &str) -> bool {
    equip_has_name(obs, name)
        || obs
            .bank_side
            .iter()
            .any(|row| row.count > 0 && eq_name(&row.name, name))
        || slotted_has_name(obs, name)
}

pub(super) fn food_count(obs: &BankObservation, forms: &[String]) -> i32 {
    // Frozen `foodCount` counts edible food only (`isEdibleFood` rejects
    // noted rows): a noted stack must not satisfy the food stage.
    slotted(obs)
        .filter(|row| !row.noted && is_food_name(&row.name, forms))
        .map(|row| row.count.max(1))
        .sum()
}

pub(super) fn pack_used(obs: &BankObservation) -> usize {
    if obs.bank_open {
        obs.bank_side
            .iter()
            .filter(|row| row.count > 0 && !row.name.is_empty())
            .count()
    } else {
        slotted(obs).count()
    }
}

pub(super) fn pack_full(obs: &BankObservation) -> bool {
    obs.inv_size > 0 && pack_used(obs) >= obs.inv_size as usize
}

pub(super) fn inv_empty(obs: &BankObservation) -> bool {
    !obs.inv.iter().any(real_slot)
}

pub(super) fn can_wear(row: &BankRow) -> bool {
    row.ops.iter().any(|op| {
        let n = op.to_ascii_lowercase();
        n.contains("wear") || n.contains("wield")
    })
}

pub(super) fn find_named<'a>(rows: &'a [BankRow], name: &str) -> Option<&'a BankRow> {
    rows.iter()
        .find(|row| row.count > 0 && eq_name(&row.name, name) && !row.name.is_empty())
}

pub(super) fn held(obs: &BankObservation, name: &str) -> i32 {
    name_count(&slotted(obs).cloned().collect::<Vec<_>>(), name)
}
