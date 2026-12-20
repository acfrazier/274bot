use super::*;

impl Client {
    pub fn handle_packet(&mut self, ptype: i32, payload: &mut Packet) {
        #[cfg(feature = "scenario-observe")]
        self.begin_decoded_domain_dispatch();
        let ptype1 = self.ptype1;
        let ptype2 = self.ptype2;
        if self.revision.is_377() {
            let _applied = handle_packet_377(self, ptype, payload);
            #[cfg(feature = "scenario-observe")]
            if !_applied {
                self.fail_decoded_domain_dispatch();
            }
            #[cfg(feature = "scenario-observe")]
            if _applied {
                self.finish_decoded_domain_dispatch();
            }
            return;
        }
        if self.revision.is_289() {
            let _applied = handle_packet_289(self, ptype, payload);
            #[cfg(feature = "scenario-observe")]
            if !_applied {
                self.fail_decoded_domain_dispatch();
            }
            #[cfg(feature = "scenario-observe")]
            if _applied {
                self.finish_decoded_domain_dispatch();
            }
            return;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.dispatch_packet(ptype, payload);
        }));
        if result.is_err() {
            #[cfg(feature = "scenario-observe")]
            self.fail_decoded_domain_dispatch();
            eprintln!("T2 - {ptype},{ptype1},{ptype2}");
            self.record_session_exit(self.protocol_error("T2", ptype));
            self.logout();
        } else {
            self.bump_gens(ptype);
            #[cfg(feature = "scenario-observe")]
            self.finish_decoded_domain_dispatch();
        }
    }

    pub fn bump_gens(&mut self, ptype: i32) {
        assert!(
            self.revision.is_274(),
            "R289 publication requires an apply outcome"
        );
        match ptype {
            ServerProt::NPC_INFO => {
                self.gens.npc += 1;
                self.gens.npc_info += 1;
            }
            ServerProt::PLAYER_INFO => {
                self.gens.player += 1;
                self.gens.player_info += 1;
            }
            ServerProt::UPDATE_INV_FULL
            | ServerProt::UPDATE_INV_PARTIAL
            | ServerProt::UPDATE_INV_STOP_TRANSMIT => self.gens.inv += 1,
            ServerProt::VARP_SMALL | ServerProt::VARP_LARGE | ServerProt::VARP_SYNC => {
                self.gens.varp += 1
            }
            ServerProt::UPDATE_STAT
            | ServerProt::UPDATE_RUNENERGY
            | ServerProt::UPDATE_RUNWEIGHT => self.gens.stat += 1,
            ServerProt::MESSAGE_GAME | ServerProt::MESSAGE_PRIVATE => self.gens.chat += 1,
            ServerProt::UPDATE_ZONE_PARTIAL_FOLLOWS
            | ServerProt::UPDATE_ZONE_FULL_FOLLOWS
            | ServerProt::UPDATE_ZONE_PARTIAL_ENCLOSED
            | ServerProt::P_LOCMERGE
            | ServerProt::LOC_ANIM
            | ServerProt::OBJ_DEL
            | ServerProt::OBJ_REVEAL
            | ServerProt::LOC_ADD_CHANGE
            | ServerProt::MAP_PROJANIM
            | ServerProt::LOC_DEL
            | ServerProt::OBJ_COUNT
            | ServerProt::MAP_ANIM
            | ServerProt::OBJ_ADD => self.gens.scene += 1,
            ServerProt::IF_OPENCHAT
            | ServerProt::IF_OPENMAIN_SIDE
            | ServerProt::IF_CLOSE
            | ServerProt::IF_SETICON
            | ServerProt::IF_SHOWICON
            | ServerProt::IF_OPENMAIN
            | ServerProt::IF_OPENSIDE
            | ServerProt::IF_OPENOVERLAY
            | ServerProt::IF_SETCOLOUR
            | ServerProt::IF_SETHIDE
            | ServerProt::IF_SETOBJECT
            | ServerProt::IF_SETMODEL
            | ServerProt::IF_SETANIM
            | ServerProt::IF_SETPLAYERHEAD
            | ServerProt::IF_SETTEXT
            | ServerProt::IF_SETNPCHEAD
            | ServerProt::IF_SETPOSITION
            | ServerProt::IF_SETSCROLLPOS
            | ServerProt::P_COUNTDIALOG => self.gens.iface += 1,
            ServerProt::CAM_LOOKAT
            | ServerProt::CAM_SHAKE
            | ServerProt::CAM_MOVETO
            | ServerProt::CAM_RESET
            | ServerProt::UNSET_MAP_FLAG
            | ServerProt::SET_MULTIWAY
            | ServerProt::REBUILD_NORMAL => bump_misc_gens(self, ptype),
            _ => {}
        }
    }

    pub(crate) fn bump_all_gens(&mut self) {
        self.gens.invalidations += 1;
        self.gens.npc += 1;
        self.gens.player += 1;
        self.gens.inv += 1;
        self.gens.varp += 1;
        self.gens.stat += 1;
        self.gens.chat += 1;
        self.gens.scene += 1;
        self.gens.iface += 1;
        self.gens.camera += 1;
        self.gens.map_flag += 1;
        self.gens.world += 1;
    }
}

fn handle_packet_377(client: &mut Client, ptype: i32, payload: &mut Packet) -> bool {
    let ptype1 = client.ptype1;
    let ptype2 = client.ptype2;
    let result = catch_unwind(AssertUnwindSafe(|| {
        client.dispatch_packet_377(ptype, payload)
    }));
    let applied = result.as_ref().is_ok_and(|result| result.is_ok());
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            eprintln!("{error}");
            client.record_session_exit(client.protocol_error("T2", ptype));
            client.logout();
        }
        Err(_) => {
            eprintln!("377 T2 - {ptype},{ptype1},{ptype2}");
            client.record_session_exit(client.protocol_error("T2", ptype));
            client.logout();
        }
    }
    applied
}

fn handle_packet_289(client: &mut Client, ptype: i32, payload: &mut Packet) -> bool {
    let ptype1 = client.ptype1;
    let ptype2 = client.ptype2;
    client.r289_packet_reset = false;
    let result = catch_unwind(AssertUnwindSafe(|| {
        client.dispatch_packet_289(ptype, payload)
    }));
    let applied = result.is_ok();
    match result {
        Ok(R289Outcome::Applied(publication)) => publication.publish(&mut client.gens),
        Ok(R289Outcome::Reset) => {}
        Err(_) => {
            eprintln!("T2 - {ptype},{ptype1},{ptype2}");
            client.record_session_exit(client.protocol_error("T2", ptype));
            if !client.r289_packet_reset {
                client.logout();
            }
        }
    }
    applied
}

fn bump_misc_gens(client: &mut Client, ptype: i32) {
    match ptype {
        ServerProt::CAM_LOOKAT
        | ServerProt::CAM_SHAKE
        | ServerProt::CAM_MOVETO
        | ServerProt::CAM_RESET => client.gens.camera += 1,
        ServerProt::UNSET_MAP_FLAG => client.gens.map_flag += 1,
        ServerProt::SET_MULTIWAY => client.gens.world += 1,
        ServerProt::REBUILD_NORMAL => client.bump_all_gens(),
        _ => {}
    }
}

impl Client {
    pub fn apply_if_seticon(&mut self, payload: &mut Packet) {
        let mut com_id = payload.g2();
        let icon = payload.g1();
        if com_id == 65535 {
            com_id = -1;
        }
        if (0..14).contains(&icon) {
            self.side_icon[icon as usize] = com_id;
        }
        self.redraw_side = true;
        self.redraw_icons = true;
    }

    pub fn apply_if_showicon(&mut self, icon: i32) {
        self.active_icon = icon;
        self.redraw_side = true;
        self.redraw_icons = true;
    }

    pub fn apply_cam_lookat(&mut self, payload: &mut Packet) {
        self.cinema_cam = true;

        self.cam_look_at_lx = payload.g1();
        self.cam_look_at_lz = payload.g1();
        self.cam_look_at_hei = payload.g2();
        self.cam_look_at_rate = payload.g1();
        self.cam_look_at_rate2 = payload.g1();

        if self.cam_look_at_rate2 >= 100 {
            let scene_x = self.cam_look_at_lx * 128 + 64;
            let scene_z = self.cam_look_at_lz * 128 + 64;
            let scene_y = get_av_h(
                &self.groundh,
                &self.mapl,
                scene_x,
                scene_z,
                self.minusedlevel,
            ) - self.cam_look_at_hei;

            let delta_x = scene_x - self.cam_x;
            let delta_y = scene_y - self.cam_y;
            let delta_z = scene_z - self.cam_z;

            let distance = (f64::sqrt((delta_x * delta_x + delta_z * delta_z) as f64)) as i32;

            self.cam_pitch = ((delta_y as f64).atan2(distance as f64) * 325.949) as i32 & 0x7ff;
            self.cam_yaw = ((delta_x as f64).atan2(delta_z as f64) * -325.949) as i32 & 0x7ff;

            self.cam_pitch = self.cam_pitch.clamp(128, 383);
        }
    }

    pub fn apply_cam_shake(&mut self, payload: &mut Packet) {
        let axis = payload.g1();
        let ran = payload.g1();
        let amp = payload.g1();
        let rate = payload.g1();

        if !(0..5).contains(&axis) {
            return;
        }
        self.cam_shake[axis as usize] = true;
        self.cam_shake_axis[axis as usize] = ran;
        self.cam_shake_ran[axis as usize] = amp;
        self.cam_shake_amp[axis as usize] = rate;
        self.cam_shake_cycle[axis as usize] = 0;
    }

    pub fn apply_cam_moveto(&mut self, payload: &mut Packet) {
        self.cinema_cam = true;

        self.cam_move_to_lx = payload.g1();
        self.cam_move_to_lz = payload.g1();
        self.cam_move_to_hei = payload.g2();
        self.cam_move_to_rate = payload.g1();
        self.cam_move_to_rate2 = payload.g1();

        if self.cam_move_to_rate2 >= 100 {
            self.cam_x = self.cam_move_to_lx * 128 + 64;
            self.cam_z = self.cam_move_to_lz * 128 + 64;
            self.cam_y = get_av_h(
                &self.groundh,
                &self.mapl,
                self.cam_x,
                self.cam_z,
                self.minusedlevel,
            ) - self.cam_move_to_hei;
        }
    }

    pub fn apply_cam_reset(&mut self, _payload: &mut Packet) {
        self.cinema_cam = false;

        for i in 0..5 {
            self.cam_shake[i] = false;
        }
    }

    pub fn apply_update_runweight(&mut self, payload: &mut Packet) {
        if self.active_icon == 12 {
            self.redraw_side = true;
        }

        self.runweight = payload.g2b();
    }

    pub fn apply_hint_arrow(&mut self, payload: &mut Packet) {
        self.hint_type = payload.g1();

        if self.hint_type == 1 {
            self.hint_npc = payload.g2();
        }

        if (2..=6).contains(&self.hint_type) {
            match self.hint_type {
                2 => {
                    self.hint_offset_x = 64;
                    self.hint_offset_z = 64;
                }
                3 => {
                    self.hint_offset_x = 0;
                    self.hint_offset_z = 64;
                }
                4 => {
                    self.hint_offset_x = 128;
                    self.hint_offset_z = 64;
                }
                5 => {
                    self.hint_offset_x = 64;
                    self.hint_offset_z = 0;
                }
                _ => {
                    self.hint_offset_x = 64;
                    self.hint_offset_z = 128;
                }
            }

            self.hint_type = 2;
            self.hint_tile_x = payload.g2();
            self.hint_tile_z = payload.g2();
            self.hint_height = payload.g1();
        }

        if self.hint_type == 10 {
            self.hint_player = payload.g2();
        }
    }

    pub fn apply_update_reboot_timer(&mut self, payload: &mut Packet) {
        self.reboot_timer = payload.g2() * 30;
    }

    pub fn apply_p_countdialog(&mut self) {
        self.clear_name_dialog_mode_377();
        self.social_input_open = false;
        self.dialog_input_open = true;
        self.dialog_input.clear();
        self.redraw_chat = true;
    }

    pub fn apply_set_multiway(&mut self, payload: &mut Packet) {
        self.in_multizone = payload.g1();
    }

    pub fn apply_minimap_toggle(&mut self, payload: &mut Packet) {
        self.minimap_state = payload.g1();
    }

    pub fn if_anim_reset(&mut self, id: i32) {
        let Some(children) = self.if_(id as usize).and_then(|com| com.children.clone()) else {
            return;
        };
        for child_id in children {
            if child_id == -1 {
                return;
            }
            let Some(child) = self.if_(child_id as usize) else {
                return;
            };
            if child.r#type == ComponentType::TYPE_UNUSED {
                self.if_anim_reset(child.id);
            }
            if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
                .get_mut(child_id as usize)
                .and_then(|o| o.as_mut())
                .map(Arc::make_mut)
            {
                com.anim_frame = 0;
                com.anim_cycle = 0;
            }
        }
    }

    pub fn apply_if_openchat(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        self.if_anim_reset(com_id);
        self.observe_main_modal_close();

        if self.side_modal_id != -1 {
            self.side_modal_id = -1;
            self.redraw_side = true;
            self.redraw_icons = true;
        }
        self.chat_modal_id = com_id;
        self.redraw_chat = true;
        self.main_modal_id = -1;
        self.resumed_pause_button = false;
    }

    pub fn apply_if_openmain(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        self.if_anim_reset(com_id);
        self.observe_main_modal_open();

        if self.side_modal_id != -1 {
            self.side_modal_id = -1;
            self.redraw_side = true;
            self.redraw_icons = true;
        }
        if self.chat_modal_id != -1 {
            self.chat_modal_id = -1;
            self.redraw_chat = true;
        }
        self.clear_name_dialog_mode_377();
        if self.dialog_input_open {
            self.dialog_input_open = false;
            self.redraw_chat = true;
        }
        self.main_modal_id = com_id;
        self.resumed_pause_button = false;
    }

    pub fn apply_if_openmain_side(&mut self, payload: &mut Packet) {
        let main_com_id = payload.g2();
        let side_com_id = payload.g2();
        self.observe_main_modal_open();

        if self.chat_modal_id != -1 {
            self.chat_modal_id = -1;
            self.redraw_chat = true;
        }
        self.clear_name_dialog_mode_377();
        if self.dialog_input_open {
            self.dialog_input_open = false;
            self.redraw_chat = true;
        }
        self.main_modal_id = main_com_id;
        self.side_modal_id = side_com_id;
        self.redraw_side = true;
        self.redraw_icons = true;
        self.resumed_pause_button = false;
    }

    pub fn apply_if_openoverlay(&mut self, payload: &mut Packet) {
        let com_id = payload.g2b();
        if com_id >= 0 {
            self.if_anim_reset(com_id);
        }
        self.main_overlay_id = com_id;
    }

    pub fn apply_tut_flash(&mut self, icon: i32) {
        self.tut_flash_icon = icon;
        if self.tut_flash_icon == self.active_icon {
            self.active_icon = if self.tut_flash_icon == 3 { 1 } else { 3 };
            self.redraw_side = true;
        }
    }

    pub fn apply_tut_open(&mut self, payload: &mut Packet) {
        self.tut_com_id = payload.g2b();
        self.redraw_chat = true;
    }

    pub fn apply_if_openside(&mut self, payload: &mut Packet) {
        let com_id = payload.g2();
        self.if_anim_reset(com_id);
        self.observe_main_modal_close();

        if self.chat_modal_id != -1 {
            self.chat_modal_id = -1;
            self.redraw_chat = true;
        }
        self.clear_name_dialog_mode_377();
        if self.dialog_input_open {
            self.dialog_input_open = false;
            self.redraw_chat = true;
        }
        self.side_modal_id = com_id;
        self.redraw_side = true;
        self.redraw_icons = true;
        self.main_modal_id = -1;
        self.resumed_pause_button = false;
    }

    pub fn apply_if_close(&mut self) {
        self.clear_name_dialog_mode_377();
        self.main_modal_packet_state.close_packets =
            self.main_modal_packet_state.close_packets.wrapping_add(1);
        self.observe_main_modal_close();
        if self.side_modal_id != -1 {
            self.side_modal_id = -1;
            self.redraw_side = true;
            self.redraw_icons = true;
        }
        if self.chat_modal_id != -1 {
            self.chat_modal_id = -1;
            self.redraw_chat = true;
        }
        if self.dialog_input_open {
            self.dialog_input_open = false;
            self.redraw_chat = true;
        }
        self.main_modal_id = -1;
        self.resumed_pause_button = false;
    }
}
