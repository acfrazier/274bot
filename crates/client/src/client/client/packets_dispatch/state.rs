// Focused Client implementation slice.
use super::super::*;

impl Client {
    pub(super) fn dispatch_274_state_a(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::CAM_LOOKAT => {
                self.apply_cam_lookat(payload);
                self.ptype = -1;
            }
            ServerProt::CAM_SHAKE => {
                self.apply_cam_shake(payload);
                self.ptype = -1;
            }
            ServerProt::CAM_MOVETO => {
                self.apply_cam_moveto(payload);
                self.ptype = -1;
            }
            ServerProt::CAM_RESET => {
                self.apply_cam_reset(payload);
                self.ptype = -1;
            }
            ServerProt::NPC_INFO => {
                self.get_npc_pos(payload, self.psize);
                self.ptype = -1;
            }
            ServerProt::PLAYER_INFO => {
                self.get_player_pos(payload, self.psize);
                self.awaiting_player_info = false;
                self.ptype = -1;
            }
            ServerProt::MESSAGE_GAME => {
                self.apply_message_game(payload);
                self.ptype = -1;
            }
            ServerProt::UPDATE_IGNORELIST => {
                self.apply_update_ignorelist(payload, self.psize);
                self.ptype = -1;
            }
            ServerProt::CHAT_FILTER_SETTINGS => {
                self.apply_chat_filter_settings(payload);
                self.ptype = -1;
            }
            _ => return false,
        }
        true
    }

    pub(super) fn dispatch_274_state_b(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::MESSAGE_PRIVATE => {
                self.apply_message_private(payload, self.psize);
                self.ptype = -1;
            }
            ServerProt::FRIENDLIST_LOADED => {
                self.apply_friendlist_loaded(payload);
                self.ptype = -1;
            }
            ServerProt::UPDATE_FRIENDLIST => {
                self.apply_update_friendlist(payload);
                self.ptype = -1;
            }
            ServerProt::UNSET_MAP_FLAG => {
                self.minimap_flag_x = 0;
                self.try_move_path.clear();
                self.ptype = -1;
            }
            ServerProt::UPDATE_RUNWEIGHT => {
                self.apply_update_runweight(payload);
                self.ptype = -1;
            }
            ServerProt::HINT_ARROW => {
                self.apply_hint_arrow(payload);
                self.ptype = -1;
            }
            ServerProt::UPDATE_REBOOT_TIMER => {
                self.apply_update_reboot_timer(payload);
                self.ptype = -1;
            }
            _ => return self.dispatch_274_state_b_extra(ptype, payload),
        }
        true
    }

    fn dispatch_274_state_b_extra(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::UPDATE_RUNENERGY => {
                self.packet_run_energy(payload);
                self.ptype = -1;
            }
            ServerProt::RESET_ANIMS => {
                self.packet_reset_anims();
                self.ptype = -1;
            }
            ServerProt::LAST_LOGIN_INFO => {
                self.packet_last_login_info(payload);
                self.ptype = -1;
            }
            _ => return false,
        }
        true
    }

    pub(super) fn dispatch_274_state_c(&mut self, ptype: i32, payload: &mut Packet) -> bool {
        match ptype {
            ServerProt::UPDATE_STAT => {
                self.packet_update_stat(payload);
                self.ptype = -1;
            }
            ServerProt::P_COUNTDIALOG => {
                self.apply_p_countdialog();
                self.ptype = -1;
            }
            ServerProt::SET_MULTIWAY => {
                self.apply_set_multiway(payload);
                self.ptype = -1;
            }
            ServerProt::MINIMAP_TOGGLE => {
                self.apply_minimap_toggle(payload);
                self.ptype = -1;
            }
            ServerProt::UPDATE_PID => {
                self.self_slot = payload.g2();
                self.members_account = payload.g1();
                self.ptype = -1;
            }
            ServerProt::SET_PLAYER_OP => {
                self.packet_set_player_op(payload);
                self.ptype = -1;
            }
            ServerProt::LOGOUT => {
                self.server_logout();
                self.ptype = -1;
            }
            _ => return false,
        }
        true
    }

    fn packet_run_energy(&mut self, payload: &mut Packet) {
        if self.active_icon == 12 {
            self.redraw_side = true;
        }
        self.runenergy = payload.g1();
    }

    fn packet_reset_anims(&mut self) {
        for player in self.players.iter_mut().flatten() {
            player.primary_anim = -1;
        }
        for npc in self.npc.iter_mut().flatten() {
            npc.primary_anim = -1;
        }
        // Java keeps localPlayer in players[]; Rust stores a separate copy.
        if let Some(local) = self.local_player.as_mut() {
            local.primary_anim = -1;
        }
    }

    fn packet_last_login_info(&mut self, payload: &mut Packet) {
        let info = LastLoginInfo {
            ip: payload.g4(),
            days: payload.g2(),
            recovery_days: payload.g1(),
            messages: payload.g2(),
            members_warning: payload.g1(),
        };
        self.apply_last_login_info(info).publish(&mut self.gens);
    }

    fn packet_update_stat(&mut self, payload: &mut Packet) {
        self.redraw_side = true;
        let stat = payload.g1();
        let xp = payload.g4();
        let level = payload.g1();
        // TS Int32Array stores silently ignore out-of-range stats
        if stat >= 0 && (stat as usize) < self.stat_xp.len() {
            self.stat_xp[stat as usize] = xp;
            self.stat_effective_level[stat as usize] = level;
            let mut base: i32 = 1;
            for i in 0..98 {
                if xp >= level_experience()[i] {
                    base = (i + 2) as i32;
                }
            }
            self.stat_base_level[stat as usize] = base;
            #[cfg(feature = "scenario-observe")]
            self.observe_decoded_stat(stat, level, xp);
        }
    }

    fn packet_set_player_op(&mut self, payload: &mut Packet) {
        // TS 6789-6800: `SET_PLAYER_OP` fills `playerOp`/`playerOpPriority`.
        let index = payload.g1();
        let priority = payload.g1();
        let op = payload.gjstr();
        if (1..=5).contains(&index) {
            let op = if op.eq_ignore_ascii_case("null") {
                None
            } else {
                Some(op)
            };
            self.player_op[(index - 1) as usize] = op;
            self.player_op_priority[(index - 1) as usize] = priority == 0;
        }
    }
}
