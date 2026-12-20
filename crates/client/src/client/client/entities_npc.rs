// Focused Client implementation slice.
use super::*;

#[path = "entities_npc/decode.rs"]
mod decode;
#[path = "entities_npc/zone.rs"]
mod zone;

impl Client {
    pub(crate) fn get_npc_pos(&mut self, buf: &mut Packet, size: i32) {
        self.entity_removal_count = 0;
        self.entity_update_count = 0;

        self.get_npc_pos_old_vis(buf);
        self.get_npc_pos_new_vis(buf, size);
        self.get_npc_pos_extended(buf);

        for i in 0..self.entity_removal_count as usize {
            let Some(index) = self.entity_removal_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            if let Some(npc) = self.npc.get(index).and_then(|n| n.as_ref()) {
                if npc.cycle != self.loop_cycle {
                    set_slot(&mut self.npc, index, MAX_NPC_COUNT, None);
                }
            }
        }

        if buf.pos != size as usize {
            // TS throws here; the tcpIn catch reports T2 and logs out
            eprintln!(
                "T2 - {} size mismatch in getnpcpos - pos:{} psize:{}",
                self.login_user, buf.pos, size
            );
            self.protocol_logout("T2");
            return;
        }

        for i in 0..self.npc_count as usize {
            let Some(index) = self.npc_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            if self.npc.get(index).is_none_or(|n| n.is_none()) {
                eprintln!(
                    "T2 - {} null entry in npc list - pos:{} size:{}",
                    self.login_user, i, self.npc_count
                );
                self.protocol_logout("T2");
                return;
            }
        }
    }

    pub(crate) fn get_npc_pos_old_vis(&mut self, buf: &mut Packet) {
        buf.gbit_start();

        let count = buf.gbit(8);
        self.removal_npcs_from(count);
        if count > self.npc_count {
            eprintln!("T2 - {} Too many npcs", self.login_user);
            self.protocol_logout("T2");
            return;
        }

        self.npc_count = 0;
        for i in 0..count as usize {
            self.decode_npc_old_vis(i, buf);
        }
    }

    fn removal_npcs_from(&mut self, count: i32) {
        if count >= self.npc_count {
            return;
        }
        for i in count as usize..self.npc_count as usize {
            let Some(id) = self.npc_ids.get(i).copied() else {
                break;
            };
            set_indexed_i32(
                &mut self.entity_removal_ids,
                self.entity_removal_count as usize,
                REMOVAL_CAPACITY,
                id,
            );
            self.entity_removal_count += 1;
        }
    }

    fn decode_npc_old_vis(&mut self, i: usize, buf: &mut Packet) {
        let Some(index) = self.npc_ids.get(i).copied() else {
            return;
        };
        let index = index as usize;
        if buf.gbit(1) == 0 {
            self.retain_npc(index);
            return;
        }
        match buf.gbit(2) {
            0 => {
                self.retain_npc(index);
                self.mark_npc_update(index);
            }
            1 => {
                self.retain_npc(index);
                let walk_dir = buf.gbit(3);
                if let Some(npc) = self.npc.get_mut(index).and_then(|n| n.as_mut()) {
                    npc.move_code(&self.cache, false, walk_dir);
                }
                self.read_npc_extended_update(index, buf);
            }
            2 => {
                self.retain_npc(index);
                let walk_dir = buf.gbit(3);
                if let Some(npc) = self.npc.get_mut(index).and_then(|n| n.as_mut()) {
                    npc.move_code(&self.cache, true, walk_dir);
                }
                let run_dir = buf.gbit(3);
                if let Some(npc) = self.npc.get_mut(index).and_then(|n| n.as_mut()) {
                    npc.move_code(&self.cache, true, run_dir);
                }
                self.read_npc_extended_update(index, buf);
            }
            _ => {
                set_indexed_i32(
                    &mut self.entity_removal_ids,
                    self.entity_removal_count as usize,
                    REMOVAL_CAPACITY,
                    index as i32,
                );
                self.entity_removal_count += 1;
            }
        }
    }

    fn retain_npc(&mut self, index: usize) {
        set_indexed_i32(
            &mut self.npc_ids,
            self.npc_count as usize,
            MAX_NPC_COUNT,
            index as i32,
        );
        self.npc_count += 1;
        if let Some(npc) = self.npc.get_mut(index).and_then(|n| n.as_mut()) {
            npc.cycle = self.loop_cycle;
        }
    }

    fn mark_npc_update(&mut self, index: usize) {
        self.mark_update(index);
    }

    fn read_npc_extended_update(&mut self, index: usize, buf: &mut Packet) {
        if buf.gbit(1) == 1 {
            self.mark_npc_update(index);
        }
    }

    pub(crate) fn get_npc_pos_new_vis(&mut self, buf: &mut Packet, size: i32) {
        while buf.bit_pos + 21 < (size as usize) * 8 {
            let index = buf.gbit(14);
            if index == 16383 {
                break;
            }
            let index = index as usize;
            ensure_slot(&mut self.npc, index, MAX_NPC_COUNT, || {
                Box::new(ClientNpc::default())
            });
            self.retain_npc(index);
            self.set_npc_type_from_bits(index, buf);
            self.move_new_npc(index, buf);
            self.read_npc_extended_update(index, buf);
        }
        buf.gbit_end();
    }

    fn set_npc_type_from_bits(&mut self, index: usize, buf: &mut Packet) {
        let type_id = buf.gbit(11);
        if let Some(npc) = self.npc.get_mut(index).and_then(|n| n.as_mut()) {
            if type_id >= 0 && (type_id as usize) < self.cache.npcs.len() {
                let r#type = self.cache.npc(type_id as usize);
                npc.r#type = Some(type_id as usize);
                npc.size = r#type.size;
                npc.turnspeed = r#type.turnspeed;
                npc.walkanim = r#type.walkanim;
                npc.walkanim_b = r#type.walkanim_b;
                // Java `Client.java` 1929-1930: names copy straight across;
                // `route_move` selects them with the Java yaw ranges.
                npc.walkanim_r = r#type.walkanim_r;
                npc.walkanim_l = r#type.walkanim_l;
                npc.readyanim = r#type.readyanim;
            } else {
                npc.r#type = None;
            }
        }
    }

    fn move_new_npc(&mut self, index: usize, buf: &mut Packet) {
        let mut dx = buf.gbit(5);
        if dx > 15 {
            dx -= 32;
        }
        let mut dz = buf.gbit(5);
        if dz > 15 {
            dz -= 32;
        }
        let jump = buf.gbit(1);
        if let Some(local) = &self.local_player {
            if let Some(npc) = self.npc.get_mut(index).and_then(|n| n.as_mut()) {
                npc.teleport(
                    &self.cache,
                    jump == 1,
                    local.route_x[0] + dx,
                    local.route_z[0] + dz,
                );
            }
        }
    }

    pub(crate) fn get_npc_pos_extended(&mut self, buf: &mut Packet) {
        for i in 0..self.entity_update_count as usize {
            let Some(id) = self.entity_update_ids.get(i).copied() else {
                break;
            };
            let id = id as usize;
            if self.npc.get(id).is_none_or(|n| n.is_none()) {
                continue;
            }
            let mask = buf.g1();
            self.decode_npc_masks(id, mask, buf);
        }
    }

    pub(crate) fn zone_packet(&mut self, buf: &mut Packet, opcode: i32) {
        let pos = buf.g1();
        let x = self.zone_update_x + ((pos >> 4) & 0x7);
        let z = self.zone_update_z + (pos & 0x7);
        self.decode_zone_opcode(opcode, buf, x, z);
    }
}
