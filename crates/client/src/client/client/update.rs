// Focused Client implementation slice.
use super::*;

#[path = "update/loops.rs"]
mod loops;

impl Client {
    pub fn game_loop(&mut self) {
        self.game_loop_input_phase();
        if !self.ingame {
            self.game_loop_world_phase();
            return;
        }
        self.game_loop_world_phase();
        self.game_loop_click_phase();
        self.game_loop_entity_phase();
        let queued_local_idle_request = self.game_loop_idle_phase();
        self.game_loop_network_phase(queued_local_idle_request);
    }

    pub fn move_players(&mut self) {
        if let Some(mut local) = self.local_player.take() {
            self.move_entity(true, &mut local.entity, None);
            self.local_player = Some(local);
        }
        for i in 0..self.player_count as usize {
            let Some(index) = self.player_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            let Some(mut player) = self.players.get_mut(index).and_then(|slot| slot.take()) else {
                continue;
            };
            let target = DetachedMovementTarget::Player {
                index,
                x: player.entity.x,
                z: player.entity.z,
            };
            self.move_entity(false, &mut player.entity, Some(target));
            set_slot(&mut self.players, index, MAX_PLAYER_COUNT, Some(player));
        }
    }

    pub fn timeout_chat(&mut self) {
        if let Some(player) = self.local_player.as_mut() {
            Self::timeout_entity_chat(&mut player.entity);
        }
        for i in 0..self.player_count as usize {
            let Some(index) = self.player_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            if let Some(player) = self.players.get_mut(index).and_then(|p| p.as_mut()) {
                Self::timeout_entity_chat(&mut player.entity);
            }
        }
        for i in 0..self.npc_count as usize {
            let Some(index) = self.npc_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            if let Some(npc) = self.npc.get_mut(index).and_then(|n| n.as_mut()) {
                Self::timeout_entity_chat(&mut npc.entity);
            }
        }
    }

    pub(crate) fn timeout_entity_chat(e: &mut ClientEntity) {
        if e.chat_timer > 0 {
            e.chat_timer -= 1;
            if e.chat_timer == 0 {
                e.chat_message = None;
            }
        }
    }

    pub fn move_npcs(&mut self) {
        for i in 0..self.npc_count as usize {
            let Some(index) = self.npc_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            let Some(mut npc) = self.npc.get_mut(index).and_then(|slot| slot.take()) else {
                continue;
            };
            let target = DetachedMovementTarget::Npc {
                index,
                x: npc.entity.x,
                z: npc.entity.z,
            };
            self.move_entity(false, &mut npc.entity, Some(target));
            set_slot(&mut self.npc, index, MAX_NPC_COUNT, Some(npc));
        }
    }

    pub(crate) fn move_entity(
        &self,
        is_local: bool,
        e: &mut ClientEntity,
        detached_target: Option<DetachedMovementTarget>,
    ) {
        if e.x < 128 || e.z < 128 || e.x >= 13184 || e.z >= 13184 {
            e.primary_anim = -1;
            e.spotanim_id = -1;
            e.exact_move_start = 0;
            e.exact_move_end = 0;
            e.x = e.route_x[0] * 128 + e.size * 64;
            e.z = e.route_z[0] * 128 + e.size * 64;
            e.abort_route();
        }
        if is_local && (e.x < 1536 || e.z < 1536 || e.x >= 11776 || e.z >= 11776) {
            e.primary_anim = -1;
            e.spotanim_id = -1;
            e.exact_move_start = 0;
            e.exact_move_end = 0;
            e.x = e.route_x[0] * 128 + e.size * 64;
            e.z = e.route_z[0] * 128 + e.size * 64;
            e.abort_route();
        }
        // TS `Client.ts` 3508 branch order: the packet decode (TS naming)
        // assigns the first g2 to `exact_move_end`, so it is the earlier
        // cycle here — the Java `exactMoveStart` role.
        if e.exact_move_end > self.loop_cycle {
            self.exact_move_1(e);
        } else if e.exact_move_start >= self.loop_cycle {
            self.exact_move_2(e);
        } else {
            e.route_move(&self.cache);
        }
        self.entity_face(is_local, e, detached_target);
        e.entity_anim(&self.cache, self.loop_cycle);
    }

    pub(crate) fn exact_move_1(&self, e: &mut ClientEntity) {
        let delta = e.exact_move_end - self.loop_cycle;
        let dst_x = e.exact_start_x * 128 + e.size * 64;
        let dst_z = e.exact_start_z * 128 + e.size * 64;
        e.x += (dst_x - e.x) / delta;
        e.z += (dst_z - e.z) / delta;
        e.anim_delay_move = 0;
        if e.exact_move_facing == 0 {
            e.dst_yaw = 1024;
        }
        if e.exact_move_facing == 1 {
            e.dst_yaw = 1536;
        }
        if e.exact_move_facing == 2 {
            e.dst_yaw = 0;
        }
        if e.exact_move_facing == 3 {
            e.dst_yaw = 512;
        }
    }

    pub(crate) fn exact_move_2(&self, e: &mut ClientEntity) {
        if e.exact_move_start == self.loop_cycle
            || e.primary_anim == -1
            || e.primary_anim_delay != 0
            || e.primary_anim_cycle + 1
                > self
                    .cache
                    .seq(e.primary_anim as usize)
                    .get_delay(e.primary_anim_frame)
        {
            let duration = e.exact_move_start - e.exact_move_end;
            let delta = self.loop_cycle - e.exact_move_end;
            let start_x = e.exact_start_x * 128 + e.size * 64;
            let start_z = e.exact_start_z * 128 + e.size * 64;
            let end_x = e.exact_end_x * 128 + e.size * 64;
            let end_z = e.exact_end_z * 128 + e.size * 64;
            // Java divides by `duration` here; a zero-duration exact move
            // (fresh entity at loop_cycle 0) would throw where the client
            // cannot — skip the interpolation instead.
            if duration != 0 {
                e.x = (start_x * (duration - delta) + end_x * delta) / duration;
                e.z = (start_z * (duration - delta) + end_z * delta) / duration;
            }
        }
        e.anim_delay_move = 0;
        if e.exact_move_facing == 0 {
            e.dst_yaw = 1024;
        }
        if e.exact_move_facing == 1 {
            e.dst_yaw = 1536;
        }
        if e.exact_move_facing == 2 {
            e.dst_yaw = 0;
        }
        if e.exact_move_facing == 3 {
            e.dst_yaw = 512;
        }
        e.yaw = e.dst_yaw;
    }

    pub(crate) fn entity_face(
        &self,
        is_local: bool,
        e: &mut ClientEntity,
        detached_target: Option<DetachedMovementTarget>,
    ) {
        if e.turnspeed == 0 {
            return;
        }
        if let Some(target) = self.split_facing_target(e, detached_target) {
            Self::face_entity_toward(e, target);
        }
        if e.face_entity >= 32768 {
            if let Some(target) = self.split_player_facing_target(e, is_local, detached_target) {
                Self::face_entity_toward(e, target);
            }
        }
        self.face_square_target(e);
        Self::update_entity_yaw(e);
    }
}
