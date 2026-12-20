// Focused Client implementation slice.
use super::super::*;

impl Client {
    pub(super) fn dispatch_274_audio_zone(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        if self.dispatch_274_audio(ptype, payload) {
            return true;
        }
        self.dispatch_274_zone(ptype, payload)
    }

    fn dispatch_274_audio(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::VARP_SMALL => {
                self.packet_varp_small(payload);
                self.ptype = -1;
            }
            ServerProt::VARP_LARGE => {
                self.packet_varp_large(payload);
                self.ptype = -1;
            }
            ServerProt::VARP_SYNC => {
                self.packet_varp_sync();
                self.ptype = -1;
            }
            ServerProt::SYNTH_SOUND => {
                self.packet_synth_sound(payload);
                self.ptype = -1;
            }
            ServerProt::MIDI_SONG => {
                self.packet_midi_song(payload);
                self.ptype = -1;
            }
            ServerProt::MIDI_JINGLE => {
                self.packet_midi_jingle(payload);
                self.ptype = -1;
            }
            _ => return false,
        }
        true
    }

    fn dispatch_274_zone(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::UPDATE_ZONE_PARTIAL_FOLLOWS => {
                self.zone_update_x = payload.g1();
                self.zone_update_z = payload.g1();
                self.ptype = -1;
            }
            ServerProt::UPDATE_ZONE_FULL_FOLLOWS => {
                self.packet_zone_full(payload);
                self.ptype = -1;
            }
            ServerProt::UPDATE_ZONE_PARTIAL_ENCLOSED => {
                self.packet_zone_enclosed(payload);
                self.ptype = -1;
            }
            ServerProt::OBJ_COUNT
            | ServerProt::P_LOCMERGE
            | ServerProt::OBJ_REVEAL
            | ServerProt::MAP_ANIM
            | ServerProt::OBJ_DEL
            | ServerProt::OBJ_ADD
            | ServerProt::LOC_ANIM
            | ServerProt::LOC_DEL
            | ServerProt::LOC_ADD_CHANGE
            | ServerProt::MAP_PROJANIM => {
                self.zone_packet(payload, ptype);
                self.ptype = -1;
            }
            _ => return false,
        }
        true
    }

    fn packet_varp_small(&mut self, payload: &mut Packet) {
        let varp_id = payload.g2();
        let value = payload.g1b();
        grow_write(&mut self.var_serv, varp_id, value);
        if self.var.get(varp_id as usize).copied() != Some(value) {
            grow_write(&mut self.var, varp_id, value);
            // TS also calls clientVar(varpId) here (varbit/stat
            // mapping still lands with the varp task; the midi
            // clientcode 3 branch is live).
            self.client_var(varp_id);
            self.redraw_side = true;
        }
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_varp_direct(varp_id, value, VarpPacketForm::Small);
    }

    fn packet_varp_large(&mut self, payload: &mut Packet) {
        let varp_id = payload.g2();
        let value = payload.g4();
        grow_write(&mut self.var_serv, varp_id, value);
        if self.var.get(varp_id as usize).copied() != Some(value) {
            grow_write(&mut self.var, varp_id, value);
            self.client_var(varp_id);
            self.redraw_side = true;
        }
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_varp_direct(varp_id, value, VarpPacketForm::Large);
    }

    fn packet_varp_sync(&mut self) {
        // "Resetting variables to authoritative set"
        for i in 0..self.var.len() {
            if self.var_serv.get(i).copied() != Some(self.var[i]) {
                if let Some(&value) = self.var_serv.get(i) {
                    self.var[i] = value;
                } else {
                    // JS `var[i] = varServ[i]` with a missing entry
                    // stores undefined; i32 cannot, so leave 0.
                    self.var[i] = 0;
                }
                self.client_var(i as i32);
                self.redraw_side = true;
            }
        }
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_varp_sync();
    }

    fn packet_synth_sound(&mut self, payload: &mut Packet) {
        let sound_id = payload.g2();
        let loops = payload.g1();
        let delay = payload.g2();
        if self.wave_enabled && !self.config.lowmem && self.wave_count < 50 {
            let delay = delay
                + self
                    .jagfx
                    .delays
                    .get(sound_id as usize)
                    .copied()
                    .unwrap_or(0);
            self.wave_ids[self.wave_count as usize] = sound_id;
            self.wave_loops[self.wave_count as usize] = loops;
            self.wave_delay[self.wave_count as usize] = delay;
            self.wave_count += 1;
        }
    }

    fn packet_midi_song(&mut self, payload: &mut Packet) {
        let mut song_id = payload.g2();
        if song_id == 65535 {
            song_id = -1;
        }
        if self.next_midi_song != song_id
            && self.midi_active
            && !self.config.lowmem
            && self.next_music_delay == 0
        {
            self.midi_song = song_id;
            self.midi_fading = true;
            if let Some(od) = &mut self.on_demand {
                od.request(2, self.midi_song);
            }
        }
        self.next_midi_song = song_id;
    }

    fn packet_midi_jingle(&mut self, payload: &mut Packet) {
        let jingle_id = payload.g2();
        let delay = payload.g2();
        if self.midi_active && !self.config.lowmem {
            self.midi_song = jingle_id;
            self.midi_fading = false;
            if let Some(od) = &mut self.on_demand {
                od.request(2, self.midi_song);
            }
            self.next_music_delay = delay;
        }
    }

    fn packet_zone_full(&mut self, payload: &mut Packet) {
        self.zone_update_x = payload.g1();
        self.zone_update_z = payload.g1();
        // TS 7075-7096: null every groundObj cell in the 8x8 zone on
        // minusedlevel and expire loc changes inside it. The zone
        // origin comes from the packet, so cells outside 0..SIZE are
        // skipped (the TS array would grow; the Rust one bounds-checks).
        for x in self.zone_update_x..self.zone_update_x + 8 {
            for z in self.zone_update_z..self.zone_update_z + 8 {
                if (0..BuildArea::SIZE).contains(&x)
                    && (0..BuildArea::SIZE).contains(&z)
                    && self.ground_obj.take(self.minusedlevel, x, z).is_some()
                {
                    self.show_object(x, z);
                }
            }
        }
        let mut node = self.loc_changes.head();
        while let Some(loc) = node {
            if loc.x >= self.zone_update_x
                && loc.x < self.zone_update_x + 8
                && loc.z >= self.zone_update_z
                && loc.z < self.zone_update_z + 8
                && loc.level == self.minusedlevel
            {
                loc.end_time = 0;
            }
            node = self.loc_changes.next_node();
        }
    }

    fn packet_zone_enclosed(&mut self, payload: &mut Packet) {
        self.zone_update_x = payload.g1();
        self.zone_update_z = payload.g1();
        // TS loop bound is `in.pos < psize`. Over the socket `in` is
        // the 5000-byte alloc, so use psize when it is the frame size.
        let end = self.inbound_end(payload);
        while payload.pos < end {
            let opcode = payload.g1();
            self.zone_packet(payload, opcode);
        }
    }
}
