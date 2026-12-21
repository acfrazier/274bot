use api::snapshot::GameSnapshot;

use super::action::SlotCooldowns;

// CONTENT: `spotanim.pack:180-182` & `magic_combat_spells.dbrow:317-355`:
// `bind_impact = 181` (8 ticks), `snare_impact = 180` (16 ticks), `entangle_impact = 179` (24 ticks).
pub(super) const fn freeze_ticks_for_spotanim(spotanim: i32) -> Option<u16> {
    match spotanim {
        181 => Some(8),
        180 => Some(16),
        179 => Some(24),
        _ => None,
    }
}

pub(super) fn observe_freeze_timers(cd: &mut SlotCooldowns, snapshot: &GameSnapshot) {
    if let Some(local) = snapshot.local_player() {
        let actor = &local.player.actor;
        if actor.spot_animation_stamp != cd.last_self_spot_stamp {
            if let Some(ticks) = freeze_ticks_for_spotanim(actor.spot_animation) {
                cd.last_self_spot_stamp = actor.spot_animation_stamp;
                cd.self_frozen_until = cd.episode_tick.wrapping_add(ticks);
            }
        }
    }
    for p in snapshot.players() {
        if let Some(ticks) = freeze_ticks_for_spotanim(p.actor.spot_animation) {
            record_actor_freeze(
                &mut cd.player_freezes,
                cd.episode_tick,
                p.index,
                p.actor.spot_animation_stamp,
                ticks,
            );
        }
    }
    for n in snapshot.npcs() {
        if let Some(ticks) = freeze_ticks_for_spotanim(n.spot_animation) {
            record_actor_freeze(
                &mut cd.npc_freezes,
                cd.episode_tick,
                n.index,
                n.spot_animation_stamp,
                ticks,
            );
        }
    }
}

pub(super) fn actor_frozen_rem(
    slots: &[(usize, i32, u16); 8],
    now: u16,
    actor_index: usize,
) -> u16 {
    for &(idx, stamp, deadline) in slots {
        if idx == actor_index && stamp != 0 {
            return rem_until_freeze(now, deadline);
        }
    }
    0
}

fn record_actor_freeze(
    slots: &mut [(usize, i32, u16); 8],
    now: u16,
    actor_index: usize,
    stamp: i32,
    ticks: u16,
) {
    for entry in slots.iter_mut() {
        if entry.0 == actor_index && entry.1 != 0 {
            if entry.1 != stamp {
                entry.1 = stamp;
                entry.2 = now.wrapping_add(ticks);
            }
            return;
        }
    }
    let slot = pick_freeze_slot(slots, now);
    slots[slot] = (actor_index, stamp, now.wrapping_add(ticks));
}

fn pick_freeze_slot(slots: &[(usize, i32, u16); 8], now: u16) -> usize {
    let mut best_idx = 0usize;
    let mut best_rem = u16::MAX;
    for (idx, &(_, stamp, deadline)) in slots.iter().enumerate() {
        if stamp == 0 {
            return idx;
        }
        let rem = rem_until_freeze(now, deadline);
        if rem == 0 {
            return idx;
        }
        if rem < best_rem {
            best_rem = rem;
            best_idx = idx;
        }
    }
    best_idx
}

fn rem_until_freeze(now: u16, deadline: u16) -> u16 {
    let delta = deadline.wrapping_sub(now);
    if deadline == 0 || delta == 0 || delta > u16::MAX / 2 {
        0
    } else {
        delta.min(24)
    }
}
