use super::*;

pub(super) fn capture_worn_defence(
    frame: &Frame<'_>,
    tables: &CombatTables,
    input: &mut RiskInput,
) {
    let selected = tables.selected();
    for item in frame.equipment {
        let Some(bonus) = selected.item_combat_bonus(item.def.id) else {
            input.set_missing_facts(true);
            continue;
        };
        checked_add_worn_defence(input, 0, bonus.stabdefence);
        checked_add_worn_defence(input, 1, bonus.slashdefence);
        checked_add_worn_defence(input, 2, bonus.crushdefence);
        checked_add_worn_defence(input, 3, bonus.rangedefence);
    }
}

fn checked_add_worn_defence(input: &mut RiskInput, index: usize, bonus: i16) {
    match input.worn_defence[index].checked_add(bonus) {
        Some(total) => input.worn_defence[index] = total,
        None => {
            input.set_missing_facts(true);
            input.set_overflow(true);
        }
    }
}

pub(super) fn capture_style_def(frame: &Frame<'_>, tables: &CombatTables) -> u8 {
    style_def_bonus(frame, tables).unwrap_or(0)
}

/// The worn weapon's defence style bonus when its selected mode is available,
/// or `None` when any fact that selects it is absent.
fn style_def_bonus(frame: &Frame<'_>, tables: &CombatTables) -> Option<u8> {
    let weapon = frame.equipment.iter().find(|item| item.slot == 3)?;
    let selected = tables.selected();
    let style = tables.weapon_style(weapon.def.id)?;
    let ranged = style.style & StyleMask::RANGED.bits() != 0;
    let varp = if ranged {
        selected.ranged_mode_varp()
    } else {
        tables.melee_mode_varp()
    }?;
    let slot = unique_varp(frame.varps, varp).and_then(|value| u8::try_from(value).ok())?;
    let tab = style.tab?.code();
    let style_fact = tables.weapon_style_slot(weapon.def.id, slot)?;
    let mode_available = if ranged {
        selected
            .ranged_modes()
            .iter()
            .any(|row| row.tab == tab && row.slot == slot)
    } else {
        selected
            .melee_modes()
            .iter()
            .any(|row| row.tab == tab && row.slot == slot)
    };
    mode_available.then_some(style_fact.style_bonus.2)
}
