//! Wield gates: which tools a need accepts, and when the pack wears one.

use super::*;

fn static_wield_attack(data: &api::game_data::SelectedGameData, id: i32) -> Option<Option<i32>> {
    for tool in api::gather_tools::AXES
        .iter()
        .chain(api::gather_tools::PICKAXES)
    {
        if data
            .item_by_alias(tool.alias)
            .is_some_and(|item| item.id == id)
        {
            return Some(tool.wield_attack);
        }
    }
    None
}

/// A candidate tier fits the selected wield when its attack bonus does not
/// exceed the selected tool's; a tier without a known attack bonus always fits.
fn wield_fits(candidate: Option<i32>, selected: Option<i32>) -> bool {
    match (candidate, selected) {
        (None, _) => true,
        (Some(candidate), Some(selected)) => candidate <= selected,
        (Some(_), None) => false,
    }
}

pub(crate) fn wieldable_for_need(
    data: &api::game_data::SelectedGameData,
    need: &Need,
    id: i32,
) -> bool {
    if need.presence != Presence::Wielded {
        return true;
    }
    match (
        static_wield_attack(data, id),
        static_wield_attack(data, need.item),
    ) {
        (Some(candidate), Some(selected)) => wield_fits(candidate, selected),
        _ => true,
    }
}

pub(super) fn wieldable(
    data: Option<&api::game_data::SelectedGameData>,
    need: &Need,
    id: i32,
) -> bool {
    data.is_none_or(|data| wieldable_for_need(data, need, id))
}

pub(super) fn should_wear(
    data: Option<&api::game_data::SelectedGameData>,
    need: &Need,
    id: i32,
) -> bool {
    need.presence == Presence::Wielded && wieldable(data, need, id)
}
