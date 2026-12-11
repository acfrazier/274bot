//! Content-derived PvP Magic weapon switch, combat spell (`magic_combat_spells.dbrow` +
//! `pvp_magic.rs2:11-36` + `flames_of_zamorak.rs2:1-34`), and freeze spell (`Entangle` / `Snare` /
//! `Bind`, `magic_combat_spells.dbrow:305-357`, `interface.pack:1573,1583,1593`) selectors.

use api::game_data::{SelectedGameData, SpellFact};
use api::selected::Truth;
use api::snapshot::{GameSnapshot, ItemView};
use api::spell_requirements::{stands_in, RIGHT_HAND_SLOT};
use script::combat::tables::StyleMask;
use script::combat::CombatTables;

use super::action_items::{rune_satisfied, stat_effective, worn_obj_at_slot};

struct FreezeSpellRow {
    component_id: i32,
    level: i32,
    members: bool,
    runes: [(&'static str, i32); 3],
}

/// Standard-spellbook PvP bind/hold spells ordered by descending `freeze_time` (`24 -> 16 -> 8`
/// ticks; `magic_combat_spells.dbrow:305-357`, `interface.pack:1573,1583,1593`).
const FREEZE_SPELL_ROWS: [FreezeSpellRow; 3] = [
    FreezeSpellRow {
        component_id: 1592,
        level: 79,
        members: true,
        runes: [("naturerune", 4), ("waterrune", 5), ("earthrune", 5)],
    },
    FreezeSpellRow {
        component_id: 1582,
        level: 50,
        members: true,
        runes: [("naturerune", 3), ("waterrune", 4), ("earthrune", 4)],
    },
    FreezeSpellRow {
        component_id: 1572,
        level: 20,
        members: false,
        runes: [("naturerune", 2), ("waterrune", 3), ("earthrune", 3)],
    },
];

/// Best Magic staff/wand weapon switch in `snapshot.inventory()` (`StyleMask::MAGIC`).
pub(crate) fn best_magic_switch<'a>(
    snapshot: &'a GameSnapshot,
    tables: &CombatTables,
) -> Option<&'a ItemView> {
    snapshot
        .inventory()
        .iter()
        .filter(|item| is_magic_weapon(tables, item.def.id))
        .max_by_key(|item| magic_switch_rank(tables, item))
}

fn is_magic_weapon(tables: &CombatTables, obj_id: i32) -> bool {
    tables
        .weapon_style(obj_id)
        .is_some_and(|ws| ws.style & StyleMask::MAGIC.bits() != 0)
}

fn magic_switch_rank(tables: &CombatTables, item: &ItemView) -> (i32, i32, i32) {
    let selected = tables.selected();
    let unlocks_spell = i32::from(is_spell_required_staff(selected, item.def.id));
    let magic_atk = selected
        .item_combat_bonus(item.def.id)
        .map_or(0, |b| b.magicattack);
    (unlocks_spell, i32::from(magic_atk), -item.slot)
}

fn is_spell_required_staff(selected: &SelectedGameData, obj_id: i32) -> bool {
    selected
        .spells()
        .iter()
        .filter_map(|sp| sp.wornrequired.as_deref())
        .filter_map(|alias| selected.item_by_alias(alias))
        .any(|item| item.id == obj_id)
}

fn world_members_truth(snapshot: &GameSnapshot) -> Truth {
    if snapshot.world().members {
        Truth::True
    } else {
        Truth::False
    }
}

/// Highest-damage castable PvP combat spell `component_id` (`Fire Wave` `1189`, `Flames of Zamorak`
/// `1192`, etc.) given `right_hand` (after any intra-tick `equip_op` switch).
pub(crate) fn best_pvp_combat_spell(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    right_hand: Option<i32>,
) -> Option<i32> {
    let magic_eff = stat_effective(snapshot, 6);
    let members = world_members_truth(snapshot);
    let selected = tables.selected();
    selected
        .spells()
        .iter()
        .filter(|sp| {
            pvp_combat_spell_castable(snapshot, selected, sp, magic_eff, right_hand, members)
        })
        .max_by_key(|sp| {
            (
                sp.maxhit,
                sp.level,
                sp.wornrequired.is_some(),
                sp.component_id,
            )
        })
        .map(|sp| sp.component_id)
}

fn pvp_combat_spell_castable(
    snapshot: &GameSnapshot,
    selected: &SelectedGameData,
    spell: &SpellFact,
    magic_eff: i32,
    right_hand: Option<i32>,
    members: Truth,
) -> bool {
    // CONTENT: `magic.if:546` defines `crumble_undead` with `actiontarget=npc` only (`OpPlayerTHandler.ts:23`).
    if spell.source_row == "magic_spell_crumble_undead"
        || spell.component_id < 0
        || spell.maxhit <= 0
        || magic_eff < spell.level
    {
        return false;
    }
    if spell.members && members != Truth::True {
        return false;
    }
    if let Some(req_alias) = spell.wornrequired.as_deref() {
        if !required_staff_worn(snapshot, selected, req_alias, right_hand) {
            return false;
        }
    }
    spell
        .runes
        .iter()
        .all(|rune| rune_satisfied(snapshot, selected, rune, right_hand, members))
}

fn required_staff_worn(
    snapshot: &GameSnapshot,
    selected: &SelectedGameData,
    req_alias: &str,
    right_hand: Option<i32>,
) -> bool {
    let Some(req_item) = selected.item_by_alias(req_alias) else {
        return false;
    };
    right_hand == Some(req_item.id)
        || snapshot
            .equipment()
            .iter()
            .any(|it| it.slot != RIGHT_HAND_SLOT && it.def.id == req_item.id)
}

/// Highest-tier castable PvP freeze spell `component_id` (`Entangle` `1592`, `Snare` `1582`, or
/// `Bind` `1572`) given `right_hand` (after any intra-tick `equip_op` switch).
pub(crate) fn best_pvp_freeze_spell(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    right_hand: Option<i32>,
) -> Option<i32> {
    let magic_eff = stat_effective(snapshot, 6);
    let members = world_members_truth(snapshot);
    let selected = tables.selected();
    for row in &FREEZE_SPELL_ROWS {
        if freeze_row_castable(snapshot, selected, row, magic_eff, right_hand, members) {
            return Some(row.component_id);
        }
    }
    None
}

fn freeze_row_castable(
    snapshot: &GameSnapshot,
    selected: &SelectedGameData,
    row: &FreezeSpellRow,
    magic_eff: i32,
    right_hand: Option<i32>,
    members: Truth,
) -> bool {
    if magic_eff < row.level || (row.members && members != Truth::True) {
        return false;
    }
    for &(alias, count) in &row.runes {
        let Some(item) = selected.item_by_alias(alias) else {
            return false;
        };
        let staff_covers = right_hand.is_some_and(|st| stands_in(selected, st, item.id, members));
        if !staff_covers && snapshot.inv_count(item.id) < count {
            return false;
        }
    }
    true
}

/// True when a PvP combat spell can be cast on this tick (either with the worn weapon or via a
/// 1-tick `equip_op == 3` staff switch).
pub(crate) fn any_pvp_combat_spell_ready(snapshot: &GameSnapshot, tables: &CombatTables) -> bool {
    let worn_rhand = worn_obj_at_slot(snapshot, RIGHT_HAND_SLOT);
    if best_pvp_combat_spell(snapshot, tables, worn_rhand).is_some() {
        return true;
    }
    best_magic_switch(snapshot, tables)
        .is_some_and(|st| best_pvp_combat_spell(snapshot, tables, Some(st.def.id)).is_some())
}

/// True when a PvP freeze spell (`Entangle`/`Snare`/`Bind`) can be cast on this tick (either with
/// the worn weapon or via a 1-tick `equip_op == 3` staff switch).
pub(crate) fn any_pvp_freeze_spell_ready(snapshot: &GameSnapshot, tables: &CombatTables) -> bool {
    let worn_rhand = worn_obj_at_slot(snapshot, RIGHT_HAND_SLOT);
    if best_pvp_freeze_spell(snapshot, tables, worn_rhand).is_some() {
        return true;
    }
    best_magic_switch(snapshot, tables)
        .is_some_and(|st| best_pvp_freeze_spell(snapshot, tables, Some(st.def.id)).is_some())
}
