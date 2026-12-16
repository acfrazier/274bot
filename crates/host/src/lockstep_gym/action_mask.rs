//! `51`-boolean legality mask (`[move(18), consume(5), pray(7), equip(5), combat(16)]`) over
//! [`GameSnapshot`], [`CombatTables`], and [`SlotCooldowns`].

use api::snapshot::{GameSnapshot, PlayerView};
use api::spell_requirements::RIGHT_HAND_SLOT;
use script::combat::tables::PrayerRole;
use script::combat::{attack_label, CombatTables};

use crate::friendly::FriendlySet;

use super::action::{SlotCooldowns, ACTION_MASK_LEN};
use super::action_items::{
    available_escape_teleport, best_melee_switch, best_ranged_switch, best_spec_switch,
    best_standard_food, first_charged_glory, first_combo_food, first_cure_or_boost_potion,
    first_prayer_potion, npc_is_attackable, sorted_nearby_npcs_for_target,
    sorted_nearby_players_with_friendly, stat_base, stat_effective, varp_value, worn_obj_at_slot,
};
use super::action_spells::{
    any_pvp_combat_spell_ready, any_pvp_freeze_spell_ready, best_magic_switch,
};

/// Compute the 51-boolean legality mask `[move(18), consume(5), pray(7), equip(5), combat(16)]`.
pub fn compute_action_mask(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    cooldowns: &SlotCooldowns,
    wilderness_level: i32,
) -> [bool; ACTION_MASK_LEN] {
    compute_action_mask_with_friendly(snapshot, tables, cooldowns, wilderness_level, None)
}

/// Optional target-scoping controls for [`compute_action_mask_with_scope`].
#[derive(Debug, Clone, Copy, Default)]
pub struct CombatMaskScope<'a> {
    pub friendly: Option<&'a FriendlySet>,
    pub target_npc_id: Option<i32>,
}

/// Compute the 51-boolean legality mask with optional [`FriendlySet`] hard PvP target lockout.
pub fn compute_action_mask_with_friendly(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    cooldowns: &SlotCooldowns,
    wilderness_level: i32,
    friendly: Option<&FriendlySet>,
) -> [bool; ACTION_MASK_LEN] {
    compute_action_mask_with_scope(
        snapshot,
        tables,
        cooldowns,
        wilderness_level,
        CombatMaskScope {
            friendly,
            target_npc_id: None,
        },
    )
}

/// Compute the 51-boolean legality mask with optional PvP friendly lockout and PvE NPC pinning.
pub fn compute_action_mask_with_scope(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    cooldowns: &SlotCooldowns,
    wilderness_level: i32,
    scope: CombatMaskScope<'_>,
) -> [bool; ACTION_MASK_LEN] {
    let mut mask = [false; ACTION_MASK_LEN];
    mask[0] = true;
    mask[18] = true;
    mask[23] = true;
    mask[30] = true;
    mask[35] = true;
    if !snapshot.ingame() || snapshot.scene_state() != 2 {
        return mask;
    }
    let locked = cooldowns.input_lock_rem() > 0;
    if !locked {
        fill_move_mask(&mut mask[0..18], snapshot);
    }
    fill_consume_mask(&mut mask[18..23], snapshot, tables, cooldowns, locked);
    fill_pray_mask(&mut mask[23..30], snapshot, tables);
    fill_equip_mask(&mut mask[30..35], snapshot, tables, locked);
    if !locked {
        fill_combat_mask(
            &mut mask[35..51],
            snapshot,
            tables,
            cooldowns,
            wilderness_level,
            scope,
        );
    }
    mask
}

fn fill_move_mask(slice: &mut [bool], snapshot: &GameSnapshot) {
    if snapshot.tile().is_none() || !snapshot.scene().available {
        return;
    }
    for bit in slice.iter_mut().skip(1) {
        *bit = true;
    }
}

fn fill_consume_mask(
    slice: &mut [bool],
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    cooldowns: &SlotCooldowns,
    locked: bool,
) {
    if locked {
        return;
    }
    let std_ready = cooldowns.eat_rem() == 0 && best_standard_food(snapshot, tables).is_some();
    let has_combo = first_combo_food(snapshot, tables).is_some();
    slice[1] = std_ready;
    slice[2] = has_combo && (std_ready || cooldowns.eat_rem() == 0);
    slice[3] = first_prayer_potion(snapshot, tables).is_some();
    slice[4] = first_cure_or_boost_potion(snapshot, tables).is_some();
}

fn fill_pray_mask(slice: &mut [bool], snapshot: &GameSnapshot, tables: &CombatTables) {
    let pray_eff = stat_effective(snapshot, 5);
    let pray_base = stat_base(snapshot, 5);
    if pray_eff > 0 {
        slice[1] = pray_base >= prayer_req(tables, PrayerRole::Protect, 2, 43);
        slice[2] = pray_base >= prayer_req(tables, PrayerRole::Protect, 1, 40);
        slice[3] = pray_base >= prayer_req(tables, PrayerRole::Protect, 0, 37);
        slice[5] = pray_base >= 25;
        slice[6] = best_offensive_prayer(tables, pray_base).is_some();
    }
    slice[4] = active_protect_varp(snapshot).is_some();
}

fn fill_equip_mask(
    slice: &mut [bool],
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    locked: bool,
) {
    if locked {
        return;
    }
    slice[1] = best_melee_switch(snapshot, tables).is_some();
    slice[2] = best_ranged_switch(snapshot, tables).is_some();
    slice[3] = best_magic_switch(snapshot, tables).is_some();
    slice[4] = spec_switch_ready(snapshot, tables);
}

fn fill_combat_mask(
    slice: &mut [bool],
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    cooldowns: &SlotCooldowns,
    wilderness_level: i32,
    scope: CombatMaskScope<'_>,
) {
    let players = sorted_nearby_players_with_friendly(snapshot, scope.friendly);
    for (idx, p) in players.iter().enumerate() {
        slice[1 + idx] =
            player_attackable_with_friendly(snapshot, p, wilderness_level, scope.friendly);
    }
    let npcs = sorted_nearby_npcs_for_target(snapshot, tables, scope.target_npc_id);
    for (idx, n) in npcs.iter().enumerate() {
        slice[5 + idx] = npc_is_attackable(n, tables);
    }
    let rank0_ok = players.first().is_some_and(|p| {
        player_attackable_with_friendly(snapshot, p, wilderness_level, scope.friendly)
    });
    slice[11] = rank0_ok && any_pvp_combat_spell_ready(snapshot, tables);
    slice[12] = rank0_ok && any_pvp_freeze_spell_ready(snapshot, tables);
    slice[13] = wilderness_level <= 20 && available_escape_teleport(snapshot, tables).is_some();
    slice[14] = wilderness_level <= 30 && first_charged_glory(snapshot, tables).is_some();
    slice[15] = cooldowns.logout_lock_rem() == 0;
}

fn spec_switch_ready(snapshot: &GameSnapshot, tables: &CombatTables) -> bool {
    let sa_energy = varp_value(snapshot, 300);
    if let Some((_, sp)) = best_spec_switch(snapshot, tables) {
        if sa_energy >= i32::from(sp.energy) {
            return true;
        }
    }
    varp_value(snapshot, 301) == 0
        && worn_obj_at_slot(snapshot, RIGHT_HAND_SLOT)
            .and_then(|id| tables.selected().special_weapon(id))
            .is_some_and(|sp| sa_energy >= i32::from(sp.energy))
}

pub(crate) fn player_attackable_with_friendly(
    snapshot: &GameSnapshot,
    target: &PlayerView,
    wilderness_level: i32,
    friendly: Option<&FriendlySet>,
) -> bool {
    if friendly.is_some_and(|set| set.contains_player(target)) {
        return false;
    }
    player_attackable(snapshot, target, wilderness_level)
}

pub(crate) fn player_attackable(
    snapshot: &GameSnapshot,
    target: &PlayerView,
    wilderness_level: i32,
) -> bool {
    if attack_label(&target.actor.actions).is_none() {
        return false;
    }
    if wilderness_level <= 0 {
        return true;
    }
    let my_lvl = snapshot
        .local_player()
        .map_or(target.combat_level, |lp| lp.player.combat_level);
    (my_lvl - target.combat_level).abs() <= wilderness_level
}

fn prayer_req(tables: &CombatTables, role: PrayerRole, tier: u8, fallback: i32) -> i32 {
    tables.prayer(role, tier).map_or(fallback, |p| p.level)
}

pub(crate) fn active_protect_varp(snapshot: &GameSnapshot) -> Option<(i32, u8)> {
    if varp_value(snapshot, 97) == 1 {
        Some((97, 2))
    } else if varp_value(snapshot, 96) == 1 {
        Some((96, 1))
    } else if varp_value(snapshot, 95) == 1 {
        Some((95, 0))
    } else {
        None
    }
}

pub(crate) fn best_offensive_prayer(tables: &CombatTables, pray_base: i32) -> Option<(i32, i32)> {
    for tier in [2u8, 1, 0] {
        if let Some(p) = tables.prayer(PrayerRole::Strength, tier) {
            if pray_base >= p.level {
                return Some((p.button_com, p.varp));
            }
        }
    }
    None
}
