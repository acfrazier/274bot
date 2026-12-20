// Focused Client implementation slice.
use super::*;

fn player_name_matches(player: &ClientPlayer, name: &str) -> bool {
    player
        .name
        .as_deref()
        .is_some_and(|candidate| candidate.to_lowercase() == name.to_lowercase())
}

impl Client {
    pub(crate) fn do_action_players(&mut self, option_id: i32, action: i32, a: i32) {
        match action {
            x if PLAYER_OP_ACTIONS.contains(&x) => {
                self.do_action_player_operation(action, a);
            }
            MiniMenuAction::ACCEPT_TRADEREQ | MiniMenuAction::ACCEPT_DUELREQ => {
                self.do_action_player_request(option_id, action, a);
            }
            MiniMenuAction::TGT_PLAYER => self.do_action_player_target(a),
            MiniMenuAction::USEHELD_ONPLAYER => self.do_action_player_use(a),
            _ => {}
        }
    }

    fn do_action_player_operation(&mut self, action: i32, a: i32) {
        // TS 8824-8868: walk to the player, crosshair, then the
        // per-op anticheat preamble and the player index.
        let player_route = self
            .players
            .get(a as usize)
            .and_then(|p| p.as_ref())
            .map(|p| (p.route_x[0], p.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((tx, tz)), Some((px, pz))) = (player_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: tx,
                dz: tz,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.send_player_operation(action, a);
        }
    }

    fn send_player_operation(&mut self, action: i32, a: i32) {
        if self.revision.is_377() {
            match action {
                MiniMenuAction::OP_PLAYER1 => {
                    super::super::outbound_377::opplayer1_377(&mut self.out, a);
                }
                MiniMenuAction::OP_PLAYER2 => {
                    super::super::outbound_377::opplayer2_377(&mut self.out, a);
                }
                MiniMenuAction::OP_PLAYER3 => {
                    super::super::outbound_377::opplayer3_377(&mut self.out, a);
                }
                MiniMenuAction::OP_PLAYER4 => {
                    super::super::outbound_377::opplayer4_377(&mut self.out, a);
                }
                _ => super::super::outbound_377::opplayer5_377(&mut self.out, a),
            }
        } else {
            self.send_player_operation_legacy(action, a);
        }
    }

    fn send_player_operation_legacy(&mut self, action: i32, a: i32) {
        match action {
            MiniMenuAction::OP_PLAYER1 => {
                self.oplogic4 += 1;
                if self.oplogic4 >= 52 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC4));
                    self.out.p1(131);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER1));
            }
            MiniMenuAction::OP_PLAYER2 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER2));
            }
            MiniMenuAction::OP_PLAYER3 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER3));
            }
            MiniMenuAction::OP_PLAYER4 => {
                self.oplogic5 += a;
                if self.oplogic5 >= 66 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC5));
                    self.out.p1(154);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER4));
            }
            MiniMenuAction::OP_PLAYER5 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER5));
            }
            _ => {}
        }
        self.out.p2(a);
    }

    fn do_action_player_request(&mut self, option_id: i32, action: i32, a: i32) {
        // TS 8870-8914: the `@whi@`-tagged option name resolves to the
        // matching tracked player; ACCEPT_TRADEREQ is OPPPLAYER4,
        // ACCEPT_DUELREQ OPPPLAYER1.
        let option = self.menu_option[option_id as usize].clone();
        if let Some(tag) = option.find("@whi@") {
            let name = option[tag + 5..].trim().to_string();
            let name = JString::to_screen_name(&JString::to_raw_username(
                JString::to_userhash(&name) as i64,
            ));
            let mut found = false;
            for i in 0..self.player_count as usize {
                let index = self.player_ids[i] as usize;
                let player_route = self
                    .players
                    .get(index)
                    .and_then(|p| p.as_ref())
                    .filter(|p| player_name_matches(p, &name))
                    .map(|p| (p.route_x[0], p.route_z[0]));
                let local_route = self
                    .local_player
                    .as_ref()
                    .map(|p| (p.route_x[0], p.route_z[0]));
                if let (Some((tx, tz)), Some((px, pz))) = (player_route, local_route) {
                    self.tryMove(TryMoveArgs {
                        src_x: px,
                        src_z: pz,
                        dx: tx,
                        dz: tz,
                        loc_width: 1,
                        loc_length: 1,
                        move_type: 2,
                        ..TryMoveArgs::default()
                    });

                    self.send_player_request(action, a, index as i32);
                    found = true;
                    break;
                }
            }
            if !found {
                self.add_chat(0, &format!("Unable to find {name}"), "");
            }
        }
    }

    fn send_player_request(&mut self, action: i32, a: i32, index: i32) {
        if self.revision.is_377() {
            if action == MiniMenuAction::ACCEPT_TRADEREQ {
                super::super::outbound_377::opplayer4_377(&mut self.out, index);
            } else {
                super::super::outbound_377::opplayer1_377(&mut self.out, index);
            }
        } else {
            if action == MiniMenuAction::ACCEPT_TRADEREQ {
                self.oplogic5 += a;
                if self.oplogic5 >= 66 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC5));
                    self.out.p1(154);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER4));
            }
            if action == MiniMenuAction::ACCEPT_DUELREQ {
                self.oplogic4 += 1;
                if self.oplogic4 >= 52 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC4));
                    self.out.p1(131);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER1));
            }
            self.out.p2(index);
        }
    }

    fn do_action_player_target(&mut self, a: i32) {
        let player_route = self
            .players
            .get(a as usize)
            .and_then(|p| p.as_ref())
            .map(|p| (p.route_x[0], p.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((tx, tz)), Some((px, pz))) = (player_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: tx,
                dz: tz,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            if self.revision.is_377() {
                super::super::outbound_377::opplayert_377(&mut self.out, a, self.target_com_id);
            } else {
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYERT));
                self.out.p2(a);
                self.out.p2(self.target_com_id);
            }
        }
    }

    fn do_action_player_use(&mut self, a: i32) {
        let player_route = self
            .players
            .get(a as usize)
            .and_then(|p| p.as_ref())
            .map(|p| (p.route_x[0], p.route_z[0]));
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let (Some((tx, tz)), Some((px, pz))) = (player_route, local_route) {
            self.tryMove(TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: tx,
                dz: tz,
                loc_width: 1,
                loc_length: 1,
                move_type: 2,
                ..TryMoveArgs::default()
            });

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            if self.revision.is_377() {
                super::super::outbound_377::opplayeru_377(
                    &mut self.out,
                    a,
                    self.obj_com_id,
                    self.obj_selected_slot,
                    self.obj_selected_com_id,
                );
            } else {
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYERU));
                self.out.p2(a);
                self.out.p2(self.obj_com_id);
                self.out.p2(self.obj_selected_slot);
                self.out.p2(self.obj_selected_com_id);
            }
        }
    }
}
