use super::*;

impl Client {
    pub(super) fn decode_npc_masks(&mut self, id: usize, mask: i32, buf: &mut Packet) {
        if mask & npc_update::HITMARK2 != 0 {
            self.decode_npc_hitmark(id, buf);
        }
        if mask & npc_update::ANIM != 0 {
            self.decode_npc_animation(id, buf);
        }
        if mask & npc_update::FACEENTITY != 0 {
            self.decode_npc_face_entity(id, buf);
        }
        if mask & npc_update::SAY != 0 {
            self.decode_npc_say(id, buf);
        }
        if mask & npc_update::HITMARK != 0 {
            self.decode_npc_hitmark(id, buf);
        }
        if mask & npc_update::CHANGETYPE != 0 {
            self.decode_npc_change_type(id, buf);
        }
        if mask & npc_update::SPOTANIM != 0 {
            self.decode_npc_spotanim(id, buf);
        }
        if mask & npc_update::FACESQUARE != 0 {
            self.decode_npc_face_square(id, buf);
        }
    }

    fn npc_for_update(&mut self, id: usize) -> Option<&mut ClientNpc> {
        self.npc.get_mut(id).and_then(|n| n.as_deref_mut())
    }

    fn decode_npc_hitmark(&mut self, id: usize, buf: &mut Packet) {
        let damage = buf.g1();
        let damage_type = buf.g1();
        let loop_cycle = self.loop_cycle;
        if let Some(npc) = self.npc_for_update(id) {
            npc.add_hitmark(loop_cycle, damage_type, damage);
            npc.combat_cycle = loop_cycle + 400;
            npc.health = buf.g1();
            npc.total_health = buf.g1();
        }
    }

    fn decode_npc_animation(&mut self, id: usize, buf: &mut Packet) {
        let mut anim = buf.g2();
        if anim == 65535 {
            anim = -1;
        }
        let cache = self.cache.clone();
        if let Some(npc) = self.npc_for_update(id) {
            Self::apply_npc_animation(npc, anim, buf, &cache);
        }
    }

    fn apply_npc_animation(npc: &mut ClientNpc, anim: i32, buf: &mut Packet, cache: &Cache) {
        if anim == npc.primary_anim {
            npc.primary_anim_loop = 0;
        }
        let delay = buf.g1();
        if npc.primary_anim == anim && anim != -1 {
            if (anim as usize) < cache.seqs.len() {
                let restart_mode = cache.seq(anim as usize).duplicatebehaviour;
                if restart_mode == RESTART_RESET {
                    npc.primary_anim_frame = 0;
                    npc.primary_anim_cycle = 0;
                    npc.primary_anim_delay = delay;
                    npc.primary_anim_loop = 0;
                } else if restart_mode == RESTART_RESETLOOP {
                    npc.primary_anim_loop = 0;
                }
            }
        } else if Self::should_replace_npc_animation(npc, anim, cache) {
            npc.primary_anim = anim;
            npc.primary_anim_frame = 0;
            npc.primary_anim_cycle = 0;
            npc.primary_anim_delay = delay;
            npc.primary_anim_loop = 0;
            npc.preanim_route_length = npc.route_length;
        }
    }

    fn should_replace_npc_animation(npc: &ClientNpc, anim: i32, cache: &Cache) -> bool {
        anim == -1
            || npc.primary_anim == -1
            || (anim as usize) >= cache.seqs.len()
            || (npc.primary_anim as usize) >= cache.seqs.len()
            || cache.seq(anim as usize).priority >= cache.seq(npc.primary_anim as usize).priority
    }

    fn decode_npc_face_entity(&mut self, id: usize, buf: &mut Packet) {
        let mut face_entity = buf.g2();
        if face_entity == 65535 {
            face_entity = -1;
        }
        if let Some(npc) = self.npc_for_update(id) {
            npc.face_entity = face_entity;
        }
    }

    fn decode_npc_say(&mut self, id: usize, buf: &mut Packet) {
        let message = buf.gjstr();
        if let Some(npc) = self.npc_for_update(id) {
            npc.chat_message = Some(message);
            npc.chat_timer = 100;
        }
    }

    fn decode_npc_change_type(&mut self, id: usize, buf: &mut Packet) {
        let type_id = buf.g2();
        let cache = self.cache.clone();
        if let Some(npc) = self.npc_for_update(id) {
            if type_id >= 0 && (type_id as usize) < cache.npcs.len() {
                let r#type = cache.npc(type_id as usize);
                npc.r#type = Some(type_id as usize);
                npc.size = r#type.size;
                npc.turnspeed = r#type.turnspeed;
                npc.walkanim = r#type.walkanim;
                npc.walkanim_b = r#type.walkanim_b;
                npc.walkanim_r = r#type.walkanim_r;
                npc.walkanim_l = r#type.walkanim_l;
                npc.readyanim = r#type.readyanim;
            } else {
                npc.r#type = None;
            }
        }
    }

    fn decode_npc_spotanim(&mut self, id: usize, buf: &mut Packet) {
        let spotanim_id = buf.g2();
        let info = buf.g4();
        let loop_cycle = self.loop_cycle;
        if let Some(npc) = self.npc_for_update(id) {
            npc.spotanim_id = spotanim_id;
            npc.spotanim_height = info >> 16;
            npc.spotanim_last_cycle = loop_cycle + (info & 0xffff);
            npc.spotanim_frame = 0;
            npc.spotanim_cycle = 0;
            if npc.spotanim_last_cycle > loop_cycle {
                npc.spotanim_frame = -1;
            }
            if spotanim_id == 65535 {
                npc.spotanim_id = -1;
            }
        }
    }

    fn decode_npc_face_square(&mut self, id: usize, buf: &mut Packet) {
        let x = buf.g2();
        let z = buf.g2();
        if let Some(npc) = self.npc_for_update(id) {
            npc.face_square_x = x;
            npc.face_square_z = z;
        }
    }
}
