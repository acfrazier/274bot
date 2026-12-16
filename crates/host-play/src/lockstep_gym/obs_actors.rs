//! Nearby players (`4 × 16`), nearby NPCs (`6 × 12`), projectiles (`4 × 6`), and local `15 × 15`
//! collision-grid encoders for [`super::Obs2196`].

use api::game_data::NpcAttackKind;
use api::snapshot::{
    ActorKind, ActorTargetView, GameSnapshot, NpcView, PlayerView, ProjectileView, WorldTile,
};
use client_adapter::dash3d::client_entity::ClientEntity;
use client_adapter::Client;
use script::combat::tables::StyleMask;
use script::combat::CombatTables;

use super::action::player_attackable_with_friendly;
use super::action_items::{
    cheb_dist, npc_is_attackable, select_top_refs, sorted_nearby_npcs_for_target,
    sorted_nearby_players_with_friendly,
};
use super::obs::ObsEncodeInput;

const UNLOADED_COLLISION_FLAG: i32 = 0x0100_0000;

/// Encode `obs_f32[108..172]` (`4 × 16` nearest remote players).
pub(crate) fn encode_nearby_players(out: &mut [f32], input: ObsEncodeInput<'_>) {
    let here = ego_tile(input.snapshot);
    let self_idx = input.snapshot.local_player().map(|lp| lp.player.index);
    let my_lvl = input
        .snapshot
        .local_player()
        .map_or(3, |lp| lp.player.combat_level);
    let players = sorted_nearby_players_with_friendly(input.snapshot, input.friendly);

    for (rank, p) in players.iter().enumerate() {
        let base = rank * 16;
        encode_one_player(&mut out[base..base + 16], p, here, self_idx, my_lvl, input);
    }
}

fn encode_one_player(
    row: &mut [f32],
    p: &PlayerView,
    here: WorldTile,
    self_idx: Option<usize>,
    my_lvl: i32,
    input: ObsEncodeInput<'_>,
) {
    let dx = (p.network.x - here.x).clamp(-15, 15) as f32 / 15.0;
    let dz = (p.network.z - here.z).clamp(-15, 15) as f32 / 15.0;
    let dist = cheb_dist(here, p.network).clamp(0, 15) as f32 / 15.0;
    let hp_ratio = actor_hp_ratio(p.actor.health, p.actor.total_health);
    let targeting_me = self_idx.is_some_and(|me| {
        p.actor.target
            == Some(ActorTargetView {
                kind: ActorKind::Player,
                index: me,
            })
    });
    let attackable =
        player_attackable_with_friendly(input.snapshot, p, input.wilderness_level, input.friendly);
    let (body_tier_norm, fresh_splat) =
        remote_player_client_facts(input.client, input.tables, p.index);

    row[0] = 1.0;
    row[1] = dx;
    row[2] = dz;
    row[3] = dist;
    row[4] = hp_ratio;
    row[5] = f32::from(u8::from(p.actor.in_combat));
    row[6] = f32::from(u8::from(targeting_me));
    row[7] = f32::from(u8::from(attackable));
    row[8] = ((p.combat_level - my_lvl) as f32 / 56.0).clamp(-2.5, 2.5);
    row[9] = f32::from(u8::from((p.headicons & 1) != 0));
    row[10] = f32::from(u8::from((p.headicons & (1 << 3)) != 0));
    row[11] = f32::from(u8::from((p.headicons & (1 << 4)) != 0));
    row[12] = f32::from(u8::from((p.headicons & (1 << 5)) != 0));
    row[13] = weapon_style_scalar(input.tables, p.weapon);
    row[14] = body_tier_norm;
    row[15] = (fresh_splat as f32 / 99.0).clamp(0.0, 1.5);
}

fn remote_player_client_facts(
    client: &Client,
    tables: &CombatTables,
    player_index: usize,
) -> (f32, i32) {
    let Some(cp) = client.players.get(player_index).and_then(|s| s.as_ref()) else {
        return (0.0, 0);
    };
    let body_obj = decode_appearance_obj(&cp.appearance, 4);
    let body_def = body_obj
        .and_then(|id| tables.selected().item_combat_bonus(id))
        .map_or(0.0, |b| {
            let avg_def = (i32::from(b.slashdefence) + i32::from(b.rangedefence)) / 2;
            (avg_def.max(0) as f32 / 100.0).clamp(0.0, 1.5)
        });
    let splat = entity_fresh_splat(&cp.entity, client.loop_cycle);
    (body_def, splat)
}

fn decode_appearance_obj(appearance: &[u16; 12], slot: usize) -> Option<i32> {
    let encoded = i32::from(*appearance.get(slot)?);
    (encoded >= 0x200).then_some(encoded - 0x200)
}

fn weapon_style_scalar(tables: &CombatTables, weapon: Option<i32>) -> f32 {
    let Some(obj_id) = weapon else {
        return 1.0 / 3.0;
    };
    let Some(ws) = tables.weapon_style(obj_id) else {
        return 1.0 / 3.0;
    };
    if ws.style & StyleMask::MAGIC.bits() != 0 {
        1.0
    } else if ws.style & StyleMask::RANGED.bits() != 0 {
        2.0 / 3.0
    } else {
        1.0 / 3.0
    }
}

/// Encode `obs_f32[172..244]` (`6 × 12` threat-sorted nearby NPCs).
pub(crate) fn encode_nearby_npcs(
    out: &mut [f32],
    input: ObsEncodeInput<'_>,
    target_npc_id: Option<i32>,
) {
    let here = ego_tile(input.snapshot);
    let self_idx = input.snapshot.local_player().map(|lp| lp.player.index);
    let npcs = sorted_nearby_npcs_for_target(input.snapshot, input.tables, target_npc_id);

    for (rank, npc) in npcs.iter().enumerate() {
        let base = rank * 12;
        encode_one_npc(&mut out[base..base + 12], npc, here, self_idx, input);
    }
}

fn encode_one_npc(
    row: &mut [f32],
    npc: &NpcView,
    here: WorldTile,
    self_idx: Option<usize>,
    input: ObsEncodeInput<'_>,
) {
    let dx = (npc.network.x - here.x).clamp(-15, 15) as f32 / 15.0;
    let dz = (npc.network.z - here.z).clamp(-15, 15) as f32 / 15.0;
    let dist = cheb_dist(here, npc.network).clamp(0, 15) as f32 / 15.0;
    let targeting_me = self_idx.is_some_and(|me| {
        npc.target
            == Some(ActorTargetView {
                kind: ActorKind::Player,
                index: me,
            })
    });
    let (style_melee, style_rng_mag, max_hit_norm) =
        npc_style_and_threat(npc, input.client, input.tables);
    let splat = input
        .client
        .npc
        .get(npc.index)
        .and_then(|s| s.as_ref())
        .map_or(0, |cn| {
            entity_fresh_splat(&cn.entity, input.client.loop_cycle)
        });
    let splat_or_max = if splat > 0 {
        (splat as f32 / 99.0).clamp(0.0, 1.5)
    } else {
        max_hit_norm
    };

    row[0] = 1.0;
    row[1] = dx;
    row[2] = dz;
    row[3] = dist;
    row[4] = (npc.size.clamp(1, 5) as f32) / 5.0;
    row[5] = actor_hp_ratio(npc.health, npc.total_health);
    row[6] = f32::from(u8::from(npc.in_combat));
    row[7] = f32::from(u8::from(targeting_me));
    row[8] = f32::from(u8::from(npc_is_attackable(npc, input.tables)));
    row[9] = style_melee;
    row[10] = style_rng_mag;
    row[11] = splat_or_max;
}

fn npc_style_and_threat(npc: &NpcView, client: &Client, tables: &CombatTables) -> (f32, f32, f32) {
    let Some(npc_type) = npc.r#type else {
        return (1.0, 0.0, 0.0);
    };
    let headicon = npc_headicon(npc_type, client, tables);
    let Ok(npc_id) = i32::try_from(npc_type) else {
        return (1.0, 0.0, 0.0);
    };
    let Some(fact) = tables.npc(npc_id) else {
        let (melee, rng_mag) = headicon_style_pair(headicon).unwrap_or((1.0, 0.0));
        return (melee, rng_mag, 0.0);
    };
    let (melee, rng_mag) = headicon_style_pair(headicon).unwrap_or(match fact.attack_kind {
        None => (1.0, 0.0),
        Some(NpcAttackKind::Ranged | NpcAttackKind::Magic) => (0.0, 1.0),
        Some(NpcAttackKind::Mixed) => (1.0, 1.0),
    });
    let approx_max = fact
        .forced_max_hit
        .unwrap_or_else(|| (fact.strength.unwrap_or(fact.attack).max(1) + 5) / 6);
    let max_norm = (approx_max.max(0) as f32 / 40.0).clamp(0.0, 1.5);
    (melee, rng_mag, max_norm)
}

fn npc_headicon(npc_type: usize, client: &Client, tables: &CombatTables) -> Option<i32> {
    if let Ok(id) = i32::try_from(npc_type) {
        if let Some(icon) = tables.npc(id).and_then(|f| f.headicon) {
            return Some(icon);
        }
    }
    client
        .cache
        .npcs
        .get(npc_type)
        .and_then(|nt| (nt.headicon >= 0).then_some(nt.headicon))
}

fn headicon_style_pair(headicon: Option<i32>) -> Option<(f32, f32)> {
    // CONTENT: `headicon.constant:4-6` & `kalphite.npc:202,246` (`3` = Protect from Melee on
    // `kalphite_flyingqueen` 1160; `4`/`5` = Protect from Missiles/Magic; `8` = Protect from
    // Missiles + Magic on `kalphite_queen` 1158).
    match headicon? {
        3 => Some((-1.0, 1.0)),
        4 | 5 => Some((1.0, -0.5)),
        8 => Some((1.0, -1.0)),
        _ => None,
    }
}

/// Encode `obs_f32[244..268]` (`4 × 6` incoming-first projectiles).
pub(crate) fn encode_projectiles(
    out: &mut [f32],
    snapshot: &GameSnapshot,
    client: &Client,
    tables: &CombatTables,
) {
    let here = ego_tile(snapshot);
    let self_target = snapshot.local_player().map(|lp| ActorTargetView {
        kind: ActorKind::Player,
        index: lp.player.index,
    });
    let loop_cycle = snapshot
        .hitmarks()
        .map_or(client.loop_cycle, |hm| hm.loop_cycle);

    let projs: super::top_refs::TopRefs<'_, ProjectileView, 4> = select_top_refs(
        snapshot
            .projectiles()
            .iter()
            .filter(|p| p.level == here.level),
        |p| {
            let incoming = self_target.is_some() && p.target == self_target;
            (!incoming, p.t2, p.spotanim)
        },
    );

    for (rank, proj) in projs.iter().enumerate() {
        let base = rank * 6;
        let (is_rng, is_mag) = projectile_style_flags(tables, proj.spotanim);
        out[base] = 1.0;
        out[base + 1] = ((proj.src.x - here.x).clamp(-15, 15) as f32) / 15.0;
        out[base + 2] = ((proj.src.z - here.z).clamp(-15, 15) as f32) / 15.0;
        out[base + 3] = (((proj.t2 - loop_cycle) as f32) / 150.0).clamp(0.0, 1.0);
        out[base + 4] = is_rng;
        out[base + 5] = is_mag;
    }
}

fn projectile_style_flags(tables: &CombatTables, spotanim: i32) -> (f32, f32) {
    let Some(style) = tables.style_spotanim(spotanim) else {
        return (0.0, 0.0);
    };
    let is_rng = f32::from(u8::from(style.style.contains(StyleMask::RANGED)));
    let is_mag = f32::from(u8::from(style.style.contains(StyleMask::MAGIC)));
    (is_rng, is_mag)
}

/// Encode `obs_i32[56..281]` (`15 × 15` raw `CollisionFlag` bitmask for `dz, dx in -7..=7`).
pub(crate) fn encode_local_collision_grid(out: &mut [i32], snapshot: &GameSnapshot) {
    let scene = snapshot.scene();
    let Some((px, pz, level)) = snapshot.tile() else {
        out.fill(UNLOADED_COLLISION_FLAG);
        return;
    };
    if !scene.available || scene.level != level || scene.width <= 0 || scene.height <= 0 {
        out.fill(UNLOADED_COLLISION_FLAG);
        return;
    }
    let width = scene.width as usize;
    for (row_idx, dz) in (-7..=7).enumerate() {
        for (col_idx, dx) in (-7..=7).enumerate() {
            let lx = (px + dx) - scene.base_x;
            let lz = (pz + dz) - scene.base_z;
            let cell = row_idx * 15 + col_idx;
            if lx < 0 || lz < 0 || lx >= scene.width || lz >= scene.height {
                out[cell] = UNLOADED_COLLISION_FLAG;
            } else {
                let flat = (lx as usize) * width + (lz as usize);
                out[cell] = scene
                    .collision_flags
                    .get(flat)
                    .copied()
                    .unwrap_or(UNLOADED_COLLISION_FLAG);
            }
        }
    }
}

fn ego_tile(snapshot: &GameSnapshot) -> WorldTile {
    snapshot
        .tile()
        .map_or(WorldTile::new(0, 0, 0), |(x, z, l)| WorldTile::new(x, z, l))
}

fn actor_hp_ratio(health: i32, total_health: i32) -> f32 {
    if total_health > 0 {
        (health.max(0) as f32 / total_health as f32).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

fn entity_fresh_splat(entity: &ClientEntity, loop_cycle: i32) -> i32 {
    let mut sum = 0;
    for idx in 0..4 {
        if entity.damage_values[idx] > 0 && entity.damage_cycles[idx] > loop_cycle {
            sum += entity.damage_values[idx];
        }
    }
    sum
}
