// Focused Client implementation slice.
use super::*;

#[path = "entities/decode.rs"]
mod decode;

impl Client {
    pub(crate) fn get_player_pos(&mut self, buf: &mut Packet, size: i32) {
        self.entity_removal_count = 0;
        self.entity_update_count = 0;

        self.get_player_pos_local(buf);
        self.get_player_pos_old_vis(buf);
        self.get_player_pos_new_vis(buf, size);
        self.get_player_pos_extended(buf);

        for i in 0..self.entity_removal_count as usize {
            let Some(index) = self.entity_removal_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            if let Some(player) = self.players.get(index).and_then(|p| p.as_ref()) {
                if player.cycle != self.loop_cycle {
                    set_slot(&mut self.players, index, MAX_PLAYER_COUNT, None);
                }
            }
        }

        if buf.pos != size as usize {
            // TS throws here; the tcpIn catch reports T2 and logs out
            eprintln!(
                "T2 - Error packet size mismatch in getplayer pos:{} psize:{}",
                buf.pos, size
            );
            self.protocol_logout("T2");
            return;
        }

        for i in 0..self.player_count as usize {
            let Some(index) = self.player_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            if self.players.get(index).is_none_or(|p| p.is_none()) {
                eprintln!(
                    "T2 - {} null entry in pl list - pos:{} size:{}",
                    self.login_user, i, self.player_count
                );
                self.protocol_logout("T2");
                return;
            }
        }
    }

    pub(crate) fn get_player_pos_local(&mut self, buf: &mut Packet) {
        buf.gbit_start();

        if buf.gbit(1) == 0 {
            return;
        }
        match buf.gbit(2) {
            0 => self.mark_entity_update(LOCAL_PLAYER_INDEX as usize),
            1 => {
                let walk_dir = buf.gbit(3);
                if let Some(local) = self.local_player.as_mut() {
                    local.move_code(&self.cache, false, walk_dir);
                }
                self.read_local_extended_update(buf);
            }
            2 => {
                self.move_local_player(buf, true);
                self.read_local_extended_update(buf);
            }
            3 => {
                self.teleport_local_player(buf);
                self.read_local_extended_update(buf);
            }
            _ => {}
        }
    }

    fn move_local_player(&mut self, buf: &mut Packet, run: bool) {
        let walk_dir = buf.gbit(3);
        if let Some(local) = self.local_player.as_mut() {
            local.move_code(&self.cache, run, walk_dir);
        }
        if run {
            let run_dir = buf.gbit(3);
            if let Some(local) = self.local_player.as_mut() {
                local.move_code(&self.cache, true, run_dir);
            }
        }
    }

    fn teleport_local_player(&mut self, buf: &mut Packet) {
        self.minusedlevel = buf.gbit(2);
        let local_x = buf.gbit(7);
        let local_z = buf.gbit(7);
        let jump = buf.gbit(1);
        if let Some(local) = self.local_player.as_mut() {
            local.teleport(&self.cache, jump == 1, local_x, local_z);
        }
    }

    fn read_local_extended_update(&mut self, buf: &mut Packet) {
        if buf.gbit(1) == 1 {
            self.mark_entity_update(LOCAL_PLAYER_INDEX as usize);
        }
    }

    fn mark_entity_update(&mut self, index: usize) {
        self.mark_update(index);
    }

    pub(crate) fn mark_update(&mut self, index: usize) {
        set_indexed_i32(
            &mut self.entity_update_ids,
            self.entity_update_count as usize,
            MAX_PLAYER_COUNT,
            index as i32,
        );
        self.entity_update_count += 1;
    }

    pub(crate) fn get_player_pos_old_vis(&mut self, buf: &mut Packet) {
        let count = buf.gbit(8);
        self.removal_players_from(count);
        if count > self.player_count {
            eprintln!("T2 - {} Too many players", self.login_user);
            self.protocol_logout("T2");
            return;
        }

        self.player_count = 0;
        for i in 0..count as usize {
            self.decode_player_old_vis(i, buf);
        }
    }

    fn removal_players_from(&mut self, count: i32) {
        if count >= self.player_count {
            return;
        }
        for i in count as usize..self.player_count as usize {
            let Some(id) = self.player_ids.get(i).copied() else {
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

    fn decode_player_old_vis(&mut self, i: usize, buf: &mut Packet) {
        let Some(index) = self.player_ids.get(i).copied() else {
            return;
        };
        let index = index as usize;
        if buf.gbit(1) == 0 {
            self.retain_player(index);
            return;
        }
        match buf.gbit(2) {
            0 => {
                self.retain_player(index);
                self.mark_entity_update(index);
            }
            1 => {
                self.retain_player(index);
                let walk_dir = buf.gbit(3);
                if let Some(player) = self.players.get_mut(index).and_then(|p| p.as_mut()) {
                    player.move_code(&self.cache, false, walk_dir);
                }
                self.read_extended_update(index, buf);
            }
            2 => {
                self.retain_player(index);
                let walk_dir = buf.gbit(3);
                if let Some(player) = self.players.get_mut(index).and_then(|p| p.as_mut()) {
                    player.move_code(&self.cache, true, walk_dir);
                }
                let run_dir = buf.gbit(3);
                if let Some(player) = self.players.get_mut(index).and_then(|p| p.as_mut()) {
                    player.move_code(&self.cache, true, run_dir);
                }
                self.read_extended_update(index, buf);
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

    fn retain_player(&mut self, index: usize) {
        set_indexed_i32(
            &mut self.player_ids,
            self.player_count as usize,
            MAX_PLAYER_COUNT,
            index as i32,
        );
        self.player_count += 1;
        if let Some(player) = self.players.get_mut(index).and_then(|p| p.as_mut()) {
            player.cycle = self.loop_cycle;
        }
    }

    fn read_extended_update(&mut self, index: usize, buf: &mut Packet) {
        if buf.gbit(1) == 1 {
            self.mark_entity_update(index);
        }
    }

    pub(crate) fn get_player_pos_new_vis(&mut self, buf: &mut Packet, size: i32) {
        while buf.bit_pos + 10 < (size as usize) * 8 {
            let index = buf.gbit(11);
            if index == 2047 {
                break;
            }
            let index = index as usize;
            self.restore_player_appearance(index);
            self.retain_player(index);
            self.move_new_player(index, buf);
            self.read_extended_update(index, buf);
        }
        buf.gbit_end();
    }

    fn restore_player_appearance(&mut self, index: usize) {
        if index >= MAX_PLAYER_COUNT {
            return;
        }
        if self.players.get(index).is_none_or(|p| p.is_none()) {
            ensure_slot(&mut self.players, index, MAX_PLAYER_COUNT, || {
                Box::new(ClientPlayer::default())
            });
            if let Some(appearance) =
                take_slot(&mut self.player_appearance_buffer, index, MAX_PLAYER_COUNT)
            {
                if let Some(player) = self.players.get_mut(index).and_then(|p| p.as_mut()) {
                    let mut appearance = appearance;
                    appearance.pos = 0;
                    player.set_appearance(&mut appearance, &self.cache);
                    set_slot(
                        &mut self.player_appearance_buffer,
                        index,
                        MAX_PLAYER_COUNT,
                        Some(appearance),
                    );
                }
            }
        }
    }

    fn move_new_player(&mut self, index: usize, buf: &mut Packet) {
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
            if let Some(player) = self.players.get_mut(index).and_then(|p| p.as_mut()) {
                player.teleport(
                    &self.cache,
                    jump == 1,
                    local.route_x[0] + dx,
                    local.route_z[0] + dz,
                );
            }
        }
    }

    pub(crate) fn get_player_pos_extended(&mut self, buf: &mut Packet) {
        for i in 0..self.entity_update_count as usize {
            let Some(index) = self.entity_update_ids.get(i).copied() else {
                break;
            };
            let index = index as usize;
            if self.players.get(index).is_none_or(|p| p.is_none()) {
                continue;
            }

            let mut mask = buf.g1();
            if mask & player_update::BIG_UPDATE != 0 {
                mask = mask.wrapping_add(buf.g1() << 8);
            }

            self.get_player_pos_decode_extended(index, mask, buf);
        }
    }

    pub(crate) fn get_player_pos_decode_extended(
        &mut self,
        index: usize,
        mask: i32,
        buf: &mut Packet,
    ) {
        self.decode_extended_masks(index, mask, buf);
    }
}
