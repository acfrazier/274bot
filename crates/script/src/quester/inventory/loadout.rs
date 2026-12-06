//! Loadout references: the worn and carried items a loadout names.
use super::{Collector, ItemFacts, Mark, Source};
use crate::quester::compile::CompileError;
use api::loadout::Loadout;

/// How a loadout's items are kept: required carry, reserved worn gear, and
/// whether lower-tier metal or melee candidates may stand in for the named item.
#[derive(Clone, Copy)]
pub(super) struct LoadoutMarks {
    pub required: bool,
    pub reserve_worn: bool,
    pub allow_lower_tier: bool,
}

pub(super) fn collect_header_loadouts(
    collector: &mut Collector<'_>,
    source: &Source<'_, '_>,
    reserve: bool,
) -> Result<(), CompileError> {
    for (name, authored) in &source.header.loadouts {
        for (slot, alias) in &authored.worn {
            let item = collector.add_alias(
                alias,
                1,
                Mark {
                    carried: false,
                    reserve,
                },
            )?;
            collector.claim_slot_name(slot);
            collector.claim_item_positions(&item.wear_positions);
        }
        for carry in &authored.carry {
            let qty =
                i32::try_from(carry.qty).map_err(|_| CompileError::code("invalid-quantity"))?;
            collector.add_alias(
                &carry.item,
                qty,
                Mark {
                    carried: false,
                    reserve,
                },
            )?;
        }

        let qualified = format!("{}/{}", source.cx.path.0, name);
        let Some(loadout) = source.cx.loadouts.resolve(&qualified) else {
            return Err(CompileError::code("unknown-loadout").with_detail(qualified));
        };
        if loadout.operator_override() {
            let marks = LoadoutMarks {
                required: false,
                reserve_worn: reserve,
                allow_lower_tier: false,
            };
            collect_operator_loadout(collector, loadout.row(), marks)?;
        }
    }
    Ok(())
}

fn collect_operator_loadout(
    collector: &mut Collector<'_>,
    row: &Loadout,
    marks: LoadoutMarks,
) -> Result<(), CompileError> {
    for (slot, name) in &row.worn {
        let mark = Mark {
            carried: false,
            reserve: marks.reserve_worn,
        };
        let item = collector.add_name(name, 1, mark)?;
        collector.claim_slot_name(slot);
        collector.claim_item_positions(&item.wear_positions);
    }
    for name in &row.unassigned {
        collector.add_name(name, 1, Mark::PLAIN)?;
    }
    for carry in &row.carry {
        let qty = i32::try_from(carry.qty).map_err(|_| CompileError::code("invalid-quantity"))?;
        let mark = Mark {
            carried: marks.required,
            reserve: marks.required,
        };
        collector.add_name(carry.item.as_str(), qty, mark)?;
    }
    Ok(())
}

pub(super) fn collect_loadout_reference(
    collector: &mut Collector<'_>,
    name: &str,
    source: &Source<'_, '_>,
    marks: LoadoutMarks,
) -> Result<(), CompileError> {
    let qualified = if name.contains('/') {
        name.to_owned()
    } else {
        format!("{}/{}", source.cx.path.0, name)
    };
    let loadout = source
        .cx
        .loadouts
        .resolve(&qualified)
        .ok_or_else(|| CompileError::code("unknown-loadout").with_detail(qualified.as_str()))?;
    let local_name = qualified
        .strip_prefix(&format!("{}/", source.cx.path.0))
        .and_then(|local| source.header.loadouts.get(local));
    if loadout.operator_override() {
        collect_operator_loadout(collector, loadout.row(), marks)?;
    } else if let Some(authored) = local_name {
        for (slot, alias) in &authored.worn {
            let mark = Mark {
                carried: false,
                reserve: marks.reserve_worn,
            };
            let item = collector.add_alias(alias, 1, mark)?;
            collector.claim_slot_name(slot);
            collector.claim_item_positions(&item.wear_positions);
        }
        for carry in &authored.carry {
            let qty =
                i32::try_from(carry.qty).map_err(|_| CompileError::code("invalid-quantity"))?;
            let mark = Mark {
                carried: marks.required,
                reserve: marks.required,
            };
            collector.add_alias(&carry.item, qty, mark)?;
        }
    } else {
        // A compiled row without its source header is not expected, but its
        // display-name values remain the compiler's established resolution form.
        collect_operator_loadout(collector, loadout.row(), marks)?;
    }

    if marks.allow_lower_tier {
        collect_lower_tier_candidates(collector, loadout.row(), marks.reserve_worn)?;
    }
    Ok(())
}

fn collect_lower_tier_candidates(
    collector: &mut Collector<'_>,
    row: &Loadout,
    reserve: bool,
) -> Result<(), CompileError> {
    for (slot, wanted) in &row.worn {
        let wanted_item = collector
            .selected
            .resolve_item_name(wanted)
            .ok_or_else(|| {
                CompileError::code("unresolved-loadout-item").with_detail(wanted.as_str())
            })?;
        let wanted_name = wanted_item.name.as_deref().unwrap_or(wanted);
        for candidate in collector.selected.items() {
            if candidate.is_certificate() {
                continue;
            }
            let Some(name) = candidate.name.as_deref() else {
                continue;
            };
            let special = (wanted_name.eq_ignore_ascii_case("dragon longsword")
                && name.eq_ignore_ascii_case("rune sword"))
                || (wanted_name.eq_ignore_ascii_case("rune platebody")
                    && name.eq_ignore_ascii_case("rune chainbody"));
            let relevant = candidate.id == wanted_item.id
                || special
                || crate::melee_weapons::same_or_lower_metal_item(name, wanted_name)
                || (slot.eq_ignore_ascii_case("righthand")
                    && crate::melee_weapons::same_or_lower_melee_weapon(name, wanted_name));
            if relevant
                && collector
                    .selected
                    .resolve_item_name(name)
                    .is_some_and(|resolved| resolved.id == candidate.id)
            {
                let item = ItemFacts::from_item(candidate, name);
                let mark = Mark {
                    carried: false,
                    reserve,
                };
                collector.add_item(&item, 1, mark)?;
                collector.claim_slot_name(slot);
                collector.claim_item_positions(&item.wear_positions);
            }
        }
    }
    Ok(())
}
