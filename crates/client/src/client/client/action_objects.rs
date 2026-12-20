// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn do_action_objects(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            x if OBJ_OP_ACTIONS.contains(&x) => {
                self.do_action_object_operation(action, a, b, c);
            }
            MiniMenuAction::OP_OBJ6 => self.do_action_object_examine(a),
            MiniMenuAction::TGT_OBJ => self.do_action_object_target(a, b, c),
            MiniMenuAction::USEHELD_ONOBJ => self.do_action_object_use(a, b, c),
            _ => {}
        }
    }

    fn do_action_object_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        // TS 8568-8623: walk to the obj tile (with the 1x1 retry),
        // arm the crosshair, then the per-op anticheat preamble.
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let Some((px, pz)) = local_route {
            let args = TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: b,
                dz: c,
                move_type: 2,
                ..TryMoveArgs::default()
            };
            if !self.tryMove(args) {
                self.tryMove(TryMoveArgs {
                    loc_width: 1,
                    loc_length: 1,
                    ..args
                });
            }

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            self.send_object_operation(action, a, b, c);
        }
    }

    fn send_object_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        if self.revision.is_377() {
            self.send_object_operation_377(action, a, b, c);
        } else {
            self.send_object_operation_legacy(action, a, b, c);
        }
    }

    fn send_object_operation_377(&mut self, action: i32, a: i32, b: i32, c: i32) {
        let x = b + self.map_build_base_x;
        let z = c + self.map_build_base_z;
        match action {
            MiniMenuAction::OP_OBJ1 => {
                super::super::outbound_377::opobj1_377(&mut self.out, a, x, z);
            }
            MiniMenuAction::OP_OBJ2 => self.opobj2_packet_377(a, x, z),
            MiniMenuAction::OP_OBJ3 => {
                if (a & 0x3) == 0 {
                    self.oplogic4 += 1;
                }
                if self.oplogic4 >= 84 {
                    super::super::outbound_377::anticheat_oplogic4_377(&mut self.out);
                    self.oplogic4 = 0;
                }
                super::super::outbound_377::opobj3_377(&mut self.out, a, x, z);
            }
            MiniMenuAction::OP_OBJ4 => {
                super::super::outbound_377::opobj4_377(&mut self.out, a, x, z);
            }
            _ => super::super::outbound_377::opobj5_377(&mut self.out, a, x, z),
        }
    }

    fn send_object_operation_legacy(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            MiniMenuAction::OP_OBJ1 => {
                if (b & 0x3) == 0 {
                    self.oplogic7 += 1;
                }
                if self.oplogic7 >= 123 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC7));
                    self.out.p4(0);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::OPOBJ1));
            }
            MiniMenuAction::OP_OBJ2 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPOBJ2));
            }
            MiniMenuAction::OP_OBJ3 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPOBJ3));
            }
            MiniMenuAction::OP_OBJ4 => {
                self.oplogic8 += c;
                if self.oplogic8 >= 75 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC8));
                    self.out.p1(19);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::OPOBJ4));
            }
            MiniMenuAction::OP_OBJ5 => {
                self.oplogic3 += self.map_build_base_z;
                if self.oplogic3 >= 118 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC3));
                    self.out.p4(0);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::OPOBJ5));
            }
            _ => {}
        }
        self.out.p2(b + self.map_build_base_x);
        self.out.p2(c + self.map_build_base_z);
        self.out.p2(a);
    }

    fn do_action_object_examine(&mut self, a: i32) {
        let obj = self.cache.objs.get(a as usize).cloned().unwrap_or_default();
        let examine = if obj.desc.is_empty() {
            format!("It's a {}.", obj.name)
        } else {
            obj.desc
        };
        self.add_chat(0, &examine, "");
    }

    fn do_action_object_target(&mut self, a: i32, b: i32, c: i32) {
        // TS 8638-8654: walk, crosshair, then OPOBJT.
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let Some((px, pz)) = local_route {
            let args = TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: b,
                dz: c,
                move_type: 2,
                ..TryMoveArgs::default()
            };
            if !self.tryMove(args) {
                self.tryMove(TryMoveArgs {
                    loc_width: 1,
                    loc_length: 1,
                    ..args
                });
            }

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            if self.revision.is_377() {
                super::super::outbound_377::opobjt_377(
                    &mut self.out,
                    a,
                    b + self.map_build_base_x,
                    c + self.map_build_base_z,
                    self.target_com_id,
                );
            } else {
                self.out.p1_enc(self.client_opcode(ClientProt::OPOBJT));
                self.out.p2(b + self.map_build_base_x);
                self.out.p2(c + self.map_build_base_z);
                self.out.p2(a);
                self.out.p2(self.target_com_id);
            }
        }
    }

    fn do_action_object_use(&mut self, a: i32, b: i32, c: i32) {
        let local_route = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let Some((px, pz)) = local_route {
            let args = TryMoveArgs {
                src_x: px,
                src_z: pz,
                dx: b,
                dz: c,
                move_type: 2,
                ..TryMoveArgs::default()
            };
            if !self.tryMove(args) {
                self.tryMove(TryMoveArgs {
                    loc_width: 1,
                    loc_length: 1,
                    ..args
                });
            }

            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 2;
            self.cross_cycle = 0;

            if self.revision.is_377() {
                super::super::outbound_377::opobju_377(
                    &mut self.out,
                    super::super::outbound_377::OpObjU377 {
                        object_id: a,
                        x: b + self.map_build_base_x,
                        z: c + self.map_build_base_z,
                        selected_object: self.obj_com_id,
                        selected_slot: self.obj_selected_slot,
                        selected_component: self.obj_selected_com_id,
                    },
                );
            } else {
                self.out.p1_enc(self.client_opcode(ClientProt::OPOBJU));
                self.out.p2(b + self.map_build_base_x);
                self.out.p2(c + self.map_build_base_z);
                self.out.p2(a);
                self.out.p2(self.obj_com_id);
                self.out.p2(self.obj_selected_slot);
                self.out.p2(self.obj_selected_com_id);
            }
        }
    }
}
