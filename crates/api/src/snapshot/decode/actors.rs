use super::super::*;
use super::{entity_network_tile, entity_world_tile, npc_menu_form, ActorText};

/// Sample one armed actor without copying text or rebuilding actor families.
/// `None`, logout, an unloaded scene, and an absent published slot yield no view.
pub fn actor_observation(
    client: &Client,
    actor: Option<ActorSelector>,
) -> Option<ActorObservationView<'_>> {
    let actor = actor?;
    if !client.ingame || client.scene_state != 2 {
        return None;
    }
    let (index, entity, name, npc_type) = match actor {
        ActorSelector::LocalPlayer => local_actor_source(client)?,
        ActorSelector::Player(index) => player_actor_source(client, index)?,
        ActorSelector::Npc(index) => npc_actor_source(client, index)?,
    };
    let base = (client.map_build_base_x, client.map_build_base_z);
    Some(ActorObservationView {
        actor,
        index,
        session: client.gens.session,
        source_cycle: client.loop_cycle,
        name,
        npc_type,
        tile: entity_world_tile(entity, base, client.minusedlevel),
        network: entity_network_tile(entity, base, client.minusedlevel),
        animation: entity.primary_anim,
        animation_frame: entity.primary_anim_frame,
        pose_animation: entity.secondary_anim,
        chat_style: ActorChatStyle {
            colour: entity.chat_colour,
            effect: entity.chat_effect,
        },
        overhead_text: entity.chat_message.as_deref(),
        remaining_cycles: entity.chat_timer,
    })
}

fn local_actor_source(
    client: &Client,
) -> Option<(usize, &ClientEntity, Option<&str>, Option<usize>)> {
    let player = client.local_player.as_ref()?;
    Some((
        usize::try_from(client.self_slot).ok()?,
        &player.entity,
        player.name.as_deref(),
        None,
    ))
}

fn player_actor_source(
    client: &Client,
    index: usize,
) -> Option<(usize, &ClientEntity, Option<&str>, Option<usize>)> {
    if !client
        .player_ids
        .get(..usize::try_from(client.player_count).ok()?)?
        .iter()
        .any(|&id| usize::try_from(id).ok() == Some(index))
    {
        return None;
    }
    let player = client.players.get(index)?.as_deref()?;
    Some((index, &player.entity, player.name.as_deref(), None))
}

fn npc_actor_source(
    client: &Client,
    index: usize,
) -> Option<(usize, &ClientEntity, Option<&str>, Option<usize>)> {
    if !client
        .npc_ids
        .get(..usize::try_from(client.npc_count).ok()?)?
        .iter()
        .any(|&id| usize::try_from(id).ok() == Some(index))
    {
        return None;
    }
    let npc = client.npc.get(index)?.as_deref()?;
    let name = npc
        .r#type
        .and_then(|id| npc_menu_form(client, id))
        .map(|definition| definition.name.as_str());
    Some((index, &npc.entity, name, npc.r#type))
}

/// Borrowed decode context for one NPC table slot.
pub(in crate::snapshot) struct NpcSlot<'a> {
    pub(in crate::snapshot) index: usize,
    pub(in crate::snapshot) npc: &'a ClientNpc,
    pub(in crate::snapshot) base: (i32, i32),
    pub(in crate::snapshot) level: i32,
    pub(in crate::snapshot) distance: i32,
    pub(in crate::snapshot) loop_cycle: i32,
    pub(in crate::snapshot) client: &'a Client,
}

impl ActorText {
    /// Take the text buffers of a previous NPC row, or start empty.
    fn of_npc(row: Option<&mut NpcView>) -> Self {
        row.map_or_else(Self::default, |row| Self {
            name: std::mem::take(&mut row.name),
            actions: std::mem::take(&mut row.actions),
            overhead_text: std::mem::take(&mut row.overhead_text),
        })
    }

    /// Take the text buffers of a previous actor row, or start empty.
    fn of_actor(row: Option<&mut ActorView>) -> Self {
        row.map_or_else(Self::default, |row| Self {
            name: std::mem::take(&mut row.name),
            actions: std::mem::take(&mut row.actions),
            overhead_text: std::mem::take(&mut row.overhead_text),
        })
    }
}

impl NpcView {
    /// The view of one NPC slot. `reuse` is the row it replaces: its text
    /// buffers receive the current name, ops and overhead text in place.
    pub(in crate::snapshot) fn from_slot(slot: NpcSlot<'_>, reuse: Option<&mut NpcView>) -> Self {
        let entity = &slot.npc.entity;
        let cache = &slot.client.cache;
        let placed = slot.npc.r#type.and_then(|id| cache.npcs.get(id));
        let is_377 = slot.client.revision() == client::io::ClientRevision::R377;
        let form = slot
            .npc
            .r#type
            .and_then(|id| npc_menu_form(slot.client, id));
        let text = ActorText::of_npc(reuse).fill(
            form.map(|form| form.name.as_str()),
            form.map_or(&[], |form| form.op.as_slice()),
            entity.chat_message.as_deref(),
        );
        let (npc_level, size) = if is_377 {
            (
                form.map(|form| form.vislevel.max(0)).unwrap_or(0),
                placed.map(|placed| placed.size).unwrap_or(entity.size),
            )
        } else {
            placed
                .map(|placed| (placed.vislevel.max(0), placed.size))
                .unwrap_or((0, entity.size))
        };
        NpcView {
            index: slot.index,
            r#type: slot.npc.r#type,
            name: text.name,
            actions: text.actions,
            tile: entity_world_tile(entity, slot.base, slot.level),
            distance: slot.distance,
            animation: entity.primary_anim,
            animation_frame: entity.primary_anim_frame,
            pose_animation: entity.secondary_anim,
            orientation: entity.yaw,
            target_orientation: entity.dst_yaw,
            overhead_text: text.overhead_text,
            spot_animation: entity.spotanim_id,
            spot_animation_stamp: entity.spotanim_last_cycle,
            health: entity.health,
            total_health: entity.total_health,
            face_entity: entity.face_entity,
            target: decode_target(entity.face_entity),
            moving: entity.route_length > 0,
            running: entity.primary_anim == entity.runanim,
            in_combat: actor_in_combat(entity.combat_cycle, slot.loop_cycle),
            level: npc_level,
            size,
            network: entity_network_tile(entity, slot.base, slot.level),
            x: entity.x,
            z: entity.z,
            yaw: entity.yaw,
        }
    }
}

/// The engine encodes a player face target as slot + 32768.
pub const PLAYER_FACE_BASE: i32 = 32768;

/// Local `Game.attackedByPlayer`: true only when `face_entity` is a player.
pub fn attacked_by_player(face_entity: i32) -> bool {
    face_entity >= PLAYER_FACE_BASE
}

/// Resolve `face_entity` with the client's own scheme (`entity_face` in
/// `client.rs`): slots below 32768 are NPC table indexes, at or above are
/// player slots offset by 32768. The player slot stays the raw server
/// slot (the client only rewrites `self_slot` → 2047 for its internal
/// turn lookup), so `targetingPlayer(self_slot)` matches the local player.
fn decode_target(face_entity: i32) -> Option<ActorTargetView> {
    if face_entity == -1 {
        return None;
    }
    if face_entity < PLAYER_FACE_BASE {
        Some(ActorTargetView {
            kind: ActorKind::Npc,
            index: face_entity as usize,
        })
    } else {
        Some(ActorTargetView {
            kind: ActorKind::Player,
            index: (face_entity - PLAYER_FACE_BASE) as usize,
        })
    }
}

/// Projectiles encode target slots by sign: positive NPC, negative player,
/// zero for untargeted. Keep the published view in the shared actor scheme.
pub(in crate::snapshot) fn decode_projectile_target(target: i32) -> Option<ActorTargetView> {
    if target == 0 {
        return None;
    }
    let (kind, index) = if target > 0 {
        (ActorKind::Npc, usize::try_from(target - 1).ok()?)
    } else {
        (
            ActorKind::Player,
            usize::try_from(target.unsigned_abs().checked_sub(1)?).ok()?,
        )
    };
    Some(ActorTargetView { kind, index })
}

/// Health-bar window: the client draws it while `combatCycle > loopCycle`.
/// `combat_cycle > 0` is wrong — after a hit the expiry tick stays a large
/// positive number, so `Game.inCombat()` would stick true forever.
fn actor_in_combat(combat_cycle: i32, loop_cycle: i32) -> bool {
    combat_cycle > loop_cycle
}

/// Frozen `takingDamage` / positive active combat hit: ingame + local player
/// required; at least one hitmark with value > 0, type == 1, and cycle still
/// ahead of the current loop cycle. Zero, blocked, poison, and expired hits
/// do not qualify; a later miss does not erase an earlier live positive hit.
pub(in crate::snapshot) fn local_player_taking_damage(client: &Client) -> bool {
    if !client.ingame {
        return false;
    }
    let Some(player) = client.local_player.as_ref() else {
        return false;
    };
    let entity = &player.entity;
    let loop_cycle = client.loop_cycle;
    (0..entity.damage_values.len()).any(|i| {
        entity.damage_values[i] > 0
            && entity.damage_types[i] == 1
            && entity.damage_cycles[i] > loop_cycle
    })
}

/// The entity-side fields one actor view reads, shared by the local and
/// remote player views.
pub(in crate::snapshot) struct ActorViewSource<'a> {
    pub(in crate::snapshot) entity: &'a ClientEntity,
    pub(in crate::snapshot) base: (i32, i32),
    pub(in crate::snapshot) level: i32,
    pub(in crate::snapshot) distance: i32,
    pub(in crate::snapshot) loop_cycle: i32,
}

/// The shared actor fields from one entity, as the m8aq `ActorSnapshot`.
/// `reuse` is the row it replaces: its text buffers receive `name`,
/// `actions` and the entity's overhead text in place.
pub(in crate::snapshot) fn actor_view(
    source: ActorViewSource<'_>,
    reuse: Option<&mut ActorView>,
    name: Option<&str>,
    actions: &[Option<String>],
) -> ActorView {
    let entity = source.entity;
    let text = ActorText::of_actor(reuse).fill(name, actions, entity.chat_message.as_deref());
    ActorView {
        name: text.name,
        actions: text.actions,
        tile: entity_world_tile(entity, source.base, source.level),
        distance: source.distance,
        animation: entity.primary_anim,
        animation_frame: entity.primary_anim_frame,
        pose_animation: entity.secondary_anim,
        orientation: entity.yaw,
        target_orientation: entity.dst_yaw,
        overhead_text: text.overhead_text,
        spot_animation: entity.spotanim_id,
        spot_animation_stamp: entity.spotanim_last_cycle,
        health: entity.health,
        total_health: entity.total_health,
        face_entity: entity.face_entity,
        target: decode_target(entity.face_entity),
        moving: entity.route_length > 0,
        running: entity.primary_anim == entity.runanim,
        in_combat: actor_in_combat(entity.combat_cycle, source.loop_cycle),
    }
}
