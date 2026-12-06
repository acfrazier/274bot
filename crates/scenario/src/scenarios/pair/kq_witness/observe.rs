//! The per-snapshot observation phases of [`KqFleetWitness::observe`], split
//! out of the witness module so the state machine and its observation logic
//! stay separately readable. Each phase mutates one slot (or the fleet-level
//! rope/finish fields) in the merged `observe`'s original order.

use super::super::snapshot::{
    pair_bank_id, pair_effective_stat, pair_equipped_ids, pair_inv_id, pair_inv_named,
    pair_local_name, pair_near, pair_observed_hp, pair_varp, pair_visible_peers, pair_xp,
};
use super::{
    KqFleetWitness, KqPackCounts, KqSlotWitness, KqSurvivalClear, KQ_BANK, KQ_LAIR, KQ_LOOT_IDS,
};
use api::snapshot::{GameSnapshot, WorldTile};

/// Identity, the survival-clearing observation, the last-seen record
/// and the combat-gain baselines: the first half of the merged
/// `observe`, in its original order.
pub(super) fn kq_observe_identity_and_gains(slot: &mut KqSlotWitness, snap: &GameSnapshot) {
    slot.tick_first_observed.get_or_insert(snap.tick());
    if slot.name.is_none() {
        slot.name = pair_local_name(snap).map(str::to_owned);
        slot.survived = true;
        slot.strength_baseline = Some(pair_xp(snap, 2));
        slot.ranged_baseline = Some(pair_xp(snap, 4));
    }
    // Survival clears only on hitpoints observed from stats the
    // server has sent since login. An absent row, or the client's
    // zero-filled arrays before the first stat packets, is a
    // missing observation, never a death (`pair_observed_hp`).
    // The first clearing observation is kept for the receipt.
    if let Some(hp) = pair_observed_hp(snap).filter(|&hp| hp <= 0) {
        if slot.survived && slot.survival_cleared.is_none() {
            slot.survival_cleared = Some(KqSurvivalClear {
                tick: snap.tick(),
                hp,
                tile: snap.tile(),
                // The chat ring is newest first
                // (`snapshot.rs`, `chat_lines`).
                chat: snap
                    .chat_lines()
                    .first()
                    .map(|line| line.text.clone())
                    .filter(|text| !text.is_empty()),
            });
        }
        slot.survived = false;
    }
    slot.last_tile = snap.tile();
    slot.last_tick = snap.tick();
    slot.last_bank_component = snap.bank_component_id();
    let strength_xp = pair_xp(snap, 2);
    let ranged_xp = pair_xp(snap, 4);
    slot.strength_gain |= slot
        .strength_baseline
        .is_some_and(|baseline| strength_xp > baseline);
    slot.ranged_gain |= slot
        .ranged_baseline
        .is_some_and(|baseline| ranged_xp > baseline);
}

/// Bank presence, the exact-pack and pass-source terms and the boost
/// check. The snapshot-derived counts the later phases need travel in
/// [`KqPackCounts`] so the snapshot is read once, as in the merged
/// `observe`.
pub(super) fn kq_observe_bank_and_pack(
    slot_index: usize,
    slot: &mut KqSlotWitness,
    snap: &GameSnapshot,
) -> KqPackCounts {
    let at_bank = pair_near(snap, KQ_BANK, 10);
    slot.at_bank_now = at_bank;
    slot.bank_activity |= at_bank
        && (snap.bank_component_id() >= 0 || snap.shop().open || !snap.equipment().is_empty());
    let sharks = pair_inv_named(snap, "Shark");
    let equipped_arrows = snap
        .equipment()
        .iter()
        .filter(|item| item.def.id == 892)
        .map(|item| item.count)
        .sum::<i32>();
    let ropes = pair_inv_named(snap, "Rope");
    let wanted_sharks = if slot_index == 0 { 14 } else { 16 };
    let exact_pack = equipped_arrows == 250
        && sharks == wanted_sharks
        && ropes == if slot_index == 0 { 2 } else { 0 };
    slot.kit_equipped |= pair_equipped_ids(snap, &[1434, 1163, 2503, 2497, 2491, 1731, 1061, 2550]);
    slot.pass_ready |= pair_inv_id(snap, 1854) > 0;
    if slot_index <= 1 {
        slot.pass_bank_seen |=
            snap.bank_component_id() >= 0 && snap.bank_loaded() && pair_bank_id(snap, 1854) > 0;
        slot.pass_source_complete |= slot.pass_bank_seen && slot.pass_ready;
    } else {
        slot.pass_shop_seen |= snap.shop().open;
        slot.pass_source_complete |= slot.pass_shop_seen && slot.pass_ready;
    }
    slot.pack_ready |= at_bank && exact_pack && slot.kit_equipped && slot.pass_source_complete;
    slot.bank_departed |= slot.pack_ready && !at_bank;
    slot.boosted |= pair_effective_stat(snap, 0) > 99
        && pair_effective_stat(snap, 1) > 99
        && pair_effective_stat(snap, 2) > 99;
    KqPackCounts {
        at_bank,
        ropes,
        wanted_sharks,
    }
}

/// The leader's rope withdrawal bookkeeping (fleet-level fields).
pub(super) fn kq_observe_leader_ropes(fleet: &mut KqFleetWitness, slot_index: usize, ropes: i32) {
    let slot = &fleet.slots[slot_index];
    fleet.leader_had_two_ropes |= ropes == 2;
    if fleet.leader_had_two_ropes && slot.surface_rope && (1..=2).contains(&ropes) {
        fleet.surface_rope_count.get_or_insert(ropes);
        fleet.surface_rope_valid = true;
    }
    if let Some(surface_count) = fleet.surface_rope_count {
        fleet.upper_rope_valid |=
            slot.upper_rope && ropes <= surface_count && ropes >= surface_count.saturating_sub(1);
    }
}

/// Surface and upper-cave party holds and rope loci.
pub(super) fn kq_observe_surface_and_party(slot: &mut KqSlotWitness, snap: &GameSnapshot) {
    let peers_visible = pair_visible_peers(snap) >= 3;
    let at_surface = pair_near(
        snap,
        WorldTile {
            x: 3226,
            z: 3108,
            level: 0,
        },
        10,
    );
    let at_upper = pair_near(
        snap,
        WorldTile {
            x: 3508,
            z: 9497,
            level: 2,
        },
        12,
    );
    slot.surface_party |= at_surface && peers_visible;
    slot.upper_party |= at_upper && peers_visible;
    slot.surface_rope |= snap.locs().iter().any(|loc| loc.id == 3828);
    slot.upper_rope |= snap.locs().iter().any(|loc| loc.id == 3831);
}

/// Lair entry transitions and their phase ticks.
pub(super) fn kq_observe_lair(slot: &mut KqSlotWitness, snap: &GameSnapshot) {
    let in_lair = pair_near(snap, KQ_LAIR, 45);
    slot.in_lair_now = in_lair;
    if in_lair && !slot.was_in_lair {
        slot.lair_entries = slot.lair_entries.saturating_add(1);
        if slot.lair_entries == 1 {
            slot.tick_first_lair_entry.get_or_insert(snap.tick());
        }
        if slot.lair_entries == 2 {
            slot.tick_second_lair_entry.get_or_insert(snap.tick());
            slot.second_entry_xp = Some((pair_xp(snap, 2), pair_xp(snap, 4)));
        }
        slot.flying_was_visible = false;
        slot.flying_zero = false;
    }
    slot.was_in_lair = in_lair;
    if slot.lair_entries >= 2 {
        let strength_xp = pair_xp(snap, 2);
        let ranged_xp = pair_xp(snap, 4);
        slot.second_attack |= slot
            .second_entry_xp
            .is_some_and(|(strength, ranged)| strength_xp > strength || ranged_xp > ranged);
    }
}

/// The two Queen forms' visibility, the kill and disappearance counts
/// with their per-entry kill ticks.
pub(super) fn kq_observe_combat(slot: &mut KqSlotWitness, snap: &GameSnapshot) {
    let in_lair = slot.in_lair_now;
    let ground = snap.npcs().iter().find(|npc| npc.r#type == Some(1158));
    let flying = snap.npcs().iter().find(|npc| npc.r#type == Some(1160));
    let ground_hp = match ground.map(|npc| npc.health > 0) {
        Some(hp) => hp,
        None => flying.is_some_and(|npc| npc.health > 0),
    };
    slot.fighting_now = in_lair && ground_hp;
    slot.ground_alive |= in_lair && ground.is_some_and(|npc| npc.health > 0);
    slot.flying_alive |= in_lair && flying.is_some_and(|npc| npc.health > 0);
    slot.flying_zero |= in_lair && flying.is_some_and(|npc| npc.health <= 0);
    slot.flying_was_visible |= in_lair && flying.is_some();
    if in_lair && slot.flying_was_visible && flying.is_none() && ground.is_none() {
        slot.disappearances = slot.disappearances.saturating_add(1);
        if slot.flying_zero {
            slot.kills = slot.kills.saturating_add(1);
            // The kill tick belongs to the entry in progress: a
            // second kill during entry 1 must not set the
            // entry-2 tick, and a kill in a later entry sets
            // neither.
            match slot.lair_entries {
                1 => {
                    slot.tick_first_kill_entry1.get_or_insert(snap.tick());
                }
                2 => {
                    slot.tick_first_kill_entry2.get_or_insert(snap.tick());
                }
                _ => {}
            }
        }
        slot.flying_was_visible = false;
        slot.flying_zero = false;
    }
}

/// The protected cardinal combat formations around each live form.
pub(super) fn kq_observe_formation(
    slot_index: usize,
    slot: &mut KqSlotWitness,
    snap: &GameSnapshot,
) {
    let in_lair = slot.in_lair_now;
    let ground = snap.npcs().iter().find(|npc| npc.r#type == Some(1158));
    let flying = snap.npcs().iter().find(|npc| npc.r#type == Some(1160));
    let magic_prayer = pair_varp(snap, 95).is_some_and(|value| value != 0);
    slot.melee_formation |= in_lair
        && magic_prayer
        && ground.is_some_and(|npc| {
            npc.health > 0 && kq_formation_at(snap, slot_index, npc.network, npc.size, false)
        });
    slot.ranged_formation |= in_lair
        && magic_prayer
        && flying.is_some_and(|npc| {
            npc.health > 0 && kq_formation_at(snap, slot_index, npc.network, npc.size, true)
        });
}

/// One protected-cardinal formation test around a live form's centre.
fn kq_formation_at(
    snap: &GameSnapshot,
    slot_index: usize,
    centre: WorldTile,
    size: i32,
    ranged: bool,
) -> bool {
    snap.tile().is_some_and(|(x, z, level)| {
        let centre_x = centre.x + size / 2;
        let centre_z = centre.z + size / 2;
        let (along, across) = kq_formation_axis(centre_x, centre_z, x, z, slot_index);
        level == centre.level
            && across == 0
            && if ranged {
                (3..=9).contains(&along)
            } else {
                along == size / 2 + 1
            }
    })
}

fn kq_formation_axis(
    centre_x: i32,
    centre_z: i32,
    x: i32,
    z: i32,
    slot_index: usize,
) -> (i32, i32) {
    match slot_index {
        0 => (centre_x - x, (z - centre_z).abs()),
        1 => (x - centre_x, (z - centre_z).abs()),
        2 => (z - centre_z, (x - centre_x).abs()),
        _ => (centre_z - z, (x - centre_x).abs()),
    }
}

/// The food-empty and post-food XP terms.
pub(super) fn kq_observe_food(slot: &mut KqSlotWitness, snap: &GameSnapshot, wanted_sharks: i32) {
    let sharks = pair_inv_named(snap, "Shark");
    let strength_xp = pair_xp(snap, 2);
    let ranged_xp = pair_xp(snap, 4);
    if slot.pack_ready && sharks < wanted_sharks && slot.food_eaten_at.is_none() {
        slot.food_eaten = true;
        slot.food_eaten_at = Some((strength_xp, ranged_xp));
    }
    slot.xp_after_food |= slot
        .food_eaten_at
        .is_some_and(|(strength, ranged)| strength_xp > strength || ranged_xp > ranged);
}

/// The escape and ring-spent terms, once any lair entry happened.
pub(super) fn kq_observe_escapes(slot: &mut KqSlotWitness, snap: &GameSnapshot) {
    if slot.lair_entries == 0 {
        return;
    }
    slot.camelot_escape |= pair_near(
        snap,
        WorldTile {
            x: 2757,
            z: 3478,
            level: 0,
        },
        4,
    );
    let at_duel_arena = pair_near(
        snap,
        WorldTile {
            x: 3315,
            z: 3235,
            level: 0,
        },
        4,
    );
    slot.duel_escape |= at_duel_arena;
    slot.ring_spent |= at_duel_arena
        && [2554, 2556, 2558, 2560, 2562, 2564, 2566]
            .iter()
            .any(|id| pair_inv_id(snap, *id) > 0);
}

/// The listed-loot ground, collection and bank observations.
pub(super) fn kq_observe_loot(slot: &mut KqSlotWitness, snap: &GameSnapshot) {
    if slot.in_lair_now {
        if let Some(item) = snap
            .ground_items()
            .iter()
            .find(|item| KQ_LOOT_IDS.contains(&item.def.id))
        {
            slot.loot_ground = Some(item.def.id);
        }
    }
    if let Some(id) = slot.loot_ground {
        slot.loot_collected |= pair_inv_id(snap, id) > 0;
        if snap.bank_component_id() >= 0 && snap.bank_loaded() {
            slot.loot_banked |= pair_bank_id(snap, id) > 0;
        }
    }
}

/// Fresh bank returns, their phase ticks and the safe-bank term.
pub(super) fn kq_observe_bank_returns(
    slot: &mut KqSlotWitness,
    snap: &GameSnapshot,
    at_bank: bool,
) {
    let fresh_return = slot.lair_entries > slot.bank_returns
        && at_bank
        && snap.bank_component_id() >= 0
        && snap.bank_loaded();
    if fresh_return && !slot.bank_return_latched {
        slot.bank_returns = slot.bank_returns.saturating_add(1);
        if slot.bank_returns == 1 {
            slot.tick_first_bank_return.get_or_insert(snap.tick());
        }
        if slot.bank_returns == 2 {
            slot.tick_second_bank_return.get_or_insert(snap.tick());
        }
        slot.bank_return_latched = true;
    }
    if !at_bank {
        slot.bank_return_latched = false;
    }
    let safely_banked_now = slot.bank_returns >= 2 && at_bank && snap.bank_component_id() < 0;
    if safely_banked_now {
        slot.tick_safely_banked.get_or_insert(snap.tick());
    }
    slot.safely_banked |= safely_banked_now;
}

/// Safe-finish oracle: only snapshots observed after the finish
/// began count, and the closed test is the current bank state
/// (`Proof::BankClosed`: no bank component and no loaded bank;
/// `observe` already required in-game, scene 2). The latest
/// post-finish observation decides: an open bank revokes this
/// slot's credit until a later snapshot shows it closed. A
/// reopen is not latched, because one bank interaction the
/// stopped script had already sent can still land after the
/// stop; the finish's own close sends close it again, and only
/// the fresh closed observation after that counts. A script
/// that kept cycling its bank would keep revoking credit.
pub(super) fn kq_observe_finish(
    fleet: &mut KqFleetWitness,
    slot_index: usize,
    snap: &GameSnapshot,
) {
    if fleet.finish_started {
        let slot = &mut fleet.slots[slot_index];
        slot.finish_observed = true;
        slot.finish_closed = snap.bank_component_id() < 0 && !snap.bank_loaded();
    }
}
