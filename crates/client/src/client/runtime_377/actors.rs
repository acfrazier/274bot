//! Actor apply for revision 377: player/NPC info frames, movement, and
//! per-actor update blocks (appearance, animation, facing, chat, damage).
use super::appearance::*;
use super::preflight::VISIBLE_ACTOR_377;
use super::*;
use crate::client::packet_377::{
    npc_info_377::{NpcActorUpdate377, NpcInfo377, NpcUpdateBlock377 as N},
    player_info_377::{PlayerActorUpdate377, PlayerInfo377, PlayerUpdateBlock377 as P},
};

trait ActorUpdate377 {
    fn actor_mut(&mut self) -> &mut ActorReference377;
}

impl ActorUpdate377 for PlayerActorUpdate377 {
    fn actor_mut(&mut self) -> &mut ActorReference377 {
        &mut self.actor
    }
}

impl ActorUpdate377 for NpcActorUpdate377 {
    fn actor_mut(&mut self) -> &mut ActorReference377 {
        &mut self.actor
    }
}

impl Client {
    /// Apply a player-info frame: resolve old-visible ordinals, compact the
    /// visible list, move actors, apply update blocks, and remove actors
    /// that did not receive a cycle bump.
    pub(super) fn apply_players_377(&mut self, mut info: PlayerInfo377<'_>) -> R289Publication {
        Self::resolve_old_visible_references(&mut info.updates, &self.player_ids);
        self.collect_player_removals(&info);
        let cycle = self.loop_cycle;
        if let Some(movement) = &info.local_movement {
            self.move_actor_377(false, LOCAL_PLAYER_INDEX as usize, movement);
        }
        let mut count = self.compact_old_visible_players(&info, cycle);
        count = self.add_new_players(&info, count, cycle);
        let mut p = R289Publication {
            player: true,
            player_info: true,
            ..Default::default()
        };
        self.apply_player_update_blocks(&info, &mut p);
        self.remove_stale_players(cycle);
        self.player_count = count as i32;
        self.awaiting_player_info = false;
        p
    }

    /// Replace `OldVisible(ordinal)` references with the actual actor id
    /// from the id list, before list compaction.
    fn resolve_old_visible_references<T: ActorUpdate377>(updates: &mut [T], ids: &[i32]) {
        for update in updates {
            let actor = update.actor_mut();
            if let ActorReference377::OldVisible(ordinal) = *actor {
                *actor = ActorReference377::New(ids[ordinal]);
            }
        }
    }

    /// Record which old-visible players were removed, for later cleanup.
    fn collect_player_removals(&mut self, info: &PlayerInfo377<'_>) {
        self.entity_removal_count = 0;
        for ordinal in 0..self.player_count as usize {
            let Some(id) = self.player_ids.get(ordinal).copied() else {
                break;
            };
            if ordinal >= info.old_visible_count || info.old_visible[ordinal].removed {
                set_indexed_i32(
                    &mut self.entity_removal_ids,
                    self.entity_removal_count as usize,
                    REMOVAL_CAPACITY,
                    id,
                );
                self.entity_removal_count += 1;
            }
        }
    }

    /// Compact the old-visible player list, skipping removed entries and
    /// applying movements. Returns the new visible count.
    fn compact_old_visible_players(&mut self, info: &PlayerInfo377<'_>, cycle: i32) -> usize {
        let mut count = 0;
        for (ordinal, update) in info.old_visible.iter().enumerate() {
            let Some(id) = self.player_ids.get(ordinal).copied() else {
                break;
            };
            let id = id as usize;
            if update.removed {
                continue;
            }
            set_indexed_i32(&mut self.player_ids, count, MAX_PLAYER_COUNT, id as i32);
            count += 1;
            self.players
                .get_mut(id)
                .and_then(|p| p.as_mut())
                .expect("preflight checked every old visible player")
                .cycle = cycle;
            if let Some(movement) = &update.movement {
                self.move_actor_377(false, id, movement);
            }
        }
        count
    }

    /// Add new players to the visible list, decoding cached appearances
    /// when present. Returns the updated visible count.
    fn add_new_players(&mut self, info: &PlayerInfo377<'_>, mut count: usize, cycle: i32) -> usize {
        for addition in &info.additions {
            let id = addition.index as usize;
            if id >= MAX_PLAYER_COUNT {
                continue;
            }
            let Some(slot) = ensure_slot(&mut self.players, id, MAX_PLAYER_COUNT, || {
                Box::new(ClientPlayer::default())
            }) else {
                continue;
            };
            let Some(player) = slot.as_mut() else {
                continue;
            };
            if let Some(raw) = self
                .player_appearance_buffer
                .get(id)
                .and_then(|p| p.as_ref())
            {
                let appearance =
                    crate::client::packet_377::player_info_377::decode_cached_appearance_377(
                        raw.data(),
                    )
                    .expect("previously validated 377 appearance");
                apply_appearance_377(player, &appearance, &self.cache);
            }
            player.cycle = cycle;
            set_indexed_i32(&mut self.player_ids, count, MAX_PLAYER_COUNT, id as i32);
            count += 1;
            self.move_actor_377(false, id, &addition.movement);
        }
        count
    }

    /// Apply each update's blocks to the corresponding player.
    fn apply_player_update_blocks(&mut self, info: &PlayerInfo377<'_>, p: &mut R289Publication) {
        for update in &info.updates {
            let id = resolve_actor_377(update.actor);
            for block in &info.blocks[update.blocks.clone()] {
                p.chat |= self.player_block_377(id, block);
            }
        }
    }

    /// Remove players that were on the old visible list but did not receive
    /// a cycle bump (i.e. were not re-added or moved this frame).
    fn remove_stale_players(&mut self, cycle: i32) {
        for ordinal in 0..self.entity_removal_count as usize {
            let Some(id) = self.entity_removal_ids.get(ordinal).copied() else {
                break;
            };
            let id = id as usize;
            if self
                .players
                .get(id)
                .and_then(|p| p.as_ref())
                .is_some_and(|player| player.cycle != cycle)
            {
                set_slot(&mut self.players, id, MAX_PLAYER_COUNT, None);
            }
        }
    }

    /// Apply an NPC-info frame: resolve old-visible ordinals, compact the
    /// visible list, move actors, apply update blocks, and remove actors
    /// that did not receive a cycle bump.
    pub(super) fn apply_npcs_377(&mut self, mut info: NpcInfo377<'_>) -> R289Publication {
        Self::resolve_old_visible_references(&mut info.updates, &self.npc_ids);
        self.collect_npc_removals(&info);
        let cycle = self.loop_cycle;
        let mut count = self.compact_old_visible_npcs(&info, cycle);
        count = self.add_new_npcs(&info, count, cycle);
        self.apply_npc_update_blocks(&info);
        self.remove_stale_npcs(cycle);
        self.npc_count = count as i32;
        R289Publication {
            npc: true,
            npc_info: true,
            ..Default::default()
        }
    }

    /// Record which old-visible NPCs were removed, for later cleanup.
    fn collect_npc_removals(&mut self, info: &NpcInfo377<'_>) {
        self.entity_removal_count = 0;
        for ordinal in 0..self.npc_count as usize {
            let Some(id) = self.npc_ids.get(ordinal).copied() else {
                break;
            };
            if ordinal >= info.old_visible_count || info.old_visible[ordinal].removed {
                set_indexed_i32(
                    &mut self.entity_removal_ids,
                    self.entity_removal_count as usize,
                    REMOVAL_CAPACITY,
                    id,
                );
                self.entity_removal_count += 1;
            }
        }
    }

    /// Compact the old-visible NPC list, skipping removed entries and
    /// applying movements. Returns the new visible count.
    fn compact_old_visible_npcs(&mut self, info: &NpcInfo377<'_>, cycle: i32) -> usize {
        let mut count = 0;
        for (ordinal, update) in info.old_visible.iter().enumerate() {
            let Some(id) = self.npc_ids.get(ordinal).copied() else {
                break;
            };
            let id = id as usize;
            if update.removed {
                continue;
            }
            set_indexed_i32(&mut self.npc_ids, count, MAX_NPC_COUNT, id as i32);
            count += 1;
            self.npc
                .get_mut(id)
                .and_then(|n| n.as_mut())
                .expect("preflight checked every old visible NPC")
                .cycle = cycle;
            if let Some(movement) = &update.movement {
                self.move_actor_377(true, id, movement);
            }
        }
        count
    }

    /// Add new NPCs to the visible list, binding their definitions.
    /// Returns the updated visible count.
    fn add_new_npcs(&mut self, info: &NpcInfo377<'_>, mut count: usize, cycle: i32) -> usize {
        for addition in &info.additions {
            let id = addition.index as usize;
            let Some(npc) = ensure_slot(&mut self.npc, id, MAX_NPC_COUNT, || {
                Box::new(ClientNpc::default())
            })
            .and_then(|slot| slot.as_mut()) else {
                continue;
            };
            bind_npc_377(npc, addition.definition_id as usize, &self.cache);
            npc.cycle = cycle;
            set_indexed_i32(&mut self.npc_ids, count, MAX_NPC_COUNT, id as i32);
            count += 1;
            self.move_actor_377(true, id, &addition.movement);
        }
        count
    }

    /// Apply each update's blocks to the corresponding NPC.
    fn apply_npc_update_blocks(&mut self, info: &NpcInfo377<'_>) {
        for update in &info.updates {
            let id = resolve_actor_377(update.actor);
            for block in &info.blocks[update.blocks.clone()] {
                self.npc_block_377(id, block);
            }
        }
    }

    /// Remove NPCs that were on the old visible list but did not receive a
    /// cycle bump.
    fn remove_stale_npcs(&mut self, cycle: i32) {
        for ordinal in 0..self.entity_removal_count as usize {
            let Some(id) = self.entity_removal_ids.get(ordinal).copied() else {
                break;
            };
            let id = id as usize;
            if self
                .npc
                .get(id)
                .and_then(|n| n.as_ref())
                .is_some_and(|npc| npc.cycle != cycle)
            {
                set_slot(&mut self.npc, id, MAX_NPC_COUNT, None);
            }
        }
    }

    /// Move an actor by a decoded movement: step, teleport, or offset.
    /// Updates the minimap level on plane teleports and bumps the local
    /// player teleport watermark.
    pub(super) fn move_actor_377(&mut self, npc: bool, id: usize, movement: &ActorMovement377) {
        let local_player_teleport = !npc
            && id == LOCAL_PLAYER_INDEX as usize
            && matches!(movement, ActorMovement377::Teleport { plane: Some(_), .. });
        if let ActorMovement377::Teleport {
            plane: Some(plane), ..
        } = movement
        {
            self.minusedlevel = *plane;
        }
        let (local_x, local_z) = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]))
            .expect("preflight checked the local player");
        let cache = &self.cache;
        let entity = if npc {
            &mut self
                .npc
                .get_mut(id)
                .and_then(|n| n.as_mut())
                .expect(VISIBLE_ACTOR_377)
                .entity
        } else if id == LOCAL_PLAYER_INDEX as usize {
            &mut self.local_player.as_mut().expect(VISIBLE_ACTOR_377).entity
        } else {
            &mut self
                .players
                .get_mut(id)
                .and_then(|p| p.as_mut())
                .expect(VISIBLE_ACTOR_377)
                .entity
        };
        match *movement {
            ActorMovement377::Step {
                first_direction,
                second_direction,
            } => {
                entity.move_code(cache, second_direction.is_some(), first_direction);
                if let Some(second) = second_direction {
                    entity.move_code(cache, true, second);
                }
            }
            ActorMovement377::Teleport { x, z, jump, .. } => entity.teleport(cache, jump, x, z),
            ActorMovement377::Offset { dx, dz, jump } => {
                entity.teleport(cache, jump, local_x + dx, local_z + dz)
            }
        }
        if local_player_teleport {
            self.local_player_teleport_watermark =
                self.local_player_teleport_watermark.saturating_add(1);
        }
    }

    /// Get a mutable player reference, handling the local player slot.
    fn player_377(&mut self, id: usize) -> &mut ClientPlayer {
        if id == LOCAL_PLAYER_INDEX as usize {
            self.local_player.as_mut().expect(VISIBLE_ACTOR_377)
        } else {
            self.players
                .get_mut(id)
                .and_then(|p| p.as_deref_mut())
                .expect(VISIBLE_ACTOR_377)
        }
    }

    /// Apply one player update block. Returns `true` when the block added
    /// a chat message.
    pub(super) fn player_block_377(&mut self, id: usize, block: &P<'_>) -> bool {
        let cycle = self.loop_cycle;
        match block {
            P::Appearance(appearance) => {
                let cache = self.cache.clone();
                apply_appearance_377(self.player_377(id), appearance, &cache);
                set_slot(
                    &mut self.player_appearance_buffer,
                    id,
                    MAX_PLAYER_COUNT,
                    Some(Box::new(Packet::new(appearance.raw.wire.to_vec()))),
                );
                false
            }
            P::Animation { sequence, delay } => {
                self.player_animation_block(id, sequence.unwrap_or(-1), *delay)
            }
            P::FaceEntity(target) => {
                self.player_377(id).face_entity = if target.target.is_none() {
                    -1
                } else {
                    target.wire_value
                };
                false
            }
            P::FaceCoordinate { x, z } => {
                let p = self.player_377(id);
                p.face_square_x = *x;
                p.face_square_z = *z;
                false
            }
            P::SpotAnimation {
                animation,
                height,
                delay,
            } => {
                spot_377(
                    &mut self.player_377(id).entity,
                    animation.unwrap_or(-1),
                    *height,
                    *delay,
                    cycle,
                );
                false
            }
            P::Damage {
                amount,
                kind,
                current_hitpoints,
                base_hitpoints,
            }
            | P::Damage2 {
                amount,
                kind,
                current_hitpoints,
                base_hitpoints,
            } => self.player_damage_block(
                id,
                *amount,
                *kind,
                *current_hitpoints,
                *base_hitpoints,
                cycle,
            ),
            P::ExactMove {
                start_x,
                start_z,
                end_x,
                end_z,
                start_delay,
                end_delay,
                direction,
            } => {
                let p = self.player_377(id);
                p.exact_start_x = *start_x;
                p.exact_start_z = *start_z;
                p.exact_end_x = *end_x;
                p.exact_end_z = *end_z;
                p.exact_move_end = cycle + start_delay;
                p.exact_move_start = cycle + end_delay;
                p.exact_move_facing = *direction;
                p.abort_route();
                false
            }
            P::Say { text } => self.player_say_block(id, text),
            P::Chat {
                colour,
                effect,
                rights,
                packed,
            } => self.player_chat_block(id, *colour, *effect, *rights, packed),
        }
    }

    /// Apply an animation block to a player entity, updating the local
    /// animation update when the local player is animated.
    fn player_animation_block(&mut self, id: usize, sequence: i32, delay: i32) -> bool {
        let cache = self.cache.clone();
        animate_377(&mut self.player_377(id).entity, sequence, delay, &cache);
        if id == LOCAL_PLAYER_INDEX as usize {
            self.local_animation_update = Some(LocalAnimationUpdate::next(
                self.local_animation_update,
                sequence,
            ));
        }
        false
    }

    /// Apply a damage block to a player entity.
    fn player_damage_block(
        &mut self,
        id: usize,
        amount: i32,
        kind: i32,
        current_hitpoints: i32,
        base_hitpoints: i32,
        cycle: i32,
    ) -> bool {
        hit_377(
            &mut self.player_377(id).entity,
            amount,
            kind,
            current_hitpoints,
            base_hitpoints,
            cycle,
        );
        false
    }

    /// Handle a player `Say` block: set the chat message and optionally log.
    fn player_say_block(&mut self, id: usize, text: &[u8]) -> bool {
        let text = text_377(text);
        let log = text.starts_with('~') || id == LOCAL_PLAYER_INDEX as usize;
        let text = text.strip_prefix('~').unwrap_or(&text).to_owned();
        let player = self.player_377(id);
        player.chat_message = Some(text.clone());
        player.chat_colour = 0;
        player.chat_effect = 0;
        player.chat_timer = 150;
        if log {
            let name = player.name.clone().unwrap_or_default();
            self.add_chat(2, &text, &name);
            return true;
        }
        false
    }

    /// Handle a player `Chat` block: filter, set message, and log with the
    /// appropriate rights prefix.
    fn player_chat_block(
        &mut self,
        id: usize,
        colour: i32,
        effect: i32,
        rights: i32,
        packed: &crate::client::packet_377::entity_377::TransformedBytes377,
    ) -> bool {
        let player = self.player_377(id);
        let Some(name) = player.name.clone() else {
            return false;
        };
        if !player.ready {
            return false;
        }
        let hash = JString::to_userhash(&name) as i64;
        if self.chat_disabled != 0
            || (rights <= 1 && self.ignore_userhash[..self.ignore_count as usize].contains(&hash))
        {
            return false;
        }
        let mut packed = Packet::new(packed.decoded_iter().collect());
        let length = packed.length();
        let text = WordFilter::filter(&WordPack::unpack(&mut packed, length));
        let player = self.player_377(id);
        player.chat_message = Some(text.clone());
        player.chat_colour = colour;
        player.chat_effect = effect;
        player.chat_timer = 150;
        let (kind, name) = match rights {
            2 | 3 => (1, format!("@cr2@{name}")),
            1 => (1, format!("@cr1@{name}")),
            _ => (2, name),
        };
        self.add_chat(kind, &text, &name);
        true
    }

    /// Apply one NPC update block.
    pub(super) fn npc_block_377(&mut self, id: usize, block: &N<'_>) {
        let cycle = self.loop_cycle;
        let npc = self
            .npc
            .get_mut(id)
            .and_then(|n| n.as_mut())
            .expect(VISIBLE_ACTOR_377);
        match block {
            N::ChangeType { definition_id } => {
                bind_npc_377(npc, *definition_id as usize, &self.cache)
            }
            N::Animation { sequence, delay } => {
                animate_377(&mut npc.entity, sequence.unwrap_or(-1), *delay, &self.cache)
            }
            N::FaceEntity(target) => {
                npc.face_entity = if target.target.is_none() {
                    -1
                } else {
                    target.wire_value
                }
            }
            N::FaceCoordinate { x, z } => {
                npc.face_square_x = *x;
                npc.face_square_z = *z;
            }
            N::SpotAnimation {
                animation,
                height,
                delay,
            } => spot_377(
                &mut npc.entity,
                animation.unwrap_or(-1),
                *height,
                *delay,
                cycle,
            ),
            N::Damage {
                amount,
                kind,
                current_hitpoints,
                base_hitpoints,
            }
            | N::Damage2 {
                amount,
                kind,
                current_hitpoints,
                base_hitpoints,
            } => hit_377(
                &mut npc.entity,
                *amount,
                *kind,
                *current_hitpoints,
                *base_hitpoints,
                cycle,
            ),
            N::Say { text } => {
                npc.chat_message = Some(text_377(text));
                npc.chat_timer = 100;
            }
        }
    }
}
