//! Per-slot combat telemetry and deduplicated `arena_npcs` snapshot extraction for
//! `examples/lockstep_gym_server.rs`.

use std::collections::BTreeMap;

use api::snapshot::{ActorKind, GameSnapshot, NpcView, WorldTile};
use api::spell_requirements::RIGHT_HAND_SLOT;
use host::lockstep_gym::{
    ActionDispatchReport, ArenaNpcInfo, LockstepGymEnv, LockstepSlot, SlotObservation,
};
use script::combat::CombatTables;
use serde_json::{json, Value};

#[derive(Clone, Copy)]
pub struct TrackedNpcState {
    pub type_id: i32,
    pub awaiting_post_morph_hit: bool,
}

struct ObservedArenaNpc<'a> {
    npc: &'a NpcView,
    fresh_hitmark: bool,
}

pub fn collect_arena_npcs(
    env: &LockstepGymEnv,
    tracker: &mut BTreeMap<usize, TrackedNpcState>,
    reset_rpc: Option<&[ArenaNpcInfo]>,
) -> Vec<Value> {
    if reset_rpc.is_some() {
        tracker.clear();
    }
    let level = active_arena_level(env.slots());
    let seen = gather_deduped_npcs(env.slots(), level);
    let tables = env.tables();
    seen.into_values()
        .map(|obs| encode_arena_npc_json(&obs, tables, tracker, reset_rpc))
        .collect()
}

fn active_arena_level(slots: &[LockstepSlot]) -> i32 {
    for slot in slots {
        if !slot.logged_out {
            if let Some((_, _, level)) = slot.snapshot.tile() {
                return level;
            }
        }
    }
    0
}

fn gather_deduped_npcs(
    slots: &[LockstepSlot],
    arena_level: i32,
) -> BTreeMap<usize, ObservedArenaNpc<'_>> {
    let mut map: BTreeMap<usize, ObservedArenaNpc<'_>> = BTreeMap::new();
    for slot in slots.iter().filter(|s| !s.logged_out) {
        let loop_cycle = slot.client.loop_cycle();
        for npc in slot
            .snapshot
            .npcs()
            .iter()
            .filter(|n| n.network.level == arena_level)
        {
            let fresh = client_npc_has_fresh_hitmark(&slot.client, npc.index, loop_cycle);
            map.entry(npc.index)
                .and_modify(|entry| merge_observed_npc(entry, npc, fresh))
                .or_insert(ObservedArenaNpc {
                    npc,
                    fresh_hitmark: fresh,
                });
        }
    }
    map
}

fn merge_observed_npc<'a>(entry: &mut ObservedArenaNpc<'a>, candidate: &'a NpcView, fresh: bool) {
    entry.fresh_hitmark |= fresh;
    if entry.npc.total_health <= 0 && candidate.total_health > 0 {
        entry.npc = candidate;
    }
}

fn client_npc_has_fresh_hitmark(
    client: &client_adapter::Client,
    npc_index: usize,
    loop_cycle: i32,
) -> bool {
    let Some(cn) = client.npc(npc_index) else {
        return false;
    };
    // CLIENT: `vendor/fr-client-rust` `client_entity.rs:437` stamps fresh hitmarks at
    // `loop_cycle + 70` (`30` cycles/tick), so prior-tick splats are `<= loop_cycle + 40`.
    cn.entity
        .damage_cycles
        .iter()
        .any(|&c| c >= loop_cycle + 70)
}

fn encode_arena_npc_json(
    obs: &ObservedArenaNpc<'_>,
    tables: &CombatTables,
    tracker: &mut BTreeMap<usize, TrackedNpcState>,
    reset_rpc: Option<&[ArenaNpcInfo]>,
) -> Value {
    let npc = obs.npc;
    let type_id = npc.r#type.and_then(|t| i32::try_from(t).ok()).unwrap_or(-1);
    let table_hp = if type_id >= 0 {
        tables.npc(type_id).map_or(0, |f| f.hitpoints)
    } else {
        0
    };
    let (hp, max_hp, next_state) = resolve_npc_hp(
        obs,
        type_id,
        table_hp,
        tracker.get(&npc.index).copied(),
        reset_rpc,
    );
    tracker.insert(npc.index, next_state);
    json!({
        "index": npc.index,
        "type_id": type_id,
        "x": npc.network.x,
        "z": npc.network.z,
        "level": npc.network.level,
        "hp": hp,
        "max_hp": max_hp,
        "in_combat": npc.in_combat,
        "size": npc.size,
    })
}

fn resolve_npc_hp(
    obs: &ObservedArenaNpc<'_>,
    type_id: i32,
    table_hp: i32,
    prev: Option<TrackedNpcState>,
    reset_rpc: Option<&[ArenaNpcInfo]>,
) -> (i32, i32, TrackedNpcState) {
    let npc = obs.npc;
    if let Some(rpc_npcs) = reset_rpc {
        let rpc_hp = rpc_npcs
            .iter()
            .find(|r| r.nid == npc.index as i32)
            .map(|r| r.hp);
        let max_hp = table_hp.max(npc.total_health).max(rpc_hp.unwrap_or(0));
        let hp = rpc_hp.unwrap_or(if npc.total_health > 0 {
            npc.health
        } else {
            max_hp
        });
        return (
            hp,
            max_hp,
            TrackedNpcState {
                type_id,
                awaiting_post_morph_hit: false,
            },
        );
    }
    let max_hp = if npc.total_health > 0 {
        npc.total_health.max(table_hp)
    } else {
        table_hp
    };
    // CONTENT: `kalphite_queen.rs2:50-53` morphs `1158 -> 1160` via `npc_changetype_keepall` +
    // `npc_statheal(hitpoints, 0, 100)` without emitting `Mask::Hit`, leaving `entity.health == 0`
    // on `vendor/fr-client-rust` until the first post-morph hitmark arrives.
    let awaiting = match prev {
        Some(p) if p.type_id != type_id => !obs.fresh_hitmark && npc.health <= 0,
        Some(p) if p.awaiting_post_morph_hit => {
            !obs.fresh_hitmark && npc.health <= 0 && npc.total_health > 0
        }
        _ => false,
    };
    let hp = if npc.total_health <= 0 || awaiting {
        max_hp
    } else {
        npc.health.max(0)
    };
    (
        hp,
        max_hp,
        TrackedNpcState {
            type_id,
            awaiting_post_morph_hit: awaiting,
        },
    )
}

pub fn slot_info_json(
    slot: &SlotObservation,
    live_slot: &LockstepSlot,
    died: bool,
    rep: Option<&ActionDispatchReport>,
) -> Value {
    let f = slot.obs.f32_slice();
    let pray_eff = if slot.logged_out {
        0
    } else {
        snapshot_pray_eff(&live_slot.snapshot)
    };
    let weapon_id = (!slot.logged_out)
        .then(|| worn_right_hand(&live_slot.snapshot))
        .flatten();
    let overhead = overhead_label(f);
    let (player_index, target_player_index) = slot_player_target_indices(slot, live_slot);
    let multi_combat = !slot.logged_out && live_slot.snapshot.world().multi_combat;
    let ranked_players = if slot.logged_out {
        Vec::new()
    } else {
        ranked_players_json(slot, live_slot)
    };
    json!({
        "username": live_slot.username,
        "server_slot": slot.server_slot,
        "player_index": player_index,
        "target_player_index": target_player_index,
        "multi_combat": multi_combat,
        "ranked_players": ranked_players,
        "hp_eff": slot.hp_eff,
        "max_hp": ((f[1] * 99.0).round() as i32).max(1),
        "pray_eff": pray_eff,
        "prayer_eff": pray_eff,
        "died": died,
        "weapon_id": weapon_id,
        "overhead": overhead,
        "sa_energy": (f[12] * 1000.0).round() as i32,
        "sa_armed": f[13] > 0.5,
        "prot_melee": f[20] > 0.5,
        "prot_missiles": f[21] > 0.5,
        "prot_magic": f[22] > 0.5,
        "attack_rem": (f[26] * 8.0).round() as i32,
        "eat_rem": (f[27] * 3.0).round() as i32,
        "logout_lock_rem": (f[30] * 16.0).round() as i32,
        "tile": slot.tile.map(|t| [t.x, t.z, t.level]),
        "wilderness_level": slot.wilderness_level,
        "logged_out": slot.logged_out,
        "user_events_emitted": rep.map_or(0, |r| r.user_events_emitted),
        "pray_sent": rep.is_some_and(|r| r.pray_sent),
        "consume_sent": rep.map_or(0, |r| r.consume_sent),
        "switch_sent": rep.map_or(0, |r| r.switch_sent),
        "terminal_op_sent": rep.is_some_and(|r| r.terminal_op_sent),
    })
}

fn snapshot_pray_eff(snapshot: &GameSnapshot) -> i32 {
    snapshot
        .stats()
        .iter()
        .find(|s| s.index == 5)
        .map_or(0, |s| s.effective)
}

fn worn_right_hand(snapshot: &GameSnapshot) -> Option<i32> {
    snapshot
        .equipment()
        .iter()
        .find(|it| it.slot == RIGHT_HAND_SLOT && it.def.id >= 0)
        .map(|it| it.def.id)
        .or_else(|| snapshot.local_player()?.player.weapon)
}

fn overhead_label(f: &[f32]) -> &'static str {
    if f[20] > 0.5 {
        "melee"
    } else if f[21] > 0.5 {
        "missiles"
    } else if f[22] > 0.5 {
        "magic"
    } else {
        "none"
    }
}

fn slot_player_target_indices(
    slot: &SlotObservation,
    live_slot: &LockstepSlot,
) -> (Option<usize>, Option<usize>) {
    if slot.logged_out {
        return (None, None);
    }
    let Some(lp) = live_slot.snapshot.local_player() else {
        return (None, None);
    };
    let target = lp
        .player
        .actor
        .target
        .and_then(|t| (t.kind == ActorKind::Player).then_some(t.index));
    (Some(lp.player.index), target)
}

fn is_friendly_player(
    friendly: Option<&host::FriendlySet>,
    player: &api::snapshot::PlayerView,
) -> bool {
    friendly.is_some_and(|set| set.contains_player(player))
}

fn ranked_players_json(slot: &SlotObservation, live_slot: &LockstepSlot) -> Vec<Value> {
    let here = live_slot
        .snapshot
        .tile()
        .map_or(WorldTile::new(0, 0, 0), |(x, z, l)| WorldTile::new(x, z, l));
    let friendly = live_slot.friendly.as_ref();
    let mut rows: Vec<_> = live_slot
        .snapshot
        .players()
        .iter()
        .filter(|p| p.network.level == here.level)
        .map(|p| {
            let is_friendly = is_friendly_player(friendly, p);
            let dist = (here.x - p.network.x)
                .abs()
                .max((here.z - p.network.z).abs());
            ((is_friendly, dist, p.index), p, is_friendly, dist)
        })
        .collect();
    rows.sort_by_key(|r| r.0);
    rows.into_iter()
        .take(4)
        .enumerate()
        .map(|(rank, (_, p, is_friendly, dist))| {
            json!({
                "rank": rank,
                "index": p.index,
                "name": p.actor.name,
                "friendly": is_friendly,
                "attackable": slot.action_mask[36 + rank],
                "dist": dist,
                "hp": p.actor.health,
                "total_hp": p.actor.total_health,
            })
        })
        .collect()
}
