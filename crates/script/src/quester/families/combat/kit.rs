//! Loadout kits, loot rows and the until-drop item of the `combat` step.
use super::super::s2::compile_loadout_carry;
use super::args::{LootArg, StyleLoadoutsArg, UntilDropArgs};
use super::*;
use crate::combat::{CompiledKit, Style, StyleKits};
use api::loadout::{Loadout, WornSlot};

/// The kit of every named style (PVP-DESIGN-1026 §4.1): `loadout` is the kit of
/// the opening `style`, `loadouts` names the kit of each style. Naming the
/// opening style in both is refused, since the two would disagree about it.
pub(super) fn compile_kits(
    loadout: Option<&str>,
    loadouts: Option<&StyleLoadoutsArg>,
    style: Style,
    cx: &CompileContext<'_>,
) -> Result<StyleKits, CompileError> {
    let mut kits = StyleKits::default();
    if let Some(name) = loadout {
        kits = kits.with(style, compile_kit(name, cx)?);
    }
    if let Some(named) = loadouts {
        for (kit_style, name) in [
            (Style::Melee, named.melee.as_deref()),
            (Style::Ranged, named.ranged.as_deref()),
            (Style::Mage, named.mage.as_deref()),
        ] {
            let Some(name) = name else {
                continue;
            };
            if kit_style == style && loadout.is_some() {
                return Err(CompileError::code("conflicting-combat-loadouts"));
            }
            kits = kits.with(kit_style, compile_kit(name, cx)?);
        }
    }
    Ok(kits)
}

/// Compiles one named loadout into the worn items and carried stacks a fight wears and carries.
pub(crate) fn compile_kit(
    name: &str,
    cx: &CompileContext<'_>,
) -> Result<Arc<CompiledKit>, CompileError> {
    if name.trim().is_empty() {
        return Err(CompileError::code("unknown-loadout"));
    }
    let qualified = if name.contains('/') {
        name.to_owned()
    } else {
        format!("{}/{}", cx.path.0, name)
    };
    let row = cx
        .loadouts
        .resolve(&qualified)
        .ok_or_else(|| CompileError::code("unknown-loadout"))?
        .row();
    if !row.unassigned.is_empty() {
        return Err(CompileError::code("unsupported-combat-loadout-items"));
    }
    let (worn, two_hander, shield) = compile_worn(row, cx)?;
    if two_hander && shield {
        return Err(CompileError::code("two-handed-kit-with-shield"));
    }
    let carry = compile_carry(&qualified, row, cx)?;
    Ok(Arc::new(CompiledKit {
        worn: Arc::from(worn),
        carry: Arc::from(carry),
        special: None,
    }))
}

type WornKit = (Vec<(u8, i32)>, bool, bool);

/// The worn items of a loadout, and whether it wears a two-hander and a shield.
pub(super) fn compile_worn(
    row: &Loadout,
    cx: &CompileContext<'_>,
) -> Result<WornKit, CompileError> {
    let mut worn = Vec::with_capacity(row.worn.len());
    let (mut two_hander, mut shield) = (false, false);
    for (slot, item) in &row.worn {
        // The wear position the server uses (`quiver` is 13, `legs` 7), not the
        // slot name's index in the loadout's own list.
        let slot = WornSlot::from_id(&slot.to_ascii_lowercase())
            .and_then(|slot| u8::try_from(slot.wearpos()).ok())
            .ok_or_else(|| CompileError::code("invalid-loadout-slot"))?;
        let id = resolve_loadout_item(cx, item)?.0;
        // A two-hander and a shield cannot be worn together: `try_equip` vacates
        // one for the other (`player/scripts/equip.rs2:355-358,371`).
        two_hander |= slot == 3
            && cx
                .selected
                .item_by_id(id)
                .is_some_and(|item| item.is_two_handed());
        shield |= slot == 5;
        worn.push((slot, id));
    }
    Ok((worn, two_hander, shield))
}

/// The carried stacks of a loadout, each with its quantity.
pub(super) fn compile_carry(
    qualified: &str,
    row: &Loadout,
    cx: &CompileContext<'_>,
) -> Result<Vec<(i32, u32)>, CompileError> {
    // Carry ids come from the compiled loadout rows the native consumers use:
    // shared display names can collide (e.g. `Coins` is both 617 and 995),
    // while the compiled rows retain the authored alias identity.
    let compiled_carry = compile_loadout_carry(qualified, row, cx)?;
    let mut carry = Vec::with_capacity(compiled_carry.len());
    for entry in compiled_carry.iter() {
        let qty = u32::try_from(entry.qty)
            .ok()
            .filter(|qty| *qty > 0)
            .ok_or_else(|| CompileError::code("invalid-combat-loadout-quantity"))?;
        carry.push((entry.item.id, qty));
    }
    Ok(carry)
}

pub(super) fn compile_loot(
    loot: &[LootArg],
    cx: &CompileContext<'_>,
) -> Result<Vec<LootItem>, CompileError> {
    let mut rows = Vec::with_capacity(loot.len());
    for entry in loot {
        let (name, qty) = match entry {
            LootArg::Alias(name) => (name.as_str(), 1),
            LootArg::Quantity(row) => (row.obj.as_str(), row.qty),
        };
        if qty == 0 {
            return Err(CompileError::code("invalid-combat-loot-quantity"));
        }
        let (id, display) = resolve_loadout_item(cx, name)?;
        if rows.iter().any(|row: &LootItem| row.id == id) {
            return Err(CompileError::code("duplicate-combat-loot-item"));
        }
        rows.push(LootItem {
            id,
            name: display,
            qty,
        });
    }
    Ok(rows)
}

pub(super) fn compile_until_drop(
    args: UntilDropArgs,
    cx: &CompileContext<'_>,
) -> Result<(UntilDropConfig, LootItem), CompileError> {
    if args.max_kills == 0 {
        return Err(CompileError::code("invalid-combat-until-drop-kill-budget"));
    }
    if args.stop.trim().is_empty() {
        return Err(CompileError::code("invalid-combat-until-drop-stop"));
    }
    let (item_id, item_name) = resolve_loadout_item(cx, &args.obj)?;
    Ok((
        UntilDropConfig {
            item_id,
            max_kills: args.max_kills,
            stop: Arc::from(args.stop),
        },
        LootItem {
            id: item_id,
            name: item_name,
            qty: 1,
        },
    ))
}

pub(super) fn resolve_loadout_item(
    cx: &CompileContext<'_>,
    name: &str,
) -> Result<(i32, Arc<str>), CompileError> {
    let item = cx
        .selected
        .resolve_item_name(name)
        .ok_or_else(|| CompileError::code("unresolved-loadout-item"))?;
    Ok((item.id, Arc::from(item.name.as_deref().unwrap_or(name))))
}

pub(super) fn build_tables(cx: &CompileContext<'_>) -> Result<Arc<CombatTables>, CompileError> {
    let revision = match cx.selected.revision() {
        274 => api::selected::ClientRevision::R274,
        289 => api::selected::ClientRevision::R289,
        377 => api::selected::ClientRevision::R377,
        _ => return Err(CompileError::code("unsupported-revision")),
    };
    let selected = api::game_data::for_revision(revision)
        .map_err(|_| CompileError::code("combat-tables-unavailable"))?;
    CombatTables::build(selected).map_err(|_| CompileError::code("combat-tables-unavailable"))
}
