use super::*;

impl Client {
    pub(super) fn decode_extended_masks(&mut self, index: usize, mask: i32, buf: &mut Packet) {
        if mask & player_update::APPEARANCE != 0 {
            self.decode_extended_appearance(index, buf);
        }
        if mask & player_update::ANIM != 0 {
            self.decode_extended_animation(index, buf);
        }
        if mask & player_update::FACEENTITY != 0 {
            self.decode_extended_face_entity(index, buf);
        }
        if mask & player_update::SAY != 0 {
            self.decode_extended_say(index, buf);
        }
        if mask & player_update::HITMARK != 0 {
            self.decode_extended_hitmark(index, buf);
        }
        if mask & player_update::FACESQUARE != 0 {
            self.decode_extended_face_square(index, buf);
        }
        if mask & player_update::CHAT != 0 {
            self.decode_extended_chat(index, buf);
        }
        if mask & player_update::SPOTANIM != 0 {
            self.decode_extended_spotanim(index, buf);
        }
        if mask & player_update::EXACTMOVE != 0 {
            self.decode_extended_exact_move(index, buf);
        }
        if mask & player_update::HITMARK2 != 0 {
            self.decode_extended_hitmark(index, buf);
        }
    }

    fn player_for_update(&mut self, index: usize) -> Option<&mut ClientPlayer> {
        if index == LOCAL_PLAYER_INDEX as usize {
            self.local_player.as_mut()
        } else {
            self.players.get_mut(index).and_then(|p| p.as_deref_mut())
        }
    }

    fn player_for_update_ref(&self, index: usize) -> Option<&ClientPlayer> {
        if index == LOCAL_PLAYER_INDEX as usize {
            self.local_player.as_ref()
        } else {
            self.players.get(index).and_then(|p| p.as_deref())
        }
    }

    fn decode_extended_appearance(&mut self, index: usize, buf: &mut Packet) {
        let length = buf.g1() as usize;
        let mut data = vec![0u8; length];
        buf.gdata(length, 0, &mut data);
        let mut appearance = Box::new(Packet::new(data));
        let cache = self.cache.clone();
        if let Some(player) = self.player_for_update(index) {
            appearance.pos = 0;
            player.set_appearance(&mut appearance, &cache);
        }
        set_slot(
            &mut self.player_appearance_buffer,
            index,
            MAX_PLAYER_COUNT,
            Some(appearance),
        );
    }

    fn decode_extended_animation(&mut self, index: usize, buf: &mut Packet) {
        let mut seq_id = buf.g2();
        if seq_id == 65535 {
            seq_id = -1;
        }
        if index == LOCAL_PLAYER_INDEX as usize {
            self.local_animation_update = Some(LocalAnimationUpdate::next(
                self.local_animation_update,
                seq_id,
            ));
        }
        let cache = self.cache.clone();
        if let Some(player) = self.player_for_update(index) {
            Self::apply_player_animation(player, seq_id, buf, &cache);
        }
    }

    fn apply_player_animation(
        player: &mut ClientPlayer,
        seq_id: i32,
        buf: &mut Packet,
        cache: &Cache,
    ) {
        if seq_id == player.primary_anim {
            player.primary_anim_loop = 0;
        }
        let delay = buf.g1();
        if player.primary_anim == seq_id && seq_id != -1 {
            if (seq_id as usize) < cache.seqs.len() {
                let restart_mode = cache.seq(seq_id as usize).duplicatebehaviour;
                if restart_mode == RESTART_RESET {
                    player.primary_anim_frame = 0;
                    player.primary_anim_cycle = 0;
                    player.primary_anim_delay = delay;
                    player.primary_anim_loop = 0;
                } else if restart_mode == RESTART_RESETLOOP {
                    player.primary_anim_loop = 0;
                }
            }
        } else if Self::should_replace_player_animation(player, seq_id, cache) {
            player.primary_anim = seq_id;
            player.primary_anim_frame = 0;
            player.primary_anim_cycle = 0;
            player.primary_anim_delay = delay;
            player.primary_anim_loop = 0;
            player.preanim_route_length = player.route_length;
        }
    }

    // Unloaded seq tables treat priority as passing, matching TS.
    fn should_replace_player_animation(player: &ClientPlayer, seq_id: i32, cache: &Cache) -> bool {
        // TS would resolve the priority via `SeqType.list`; unloaded tables pass.
        seq_id == -1
            || player.primary_anim == -1
            || (seq_id as usize) >= cache.seqs.len()
            || (player.primary_anim as usize) >= cache.seqs.len()
            || cache.seq(seq_id as usize).priority
                >= cache.seq(player.primary_anim as usize).priority
    }

    fn decode_extended_face_entity(&mut self, index: usize, buf: &mut Packet) {
        let mut face_entity = buf.g2();
        if face_entity == 65535 {
            face_entity = -1;
        }
        if let Some(player) = self.player_for_update(index) {
            player.face_entity = face_entity;
        }
    }

    fn decode_extended_say(&mut self, index: usize, buf: &mut Packet) {
        let message = buf.gjstr();
        if let Some(player) = self.player_for_update(index) {
            player.chat_message = Some(message);
            player.chat_colour = 0;
            player.chat_effect = 0;
            player.chat_timer = 150;
        }
    }

    fn decode_extended_hitmark(&mut self, index: usize, buf: &mut Packet) {
        let damage = buf.g1();
        let damage_type = buf.g1();
        let loop_cycle = self.loop_cycle;
        if let Some(player) = self.player_for_update(index) {
            player.add_hitmark(loop_cycle, damage_type, damage);
            player.combat_cycle = loop_cycle + 400;
            player.health = buf.g1();
            player.total_health = buf.g1();
        }
    }

    fn decode_extended_face_square(&mut self, index: usize, buf: &mut Packet) {
        let x = buf.g2();
        let z = buf.g2();
        if let Some(player) = self.player_for_update(index) {
            player.face_square_x = x;
            player.face_square_z = z;
        }
    }

    fn decode_extended_chat(&mut self, index: usize, buf: &mut Packet) {
        let colour_effect = buf.g2();
        let chat_type = buf.g1();
        let length = buf.g1();
        let start = buf.pos;
        let (name, ready) = match self.player_for_update_ref(index) {
            Some(player) => (player.name.clone(), player.ready),
            None => (None, false),
        };
        // TS 7907-7941: unpack/filter packed chat and call addChat. Ignored
        // or disabled chat still skips the payload and realigns the packet.
        let filtered = self.decode_extended_chat_payload(buf, length, chat_type, name, ready);
        buf.pos = start + length as usize;
        if let Some(filtered) = filtered {
            if let Some(player) = self.player_for_update(index) {
                player.chat_message = Some(filtered);
                player.chat_colour = colour_effect >> 8;
                player.chat_effect = colour_effect & 0xff;
                player.chat_timer = 150;
            }
        }
    }

    fn decode_extended_chat_payload(
        &mut self,
        buf: &mut Packet,
        length: i32,
        chat_type: i32,
        name: Option<String>,
        ready: bool,
    ) -> Option<String> {
        let name = name?;
        if !ready {
            return None;
        }
        let username = JString::to_userhash(&name) as i64;
        if self.chat_user_ignored(username, chat_type) || self.chat_disabled != 0 {
            return None;
        }
        let uncompressed = WordPack::unpack(buf, length as usize);
        let text = WordFilter::filter(&uncompressed);
        if chat_type == 2 || chat_type == 3 {
            self.add_chat(1, &text, &format!("@cr2@{name}"));
        } else if chat_type == 1 {
            self.add_chat(1, &text, &format!("@cr1@{name}"));
        } else {
            self.add_chat(2, &text, &name);
        }
        Some(text)
    }

    fn chat_user_ignored(&self, username: i64, chat_type: i32) -> bool {
        if chat_type > 1 {
            return false;
        }
        for i in 0..self.ignore_count {
            if self.ignore_userhash[i as usize] == username {
                return true;
            }
        }
        false
    }

    fn decode_extended_spotanim(&mut self, index: usize, buf: &mut Packet) {
        let spotanim_id = buf.g2();
        let height_delay = buf.g4();
        let loop_cycle = self.loop_cycle;
        if let Some(player) = self.player_for_update(index) {
            player.spotanim_id = spotanim_id;
            player.spotanim_height = height_delay >> 16;
            player.spotanim_last_cycle = loop_cycle + (height_delay & 0xffff);
            player.spotanim_frame = 0;
            player.spotanim_cycle = 0;
            if player.spotanim_last_cycle > loop_cycle {
                player.spotanim_frame = -1;
            }
            if spotanim_id == 65535 {
                player.spotanim_id = -1;
            }
        }
    }

    fn decode_extended_exact_move(&mut self, index: usize, buf: &mut Packet) {
        let exact_start_x = buf.g1();
        let exact_start_z = buf.g1();
        let exact_end_x = buf.g1();
        let exact_end_z = buf.g1();
        let loop_cycle = self.loop_cycle;
        let exact_move_end = buf.g2() + loop_cycle;
        let exact_move_start = buf.g2() + loop_cycle;
        let exact_move_facing = buf.g1();
        if let Some(player) = self.player_for_update(index) {
            player.exact_start_x = exact_start_x;
            player.exact_start_z = exact_start_z;
            player.exact_end_x = exact_end_x;
            player.exact_end_z = exact_end_z;
            player.exact_move_end = exact_move_end;
            player.exact_move_start = exact_move_start;
            player.exact_move_facing = exact_move_facing;
            player.abort_route();
        }
    }
}
