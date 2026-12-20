//! Revision-377 actor helpers: appearance binding, animation, spot
//! animation, hit marks, and actor reference resolution.
use super::*;
use crate::client::packet_377::{
    player_info_377::PlayerAppearance377, rebuild_377::MapRegionTileTemplate377,
};
use crate::core::build::RegionChunk;
use crate::dash3d::client_player::recol1d;

/// Resolve an actor reference to a slot index. `OldVisible` is
/// unreachable because references are resolved before list compaction.
pub(super) fn resolve_actor_377(actor: ActorReference377) -> usize {
    match actor {
        ActorReference377::LocalPlayer => LOCAL_PLAYER_INDEX as usize,
        ActorReference377::New(slot) => slot as usize,
        ActorReference377::OldVisible(_) => unreachable!("resolved before visible-list compaction"),
    }
}

/// Decode a 377 text byte array into a `String`.
pub(super) fn text_377(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

/// Bind an NPC to a cache definition, copying the static anim/size fields.
pub(super) fn bind_npc_377(npc: &mut ClientNpc, id: usize, cache: &Cache) {
    let kind = cache.npc(id);
    npc.r#type = Some(id);
    npc.size = kind.size;
    npc.turnspeed = kind.turnspeed;
    npc.walkanim = kind.walkanim;
    npc.walkanim_b = kind.walkanim_b;
    npc.walkanim_l = kind.walkanim_l;
    npc.walkanim_r = kind.walkanim_r;
    npc.readyanim = kind.readyanim;
}

/// Apply a decoded 377 appearance to a player. Java 377 keeps independent
/// signed PK/prayer indexes, not a legacy bitset. The appearance cursor
/// reads g1b; `ObjType.team` is decoded with g1.
pub(super) fn apply_appearance_377(
    player: &mut ClientPlayer,
    appearance: &PlayerAppearance377<'_>,
    cache: &Cache,
) {
    player.gender = appearance.gender;
    player.headicons = 0;
    player.pk_icon_377 = appearance.head_icon as i8;
    player.prayer_icon_377 = appearance.skull_icon as i8;
    player.team = 0;
    apply_equipment_team(player, appearance, cache);
    apply_equipment_slots(player, appearance);
    player.transmog = appearance.npc_transform.map(|id| id as usize);
    apply_body_colours(player, appearance);
    apply_appearance_sequences(player, appearance);
    player.name = Some(JString::to_screen_name(&JString::to_raw_username(
        appearance.username_base37,
    )));
    player.combat_level = appearance.combat_level;
    player.skill_level = appearance.skill_level;
    player.ready = true;
    player.base_id = compute_appearance_base_id(player);
}

/// Copy the last non-zero equipment team into the player.
fn apply_equipment_team(
    player: &mut ClientPlayer,
    appearance: &PlayerAppearance377<'_>,
    cache: &Cache,
) {
    for item in appearance.equipment.iter().flatten().copied() {
        let Some(item_id) = item
            .checked_sub(512)
            .and_then(|item_id| usize::try_from(item_id).ok())
        else {
            continue;
        };
        if let Some(obj) = cache.objs.get(item_id) {
            if obj.team != 0 {
                player.team = obj.team as u8;
            }
        }
    }
}

/// Copy equipment item ids into the fixed appearance slots.
fn apply_equipment_slots(player: &mut ClientPlayer, appearance: &PlayerAppearance377<'_>) {
    for (slot, value) in player.appearance.iter_mut().zip(appearance.equipment) {
        if let Some(value) = value {
            *slot = value as u16;
        }
    }
}

/// Apply body colours, rejecting values outside the recol1d palette.
fn apply_body_colours(player: &mut ClientPlayer, appearance: &PlayerAppearance377<'_>) {
    for (i, &colour) in appearance.body_colours.iter().enumerate() {
        player.colour[i] = if colour >= 0 && (colour as usize) < recol1d()[i].len() {
            colour as u16
        } else {
            0
        };
    }
}

/// Apply the seven appearance sequence slots.
fn apply_appearance_sequences(player: &mut ClientPlayer, appearance: &PlayerAppearance377<'_>) {
    [
        player.readyanim,
        player.turnanim,
        player.walkanim,
        player.walkanim_b,
        player.walkanim_r,
        player.walkanim_l,
        player.runanim,
    ] = appearance.sequences.map(|id| id.unwrap_or(-1));
}

/// Compute the appearance base-id hash from slots, colours, and gender.
/// Java uses signed 64-bit wrapping arithmetic with slot reordering.
fn compute_appearance_base_id(player: &ClientPlayer) -> i64 {
    let mut base = 0i64;
    for slot in 0..12 {
        let part = player.appearance[match slot {
            5 => 9,
            9 => 5,
            _ => slot,
        }];
        base = base.wrapping_shl(4);
        if part >= 256 {
            base = base.wrapping_add(part as i64 - 256);
        }
    }
    if player.appearance[0] >= 256 {
        base = base.wrapping_add((player.appearance[0] as i64 - 256) >> 4);
    }
    if player.appearance[1] >= 256 {
        base = base.wrapping_add((player.appearance[1] as i64 - 256) >> 8);
    }
    for colour in player.colour {
        base = base.wrapping_shl(3).wrapping_add(colour as i64);
    }
    base.wrapping_shl(1).wrapping_add(player.gender as i64)
}

/// Apply an animation to an entity, respecting duplicate behaviour and
/// priority from the sequence cache.
pub(super) fn animate_377(
    entity: &mut crate::dash3d::client_entity::ClientEntity,
    id: i32,
    delay: i32,
    cache: &Cache,
) {
    if entity.primary_anim == id && id != -1 {
        match cache.seq(id as usize).duplicatebehaviour {
            1 => {
                entity.primary_anim_frame = 0;
                entity.primary_anim_cycle = 0;
                entity.primary_anim_delay = delay;
                entity.primary_anim_loop = 0;
            }
            2 => entity.primary_anim_loop = 0,
            _ => {}
        }
    } else if id == -1
        || entity.primary_anim == -1
        || cache.seq(id as usize).priority >= cache.seq(entity.primary_anim as usize).priority
    {
        entity.primary_anim = id;
        entity.primary_anim_frame = 0;
        entity.primary_anim_cycle = 0;
        entity.primary_anim_delay = delay;
        entity.primary_anim_loop = 0;
        entity.preanim_route_length = entity.route_length;
    }
}

/// Apply a spot animation to an entity.
pub(super) fn spot_377(
    entity: &mut crate::dash3d::client_entity::ClientEntity,
    id: i32,
    height: i32,
    delay: i32,
    cycle: i32,
) {
    entity.spotanim_id = id;
    entity.spotanim_height = height;
    entity.spotanim_last_cycle = cycle + delay;
    entity.spotanim_frame = if delay > 0 { -1 } else { 0 };
    entity.spotanim_cycle = 0;
}

/// Apply a hit mark to an entity and update its combat/health state.
pub(super) fn hit_377(
    entity: &mut crate::dash3d::client_entity::ClientEntity,
    amount: i32,
    kind: i32,
    health: i32,
    max: i32,
    cycle: i32,
) {
    entity.add_hitmark(cycle, kind, amount);
    entity.combat_cycle = cycle + 300;
    entity.health = health;
    entity.total_health = max;
}

/// The chunk copy one instance template tile describes, landing on the
/// given build-area destination tile.
pub(super) fn region_chunk_377(
    tile: &MapRegionTileTemplate377,
    destination_x: i32,
    destination_z: i32,
) -> RegionChunk {
    RegionChunk {
        level: tile.plane,
        destination_x,
        destination_z,
        source_level: tile.source_level,
        source_x: (tile.source_zone_x & 7) * 8,
        source_z: (tile.source_zone_z & 7) * 8,
        rotation: tile.rotation,
    }
}
