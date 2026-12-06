//! Structural checks on the selected combat rows: sort order, unique keys and
//! supported values. Any violation refuses the whole table build.
use super::{spotanim_style, unavailable, weapon_style, CombatTab, StyleMask};
use crate::native::ActionError;
use api::game_data::SelectedGameData;

pub(super) fn validate_combat_indexes(selected: &SelectedGameData) -> Result<(), ActionError> {
    validate_npc_rows(selected)?;
    validate_sorted_rows(selected)?;
    validate_weapon_style_facts(selected)?;
    validate_combat_tab_rows(selected)?;
    validate_weapon_style_tabs(selected)?;
    validate_style_values(selected)
}

fn validate_npc_rows(selected: &SelectedGameData) -> Result<(), ActionError> {
    let Some(facts) = selected.npc_names() else {
        return Ok(());
    };
    if facts.rows.windows(2).any(|pair| pair[0].id >= pair[1].id) {
        return Err(unavailable("combat NPC rows are not strictly sorted by id"));
    }
    for row in &facts.rows {
        if row.id < 0
            || row
                .attackrate
                .is_some_and(|rate| !(0..=255).contains(&rate))
            || row.forced_max_hit.is_some_and(|hit| hit < 0)
        {
            return Err(unavailable(
                "combat NPC row has an invalid id, rate, or forced hit",
            ));
        }
    }
    Ok(())
}

fn validate_sorted_rows(selected: &SelectedGameData) -> Result<(), ActionError> {
    if selected
        .style_seqs()
        .windows(2)
        .any(|pair| pair[0].seq_id >= pair[1].seq_id)
        || selected
            .style_spotanims()
            .windows(2)
            .any(|pair| pair[0].spotanim_id >= pair[1].spotanim_id)
        || selected.weapon_styles().windows(2).any(|pair| {
            (pair[0].obj_id, pair[0].style_slot) >= (pair[1].obj_id, pair[1].style_slot)
        })
        || selected
            .combat_tabs()
            .windows(2)
            .any(|pair| pair[0].tab >= pair[1].tab)
    {
        return Err(unavailable(
            "combat style or tab rows are not strictly sorted",
        ));
    }
    Ok(())
}

fn validate_weapon_style_facts(selected: &SelectedGameData) -> Result<(), ActionError> {
    if selected.weapon_styles().windows(2).any(|pair| {
        pair[0].obj_id == pair[1].obj_id
            && (pair[0].style != pair[1].style
                || pair[0].attackrate != pair[1].attackrate
                || pair[0].category != pair[1].category
                || pair[0].tab != pair[1].tab)
    }) {
        return Err(unavailable(
            "weapon style slots disagree on their shared observation facts",
        ));
    }
    Ok(())
}

fn validate_combat_tab_rows(selected: &SelectedGameData) -> Result<(), ActionError> {
    let combat_tabs = selected.combat_tabs();
    for (index, row) in combat_tabs.iter().enumerate() {
        if CombatTab::from_code(row.tab).is_none()
            || row.root_id < 0
            || combat_tabs[..index]
                .iter()
                .any(|previous| previous.root_id == row.root_id)
        {
            return Err(unavailable("combat tab row has an invalid code or root"));
        }
    }
    Ok(())
}

fn validate_weapon_style_tabs(selected: &SelectedGameData) -> Result<(), ActionError> {
    let combat_tabs = selected.combat_tabs();
    for row in selected.weapon_styles() {
        let unmapped = match row.tab {
            Some(code) => match CombatTab::from_code(code) {
                Some(tab) => combat_tabs
                    .binary_search_by_key(&tab.code(), |entry| entry.tab)
                    .is_err(),
                None => true,
            },
            None => false,
        };
        if unmapped {
            return Err(unavailable("weapon style tab has no selected root mapping"));
        }
    }
    Ok(())
}

fn validate_style_values(selected: &SelectedGameData) -> Result<(), ActionError> {
    if selected
        .style_seqs()
        .iter()
        .any(|row| StyleMask::from_bits(row.style).is_none())
        || selected
            .style_spotanims()
            .iter()
            .any(|row| spotanim_style(row).is_none())
        || selected
            .weapon_styles()
            .iter()
            .any(|row| weapon_style(row).is_none())
    {
        return Err(unavailable(
            "combat style row has an unsupported mask or value",
        ));
    }
    Ok(())
}
