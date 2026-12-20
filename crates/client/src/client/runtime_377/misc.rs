//! Miscellaneous operation handlers for revision 377: varp/stat/energy,
//! messages, friends, chat filters, sounds, midi, camera, hints, and other
//! state updates that do not fit the zone/interface/inventory/actor groups.
use super::appearance::text_377;
use super::*;
use crate::client::packet_377::HintArrow377;

impl Client {
    /// Apply a miscellaneous operation. Returns `Some(publication)` when the
    /// operation produced a publication that should be returned early, or
    /// `None` to continue with the accumulated publication.
    pub(super) fn apply_misc_377(
        &mut self,
        operation: &O<'_>,
        p: &mut R289Publication,
    ) -> Option<Option<R289Publication>> {
        if let Some(early) = self.apply_misc_state_377(operation, p) {
            return Some(early);
        }
        if let Some(early) = self.apply_misc_social_377(operation, p) {
            return Some(early);
        }
        if let Some(early) = self.apply_misc_audio_377(operation, p) {
            return Some(early);
        }
        if let Some(early) = self.apply_misc_camera_377(operation, p) {
            return Some(early);
        }
        None
    }

    /// Handle state operations: varp, stats, energy, weight, pid, reset,
    /// logout, player options, minimap, multiway, map flag.
    /// Returns `Some(Some(pub))` for early-return operations, `Some(None)`
    /// for logout, `None` when not handled.
    fn apply_misc_state_377(
        &mut self,
        operation: &O<'_>,
        p: &mut R289Publication,
    ) -> Option<Option<R289Publication>> {
        if let Some(early) = self.apply_misc_varp_377(operation) {
            return Some(early);
        }
        if let Some(early) = self.apply_misc_state_basic_377(operation, p) {
            return Some(early);
        }
        self.apply_misc_state_misc_377(operation, p)
    }

    /// Handle varp operations (feature-gated).
    fn apply_misc_varp_377(&mut self, operation: &O<'_>) -> Option<Option<R289Publication>> {
        match operation {
            #[cfg(feature = "scenario-observe")]
            O::Varp { id, value, form } => Some(Some(self.apply_varp_289(*id, *value, *form))),
            #[cfg(not(feature = "scenario-observe"))]
            O::Varp { id, value } => Some(Some(self.apply_varp_289(*id, *value))),
            O::VarpSync => Some(Some(self.apply_varp_sync_289())),
            _ => None,
        }
    }

    /// Handle basic state operations: stats, energy, weight, pid, reset, logout.
    fn apply_misc_state_basic_377(
        &mut self,
        operation: &O<'_>,
        p: &mut R289Publication,
    ) -> Option<Option<R289Publication>> {
        match operation {
            O::UpdateStat {
                stat,
                level,
                experience,
            } => {
                self.apply_update_stat_289(*stat, *experience, *level);
                p.stat = true;
            }
            O::RunEnergy(value) => {
                if self.active_icon == 12 {
                    self.redraw_side = true;
                }
                self.runenergy = *value;
                p.stat = true;
            }
            O::RunWeight(value) => {
                if self.active_icon == 12 {
                    self.redraw_side = true;
                }
                self.runweight = *value;
                p.stat = true;
            }
            O::UpdatePid { members, slot } => {
                self.members_account = *members;
                self.self_slot = *slot;
            }
            O::ResetAnims => self.reset_all_anims(p),
            O::Logout => {
                self.server_logout();
                return Some(None);
            }
            _ => return None,
        }
        None
    }

    /// Handle misc state operations: player options, minimap, multiway, map flag, reboot.
    fn apply_misc_state_misc_377(
        &mut self,
        operation: &O<'_>,
        p: &mut R289Publication,
    ) -> Option<Option<R289Publication>> {
        match operation {
            O::PlayerOption {
                index,
                text,
                priority,
            } => self.apply_player_option(*index, text, *priority),
            O::MinimapToggle(value) => self.minimap_state = *value,
            // Java 377 Client.java:7727-7732, SET_MULTIWAY is an unsigned byte.
            O::Multiway(value) => self.in_multizone = *value,
            O::UnsetMapFlag => {
                self.minimap_flag_x = 0;
                self.try_move_path.clear();
                p.map_flag = true;
            }
            O::RebootTimer { ticks } => self.reboot_timer = ticks * 30,
            _ => return None,
        }
        None
    }

    /// Handle social operations: messages, last login, friends, private
    /// messages, ignore list, friend list, chat filter.
    fn apply_misc_social_377(
        &mut self,
        operation: &O<'_>,
        p: &mut R289Publication,
    ) -> Option<Option<R289Publication>> {
        match operation {
            O::MessageGame(bytes) => {
                let before = self.chat_seq;
                self.apply_message_game_text_289(&text_377(bytes));
                p.chat = self.chat_seq != before;
            }
            O::LastLogin(info) => self.apply_last_login(info, p),
            O::Friend { name, world } => {
                let before = self.chat_seq;
                self.update_friend_377_289(*name, *world);
                p.iface = true;
                p.chat = self.chat_seq != before;
            }
            O::PrivateMessage {
                from,
                message_id,
                staff_level,
                packed_body,
            } => self.apply_private_message(*from, *message_id, *staff_level, packed_body, p),
            O::IgnoreList(names) => {
                self.ignore_count = names.iter().len() as i32;
                for (slot, hash) in self.ignore_userhash.iter_mut().zip(names.iter()) {
                    *slot = hash;
                }
            }
            O::FriendListLoaded(value) => {
                self.friend_server_status = *value;
                self.redraw_side = true;
            }
            O::ChatFilter {
                public,
                private,
                trade,
            } => {
                self.chat_public_mode = *public;
                self.chat_private_mode = *private;
                self.chat_trade_mode = *trade;
                self.redraw_chat = true;
                self.redraw_chat_mode = true;
            }
            _ => return None,
        }
        None
    }

    /// Handle audio operations: synth sound, midi song, midi jingle.
    fn apply_misc_audio_377(
        &mut self,
        operation: &O<'_>,
        _p: &mut R289Publication,
    ) -> Option<Option<R289Publication>> {
        match operation {
            O::SynthSound {
                sound,
                loops,
                delay,
            } => self.apply_synth_sound(*sound, *loops, *delay),
            O::MidiSong(song) => self.apply_midi_song(*song),
            O::MidiJingle { song, delay } => self.apply_midi_jingle(*song, *delay),
            _ => return None,
        }
        None
    }

    /// Handle camera and hint operations.
    fn apply_misc_camera_377(
        &mut self,
        operation: &O<'_>,
        p: &mut R289Publication,
    ) -> Option<Option<R289Publication>> {
        match operation {
            O::CameraMoveTo(target) => self.apply_camera_move_to(target, p),
            O::CameraLookAt(target) => self.apply_camera_look_at(target, p),
            O::CameraShake {
                axis,
                jitter,
                amplitude,
                rate,
            } => self.apply_camera_shake(*axis, *jitter, *amplitude, *rate, p),
            O::CameraReset => {
                self.cinema_cam = false;
                self.cam_shake.fill(false);
                p.camera = true;
            }
            O::Hint(hint) => self.apply_hint(hint, p),
            _ => return None,
        }
        None
    }

    /// Reset primary animations on all players and NPCs.
    fn reset_all_anims(&mut self, p: &mut R289Publication) {
        for player in self.players.iter_mut().flatten() {
            player.primary_anim = -1;
        }
        if let Some(local) = &mut self.local_player {
            local.primary_anim = -1;
        }
        for npc in self.npc.iter_mut().flatten() {
            npc.primary_anim = -1;
        }
        p.player = true;
        p.npc = true;
    }

    /// Java Client.java:7626-7642 stores metadata, never opens a modal.
    fn apply_last_login(
        &mut self,
        info: &crate::client::packet_377::LastLogin377,
        p: &mut R289Publication,
    ) {
        self.last_login_ip = info.last_address;
        self.days_since_login = info.current_day - info.previous_login_day;
        self.days_since_recovery_change = info.current_day - info.recovery_change_day;
        self.last_login_message_count = info.unread_messages;
        self.members_warning = info.members_days;
        self.last_login_dns_display = None;
        self.set_last_login_377(Some(crate::client::packet_377::LastLogin377 {
            days_since_password_change: info.days_since_password_change,
            field371: info.field371,
            unused_word: info.unused_word,
            field504: info.field504,
            current_day: info.current_day,
            unread_messages: info.unread_messages,
            previous_login_day: info.previous_login_day,
            members_days: info.members_days,
            last_address: info.last_address,
            recovery_change_day: info.recovery_change_day,
            unused_byte: info.unused_byte,
        }));
        p.iface = true;
    }

    /// Java Client.java:7918-7959, staff 3 bypasses WordFilter.
    fn apply_private_message(
        &mut self,
        from: i64,
        message_id: i32,
        staff_level: i32,
        packed_body: &[u8],
        p: &mut R289Publication,
    ) {
        let duplicate = self.private_message_ids.contains(&message_id);
        let ignored =
            staff_level <= 1 && self.ignore_userhash[..self.ignore_count as usize].contains(&from);
        if duplicate || ignored || self.chat_disabled != 0 {
            return;
        }
        self.private_message_ids[self.private_message_count as usize] = message_id;
        self.private_message_count = (self.private_message_count + 1) % 100;
        let text = WordPack::unpack_bytes(packed_body);
        let text = if staff_level == 3 {
            text
        } else {
            WordFilter::filter(&text)
        };
        let sender = JString::to_screen_name(&JString::to_raw_username(from));
        match staff_level {
            2 | 3 => self.add_chat(7, &text, &format!("@cr2@{sender}")),
            1 => self.add_chat(7, &text, &format!("@cr1@{sender}")),
            _ => self.add_chat(3, &text, &sender),
        }
        p.chat = true;
    }

    /// Set a player option (1..=5), storing `None` for the text "null".
    fn apply_player_option(&mut self, index: i32, text: &[u8], priority: i32) {
        if (1..=5).contains(&index) {
            let text = text_377(text);
            self.player_op[(index - 1) as usize] =
                (!text.eq_ignore_ascii_case("null")).then_some(text);
            self.player_op_priority[(index - 1) as usize] = priority == 0;
        }
    }

    /// Java Client.java:7303-7323. 65535 bypasses lowmem/mute.
    fn apply_synth_sound(&mut self, sound: i32, loops: i32, delay: i32) {
        if self.wave_count < 50 && (delay == 65535 || self.wave_enabled && !self.config.lowmem) {
            let slot = self.wave_count as usize;
            self.wave_ids[slot] = if delay == 65535 {
                i32::from(sound as i16)
            } else {
                sound
            };
            self.wave_loops[slot] = loops;
            self.wave_delay[slot] = if delay == 65535 {
                0
            } else {
                delay + self.jagfx.delays[sound as usize]
            };
            self.wave_count += 1;
        }
    }

    /// Start a new midi song when idle and not lowmem.
    fn apply_midi_song(&mut self, song: i32) {
        if self.next_midi_song != song
            && self.midi_active
            && !self.config.lowmem
            && self.next_music_delay == 0
        {
            self.midi_song = song;
            self.midi_fading = true;
            if let Some(od) = &mut self.on_demand {
                od.request(2, song);
            }
        }
        self.next_midi_song = song;
    }

    /// Java Client.java:7424-7435 leaves the background song intact.
    fn apply_midi_jingle(&mut self, song: i32, delay: i32) {
        if self.midi_active && !self.config.lowmem {
            self.midi_song = song;
            self.midi_fading = false;
            if let Some(od) = &mut self.on_demand {
                od.request(2, song);
            }
            self.next_music_delay = delay;
        }
    }

    /// Java Client.java:8349-8364. The existing logic-cycle camera pass
    /// (4701-4792) interpolates when acceleration is below 100.
    fn apply_camera_move_to(
        &mut self,
        target: &crate::client::packet_377::CameraTarget377,
        p: &mut R289Publication,
    ) {
        self.cinema_cam = true;
        self.cam_move_to_lx = target.x;
        self.cam_move_to_lz = target.z;
        self.cam_move_to_hei = target.height;
        self.cam_move_to_rate = target.rate;
        self.cam_move_to_rate2 = target.acceleration;
        if target.acceleration >= 100 {
            self.cam_x = target.x * 128 + 64;
            self.cam_z = target.z * 128 + 64;
            self.cam_y = get_av_h(
                &self.groundh,
                &self.mapl,
                self.cam_x,
                self.cam_z,
                self.minusedlevel,
            ) - target.height;
        }
        p.camera = true;
    }

    /// Java Client.java:7538-7565: integer distance, angle truncation,
    /// 11-bit masking, then the pitch clamp, in that order.
    fn apply_camera_look_at(
        &mut self,
        target: &crate::client::packet_377::CameraTarget377,
        p: &mut R289Publication,
    ) {
        self.cinema_cam = true;
        self.cam_look_at_lx = target.x;
        self.cam_look_at_lz = target.z;
        self.cam_look_at_hei = target.height;
        self.cam_look_at_rate = target.rate;
        self.cam_look_at_rate2 = target.acceleration;
        if target.acceleration >= 100 {
            let x = target.x * 128 + 64;
            let z = target.z * 128 + 64;
            let y = get_av_h(&self.groundh, &self.mapl, x, z, self.minusedlevel) - target.height;
            let dx = x - self.cam_x;
            let dy = y - self.cam_y;
            let dz = z - self.cam_z;
            let distance = f64::sqrt((dx * dx + dz * dz) as f64) as i32;
            self.cam_pitch =
                (((dy as f64).atan2(distance as f64) * 325.949) as i32 & 0x7ff).clamp(128, 383);
            self.cam_yaw = ((dx as f64).atan2(dz as f64) * -325.949) as i32 & 0x7ff;
        }
        p.camera = true;
    }

    /// Java Client.java:7778-7791. Decode checks the five-slot axis before
    /// application; drawScene applies jitter to the eye only.
    fn apply_camera_shake(
        &mut self,
        axis: i32,
        jitter: i32,
        amplitude: i32,
        rate: i32,
        p: &mut R289Publication,
    ) {
        let axis = axis as usize;
        self.cam_shake[axis] = true;
        self.cam_shake_axis[axis] = jitter;
        self.cam_shake_ran[axis] = amplitude;
        self.cam_shake_amp[axis] = rate;
        self.cam_shake_cycle[axis] = 0;
        p.camera = true;
    }

    /// Apply a hint arrow: npc, player, tile (with kind-based offset), or
    /// generic kind.
    fn apply_hint(&mut self, hint: &HintArrow377, p: &mut R289Publication) {
        match hint {
            HintArrow377::Npc { slot, .. } => {
                self.hint_type = 1;
                self.hint_npc = *slot;
            }
            HintArrow377::Player { slot, .. } => {
                self.hint_type = 10;
                self.hint_player = *slot;
            }
            HintArrow377::Tile { kind, x, z, height } => {
                (self.hint_offset_x, self.hint_offset_z) = match kind {
                    2 => (64, 64),
                    3 => (0, 64),
                    4 => (128, 64),
                    5 => (64, 0),
                    6 => (64, 128),
                    _ => unreachable!(),
                };
                self.hint_type = 2;
                self.hint_tile_x = *x;
                self.hint_tile_z = *z;
                self.hint_height = *height;
            }
            HintArrow377::Other { kind, .. } => self.hint_type = *kind,
        }
        p.world = true;
    }
}
