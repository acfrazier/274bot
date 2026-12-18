use super::plan::BankProj;
use super::scene::{BankObservation, BankRow};
use super::APPROACH_RADIUS;
use crate::hunt::fight::Tile;
use crate::hunt::geometry::live_dist;

pub(super) use script::bank::hunt::{
    can_wear, find_named, is_slotted as real_slot, name_matches as eq_name,
    named_count as name_count,
};
pub(super) fn food_forms(food: &str) -> Vec<String> {
    script::food_policy::food_forms_for(crate::hunt::scene::selected_data().as_deref(), food)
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
    script::bank::hunt::slotted(&obs.inv)
}

pub(super) fn slotted_count_id(obs: &BankObservation, id: i32) -> i32 {
    script::bank::hunt::slotted_count_id(&obs.inv, id)
}

pub(super) fn slotted_has_id(obs: &BankObservation, id: i32) -> bool {
    script::bank::hunt::slotted_has_id(&obs.inv, id)
}

pub(super) fn slotted_has_name(obs: &BankObservation, name: &str) -> bool {
    script::bank::hunt::slotted_has_name(&obs.inv, name)
}

pub(super) fn equip_has_name(obs: &BankObservation, name: &str) -> bool {
    script::bank::hunt::equipped_has_name(&obs.equipment, name)
}

pub(super) fn held_name(obs: &BankObservation, name: &str) -> bool {
    script::bank::hunt::held_name(&obs.inv, &obs.equipment, &obs.bank_side, name)
}

pub(super) fn food_count(obs: &BankObservation, forms: &[String]) -> i32 {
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

pub(super) fn held(obs: &BankObservation, name: &str) -> i32 {
    script::bank::hunt::slotted_named_count(&obs.inv, name)
}
