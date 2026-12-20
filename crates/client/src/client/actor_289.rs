//! Internal R289 actor transaction. Source: pinned client.java methods
//! 139/212/185/172/153/128 and 187/226/124/222 (see cleanup-d-report).
//! Decode borrows Client immutably; apply never reads a packet. Only wire
//! operations/appearance values are staged, never actors, worlds or models.
use super::{
    copy_indexed_i32, ensure_slot, set_indexed_i32, set_slot, Client, ClientNpc, ClientPlayer,
    R289Publication, LOCAL_PLAYER_INDEX, MAX_NPC_COUNT, MAX_PLAYER_COUNT, REMOVAL_CAPACITY,
};
use crate::config::Cache;
use crate::dash3d::client_entity::ClientEntity;
use crate::dash3d::client_player::recol1d;
use crate::io::Packet;
use crate::util::JString;
use crate::wordfilter::WordFilter;

mod actor_289_decode;

pub(super) struct ActorFrame {
    npc: bool,
    plane: Option<i32>,
    retained: Vec<i32>,
    removed: Vec<i32>,
    movements: Vec<(usize, Movement)>,
    masks: Vec<(usize, Vec<Mask>)>,
}

enum Movement {
    Step {
        run: bool,
        first: i32,
        second: Option<i32>,
    },
    Teleport {
        x: i32,
        z: i32,
        jump: bool,
    },
    New {
        dx: i32,
        dz: i32,
        jump: bool,
        npc_type: Option<usize>,
        appearance: Option<Appearance>,
    },
}

enum Mask {
    Appearance(Appearance),
    Anim(i32, i32),
    Face(i32),
    Say(String),
    Hit {
        damage: i32,
        kind: i32,
        health: i32,
        max: i32,
    },
    Square(i32, i32),
    Chat {
        colour_effect: i32,
        staff: i32,
        text: String,
    },
    Spot(i32, i32),
    Exact {
        x0: i32,
        z0: i32,
        x1: i32,
        z1: i32,
        end: i32,
        start: i32,
        facing: i32,
    },
    Type(usize),
}

struct Appearance {
    raw: Vec<u8>,
    gender: i32,
    icons: i32,
    parts: Vec<u16>,
    transmog: Option<usize>,
    colours: [u16; 5],
    anims: [i32; 7],
    name: String,
    combat: i32,
    skill: i32,
}

fn optional_id(id: i32) -> i32 {
    if id == 65535 {
        -1
    } else {
        id
    }
}

/// gbit's legacy backing-allocation behavior stays untouched for R274.
fn bit(p: &mut Packet, width: usize) -> i32 {
    assert!(
        p.bit_pos + width <= p.frame_end().expect("bounded actor frame") * 8,
        "truncated actor bits"
    );
    p.gbit(width)
}
fn signed5(p: &mut Packet) -> i32 {
    let n = bit(p, 5);
    if n > 15 {
        n - 32
    } else {
        n
    }
}
fn bytes(p: &mut Packet, length: usize) -> Vec<u8> {
    assert!(length <= p.available(), "truncated actor bytes");
    let mut data = vec![0; length];
    p.gdata(length, 0, &mut data);
    data
}

impl Appearance {
    // Class1_Sub1_Sub1_Sub1_Sub1.method39: transmog stops the part loop,
    // retaining the unwritten slots of an existing actor's appearance.
    fn decode(raw: Vec<u8>) -> Self {
        let mut p = Packet::new(raw.clone());
        p.set_frame_end(raw.len());
        let gender = p.g1();
        let icons = p.g1();
        let mut parts = Vec::new();
        let mut transmog = None;
        for part in 0..12 {
            let high = p.g1();
            let value = if high == 0 { 0 } else { (high << 8) | p.g1() };
            parts.push(value as u16);
            if part == 0 && value == 65535 {
                transmog = Some(p.g2() as usize);
                break;
            }
        }
        let mut colours = [0; 5];
        for (i, colour) in colours.iter_mut().enumerate() {
            let value = p.g1() as usize;
            *colour = if value < recol1d()[i].len() {
                value as u16
            } else {
                0
            };
        }
        let mut anims = [0; 7];
        for anim in &mut anims {
            *anim = optional_id(p.g2());
        }
        let name = JString::to_screen_name(&JString::to_raw_username(p.g8()));
        let combat = p.g1();
        let skill = p.g2();
        assert_eq!(p.available(), 0, "unconsumed appearance");
        Self {
            raw,
            gender,
            icons,
            parts,
            transmog,
            colours,
            anims,
            name,
            combat,
            skill,
        }
    }

    fn apply(self, player: &mut ClientPlayer, cache: &Cache) -> Packet {
        player.gender = self.gender;
        player.headicons = self.icons as u8;
        player.appearance[..self.parts.len()].copy_from_slice(&self.parts);
        player.team = 0;
        if self.transmog.is_none() {
            for part in self.parts {
                if let Some(obj) = part
                    .checked_sub(512)
                    .and_then(|id| cache.objs.get(id as usize))
                {
                    if obj.team != 0 {
                        player.team = obj.team as u8;
                    }
                }
            }
        }
        player.transmog = self.transmog.filter(|&id| id < cache.npcs.len());
        player.colour = self.colours;
        // 289 `method39` 128-155 reads the side-steps in the Java 274
        // `setAppearance` order: fifth `walkanim_r`, sixth `walkanim_l`.
        [
            player.readyanim,
            player.turnanim,
            player.walkanim,
            player.walkanim_b,
            player.walkanim_r,
            player.walkanim_l,
            player.runanim,
        ] = self.anims;
        player.name = Some(self.name);
        player.combat_level = self.combat;
        player.skill_level = self.skill;
        player.ready = true;
        let mut base = 0i64;
        for part in player.appearance {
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
        player.base_id = base.wrapping_shl(1).wrapping_add(player.gender as i64);
        Packet::new(self.raw)
    }
}

impl ActorFrame {
    pub(super) fn decode(c: &Client, npc: bool, p: &mut Packet) -> Self {
        actor_289_decode::decode(c, npc, p)
    }

    fn hit(p: &mut Packet) -> Mask {
        Mask::Hit {
            damage: p.g1(),
            kind: p.g1(),
            health: p.g1(),
            max: p.g1(),
        }
    }

    pub(super) fn apply(self, c: &mut Client) -> R289Publication {
        let publication = R289Publication {
            player: !self.npc,
            npc: self.npc,
            player_info: !self.npc,
            npc_info: self.npc,
            ..Default::default()
        };
        let level_changed = !self.npc && self.plane.is_some_and(|plane| plane != c.minusedlevel);
        if let Some(plane) = self.plane {
            c.minusedlevel = plane;
        }
        for (index, movement) in self.movements {
            apply_movement(c, self.npc, index, movement);
        }
        update_actor_lists(c, self.npc, &self.retained);
        let cycle = c.loop_cycle;
        for &id in &self.retained {
            actor(c, self.npc, id as usize).cycle = cycle;
        }
        update_removal_list(c, self.npc, &self.removed);
        let publication = apply_update_masks(c, self.npc, self.masks, publication);
        apply_removals(c, self.npc, self.removed, cycle);
        if !self.npc {
            if level_changed {
                c.clear_zone_replay_marks();
            } else {
                c.complete_zone_replay_after_player_info();
            }
        }
        publication
    }
}

fn apply_movement(c: &mut Client, npc: bool, index: usize, movement: Movement) {
    match movement {
        Movement::New {
            dx,
            dz,
            jump,
            npc_type,
            appearance,
        } => {
            let local = c
                .local_player
                .as_ref()
                .expect("decode checked the local origin of every new actor");
            let (x, z) = (local.route_x[0] + dx, local.route_z[0] + dz);
            if npc {
                let Some(npc) = ensure_slot(&mut c.npc, index, MAX_NPC_COUNT, || {
                    Box::new(ClientNpc::default())
                })
                .and_then(|slot| slot.as_mut()) else {
                    return;
                };
                let npc_type = npc_type.expect("decode reads a type for every new NPC");
                bind_type(npc, npc_type, &c.cache);
                npc.teleport(&c.cache, jump, x, z);
            } else {
                let Some(player) = ensure_slot(&mut c.players, index, MAX_PLAYER_COUNT, || {
                    Box::new(ClientPlayer::default())
                })
                .and_then(|slot| slot.as_mut()) else {
                    return;
                };
                if let Some(appearance) = appearance {
                    set_slot(
                        &mut c.player_appearance_buffer,
                        index,
                        MAX_PLAYER_COUNT,
                        Some(Box::new(appearance.apply(player, &c.cache))),
                    );
                }
                player.teleport(&c.cache, jump, x, z);
            }
        }
        Movement::Step { run, first, second } => {
            let cache = c.cache.clone();
            let entity = actor(c, npc, index);
            entity.move_code(&cache, run, first);
            if let Some(second) = second {
                entity.move_code(&cache, run, second);
            }
        }
        Movement::Teleport { x, z, jump } => {
            let cache = c.cache.clone();
            actor(c, npc, index).teleport(&cache, jump, x, z);
            if !npc && index == LOCAL_PLAYER_INDEX as usize {
                c.local_player_teleport_watermark =
                    c.local_player_teleport_watermark.saturating_add(1);
            }
        }
    }
}

fn update_actor_lists(c: &mut Client, npc: bool, retained: &[i32]) {
    if npc {
        c.npc_count = retained.len() as i32;
        copy_indexed_i32(&mut c.npc_ids, MAX_NPC_COUNT, retained);
    } else {
        c.player_count = retained.len() as i32;
        copy_indexed_i32(&mut c.player_ids, MAX_PLAYER_COUNT, retained);
        c.awaiting_player_info = false;
    }
}

fn update_removal_list(c: &mut Client, npc: bool, removed: &[i32]) {
    c.entity_removal_count = removed.len() as i32;
    copy_indexed_i32(&mut c.entity_removal_ids, REMOVAL_CAPACITY, removed);
    let _ = npc;
}

fn apply_update_masks(
    c: &mut Client,
    npc: bool,
    masks: Vec<(usize, Vec<Mask>)>,
    mut publication: R289Publication,
) -> R289Publication {
    c.entity_update_count = masks.len() as i32;
    for (i, (index, actor_masks)) in masks.into_iter().enumerate() {
        set_indexed_i32(&mut c.entity_update_ids, i, MAX_PLAYER_COUNT, index as i32);
        for mask in actor_masks {
            publication.chat |= apply_mask(c, npc, index, mask);
        }
    }
    publication
}

fn apply_removals(c: &mut Client, npc: bool, removed: Vec<i32>, cycle: i32) {
    for id in removed {
        let id = id as usize;
        if npc {
            if c.npc
                .get(id)
                .and_then(|n| n.as_ref())
                .is_some_and(|n| n.cycle != cycle)
            {
                set_slot(&mut c.npc, id, MAX_NPC_COUNT, None);
            }
        } else if c
            .players
            .get(id)
            .and_then(|p| p.as_ref())
            .is_some_and(|p| p.cycle != cycle)
        {
            set_slot(&mut c.players, id, MAX_PLAYER_COUNT, None);
        }
    }
}

/// `decode` asserts every retained actor and the local player exist, and
/// `apply` inserts each new actor before it is moved, retained or updated.
const ACTOR_PRESENT: &str = "actor frame addresses only present actors";

fn actor(c: &mut Client, npc: bool, index: usize) -> &mut ClientEntity {
    if npc {
        &mut c
            .npc
            .get_mut(index)
            .and_then(|n| n.as_mut())
            .expect(ACTOR_PRESENT)
            .entity
    } else if index == LOCAL_PLAYER_INDEX as usize {
        &mut c.local_player.as_mut().expect(ACTOR_PRESENT).entity
    } else {
        &mut c
            .players
            .get_mut(index)
            .and_then(|p| p.as_mut())
            .expect(ACTOR_PRESENT)
            .entity
    }
}
fn player(c: &mut Client, index: usize) -> &mut ClientPlayer {
    if index == LOCAL_PLAYER_INDEX as usize {
        c.local_player.as_mut().expect(ACTOR_PRESENT)
    } else {
        c.players
            .get_mut(index)
            .and_then(|p| p.as_deref_mut())
            .expect(ACTOR_PRESENT)
    }
}
fn bind_type(npc: &mut ClientNpc, id: usize, cache: &Cache) {
    if id < cache.npcs.len() {
        let kind = cache.npc(id);
        npc.r#type = Some(id);
        npc.size = kind.size;
        npc.turnspeed = kind.turnspeed;
        npc.walkanim = kind.walkanim;
        npc.walkanim_b = kind.walkanim_b;
        npc.walkanim_l = kind.walkanim_l;
        npc.walkanim_r = kind.walkanim_r;
        npc.readyanim = kind.readyanim;
    } else {
        npc.r#type = None;
    }
}
fn animate(entity: &mut ClientEntity, id: i32, delay: i32, cache: &Cache) {
    if entity.primary_anim == id {
        entity.primary_anim_loop = 0;
    }
    if entity.primary_anim == id && id != -1 {
        if (id as usize) < cache.seqs.len() && cache.seq(id as usize).duplicatebehaviour == 1 {
            entity.primary_anim_frame = 0;
            entity.primary_anim_cycle = 0;
            entity.primary_anim_delay = delay;
            entity.primary_anim_loop = 0;
        }
    } else if id == -1
        || entity.primary_anim == -1
        || (id as usize) >= cache.seqs.len()
        || (entity.primary_anim as usize) >= cache.seqs.len()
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

fn apply_mask(c: &mut Client, npc: bool, index: usize, mask: Mask) -> bool {
    let cycle = c.loop_cycle;
    match mask {
        Mask::Appearance(appearance) => apply_appearance_mask(c, index, appearance),
        Mask::Anim(id, delay) => apply_anim_mask(c, npc, index, id, delay),
        Mask::Face(id) => actor(c, npc, index).face_entity = id,
        Mask::Say(message) => {
            return apply_say_mask(c, npc, index, message);
        }
        Mask::Hit {
            damage,
            kind,
            health,
            max,
        } => apply_hit_mask(
            c,
            npc,
            index,
            cycle,
            HitParams {
                damage,
                kind,
                health,
                max,
            },
        ),
        Mask::Square(x, z) => {
            let entity = actor(c, npc, index);
            entity.face_square_x = x;
            entity.face_square_z = z;
        }
        Mask::Chat {
            colour_effect,
            staff,
            text,
        } => {
            return apply_chat_mask(c, index, colour_effect, staff, text);
        }
        Mask::Spot(id, info) => apply_spot_mask(c, npc, index, cycle, id, info),
        Mask::Exact {
            x0,
            z0,
            x1,
            z1,
            end,
            start,
            facing,
        } => apply_exact_mask(
            c,
            npc,
            index,
            cycle,
            ExactParams {
                x0,
                z0,
                x1,
                z1,
                end,
                start,
                facing,
            },
        ),
        Mask::Type(id) => bind_type(
            c.npc
                .get_mut(index)
                .and_then(|n| n.as_mut())
                .expect(ACTOR_PRESENT),
            id,
            &c.cache,
        ),
    }
    false
}

fn apply_appearance_mask(c: &mut Client, index: usize, appearance: Appearance) {
    let cache = c.cache.clone();
    let raw = appearance.apply(player(c, index), &cache);
    set_slot(
        &mut c.player_appearance_buffer,
        index,
        MAX_PLAYER_COUNT,
        Some(Box::new(raw)),
    );
}

fn apply_anim_mask(c: &mut Client, npc: bool, index: usize, id: i32, delay: i32) {
    let cache = c.cache.clone();
    animate(actor(c, npc, index), id, delay, &cache);
    if !npc && index == LOCAL_PLAYER_INDEX as usize {
        c.local_animation_update = Some(super::LocalAnimationUpdate::next(
            c.local_animation_update,
            id,
        ));
    }
}

fn apply_say_mask(c: &mut Client, npc: bool, index: usize, message: String) -> bool {
    let log = !npc && (message.starts_with('~') || index == LOCAL_PLAYER_INDEX as usize);
    let message = if !npc {
        message.strip_prefix('~').unwrap_or(&message).to_owned()
    } else {
        message
    };
    let entity = actor(c, npc, index);
    entity.chat_message = Some(message.clone());
    entity.chat_timer = if npc { 100 } else { 150 };
    if !npc {
        entity.chat_colour = 0;
        entity.chat_effect = 0;
    }
    if log {
        let name = player(c, index).name.clone().unwrap_or_default();
        c.add_chat(2, &message, &name);
    }
    log
}

struct HitParams {
    damage: i32,
    kind: i32,
    health: i32,
    max: i32,
}

fn apply_hit_mask(c: &mut Client, npc: bool, index: usize, cycle: i32, params: HitParams) {
    let entity = actor(c, npc, index);
    entity.add_hitmark(cycle, params.kind, params.damage);
    entity.combat_cycle = cycle + 300;
    entity.health = params.health;
    entity.total_health = params.max;
}

fn apply_chat_mask(
    c: &mut Client,
    index: usize,
    colour_effect: i32,
    staff: i32,
    text: String,
) -> bool {
    let p = player(c, index);
    let (name, ready) = (p.name.clone(), p.ready);
    if let (Some(name), true) = (name, ready) {
        let hash = JString::to_userhash(&name) as i64;
        let ignored = staff <= 1
            && c.ignore_userhash
                .iter()
                .take(c.ignore_count.max(0) as usize)
                .any(|&h| h == hash);
        if !ignored && c.chat_disabled == 0 {
            let text = WordFilter::filter(&text);
            let p = player(c, index);
            p.chat_message = Some(text.clone());
            p.chat_colour = colour_effect >> 8;
            p.chat_effect = colour_effect & 255;
            p.chat_timer = 150;
            let (kind, name) = match staff {
                2 | 3 => (1, format!("@cr2@{name}")),
                1 => (1, format!("@cr1@{name}")),
                _ => (2, name),
            };
            c.add_chat(kind, &text, &name);
            return true;
        }
    }
    false
}

fn apply_spot_mask(c: &mut Client, npc: bool, index: usize, cycle: i32, id: i32, info: i32) {
    let entity = actor(c, npc, index);
    entity.spotanim_id = id;
    entity.spotanim_height = info >> 16;
    entity.spotanim_last_cycle = cycle + (info & 65535);
    entity.spotanim_frame = if entity.spotanim_last_cycle > cycle {
        -1
    } else {
        0
    };
    entity.spotanim_cycle = 0;
}

struct ExactParams {
    x0: i32,
    z0: i32,
    x1: i32,
    z1: i32,
    end: i32,
    start: i32,
    facing: i32,
}

fn apply_exact_mask(c: &mut Client, npc: bool, index: usize, cycle: i32, params: ExactParams) {
    let entity = actor(c, npc, index);
    entity.exact_start_x = params.x0;
    entity.exact_start_z = params.z0;
    entity.exact_end_x = params.x1;
    entity.exact_end_z = params.z1;
    entity.exact_move_end = cycle + params.end;
    entity.exact_move_start = cycle + params.start;
    entity.exact_move_facing = params.facing;
    entity.abort_route();
}

#[cfg(test)]
#[path = "actor_289_tests.rs"]
mod fidelity_tests;
