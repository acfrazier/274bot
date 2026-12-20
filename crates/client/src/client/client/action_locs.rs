// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn do_action_locs(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            x if LOC_OP_ACTIONS.contains(&x) => {
                self.do_action_loc_operation(action, a, b, c);
            }
            MiniMenuAction::OP_LOC6 => self.do_action_loc_examine(a),
            MiniMenuAction::TGT_LOC => self.do_action_loc_target(a, b, c),
            MiniMenuAction::USEHELD_ONLOC => self.do_action_loc_use(a, b, c),
            _ => {}
        }
    }

    fn do_action_loc_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        if self.revision().is_377() {
            self.do_action_loc_operation_377(action, a, b, c);
        } else {
            self.do_action_loc_operation_legacy(action, a, b, c);
        }
    }

    fn do_action_loc_operation_377(&mut self, action: i32, a: i32, b: i32, c: i32) {
        let loc_id = (a >> 14) & 0x7fff;
        let opcode = match action {
            MiniMenuAction::OP_LOC1 => ClientProt377::OPLOC1.id,
            MiniMenuAction::OP_LOC2 => ClientProt377::OPLOC2.id,
            MiniMenuAction::OP_LOC3 => ClientProt377::OPLOC3.id,
            MiniMenuAction::OP_LOC4 => ClientProt377::OPLOC4.id,
            _ => ClientProt377::OPLOC5.id,
        };
        self.interact_with_loc(b, c, a, opcode);
        let x = b + self.map_build_base_x;
        let z = c + self.map_build_base_z;
        match action {
            MiniMenuAction::OP_LOC1 => {
                super::super::outbound_377::oploc1_377(&mut self.out, x, z, loc_id);
            }
            MiniMenuAction::OP_LOC2 => {
                super::super::outbound_377::oploc2_377(&mut self.out, x, z, loc_id);
            }
            MiniMenuAction::OP_LOC3 => {
                super::super::outbound_377::oploc3_377(&mut self.out, x, z, loc_id);
            }
            MiniMenuAction::OP_LOC4 => {
                super::super::outbound_377::oploc4_377(&mut self.out, x, z, loc_id);
            }
            _ => {
                super::super::outbound_377::oploc5_377(&mut self.out, x, z, loc_id);
            }
        }
    }

    fn do_action_loc_operation_legacy(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            MiniMenuAction::OP_LOC1 => {
                self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOC1));
            }
            MiniMenuAction::OP_LOC2 => {
                self.oplogic1 += c;
                if self.oplogic1 >= 139 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC1));
                    self.out.p4(0);
                }
                self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOC2));
            }
            MiniMenuAction::OP_LOC3 => {
                self.oplogic2 += 1;
                if self.oplogic2 >= 124 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC2));
                    self.out.p2(37954);
                }
                self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOC3));
            }
            MiniMenuAction::OP_LOC4 => {
                self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOC4));
            }
            _ => {
                self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOC5));
            }
        }
    }

    fn do_action_loc_examine(&mut self, a: i32) {
        let loc_id = (a >> 14) & 0x7fff;
        let examine = self.cache.locs.get(loc_id as usize).map(|loc| {
            if loc.desc.is_empty() {
                format!("It's a {}.", loc.name)
            } else {
                loc.desc.clone()
            }
        });
        if let Some(examine) = examine {
            self.add_chat(0, &examine, "");
        }
    }

    fn do_action_loc_target(&mut self, a: i32, b: i32, c: i32) {
        if self.revision.is_377() {
            if self.interact_with_loc(b, c, a, ClientProt377::OPLOCT.id) {
                super::super::outbound_377::oploct_377(
                    &mut self.out,
                    b + self.map_build_base_x,
                    c + self.map_build_base_z,
                    (a >> 14) & 0x7fff,
                    self.target_com_id,
                );
            }
        } else if self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOCT)) {
            self.out.p2(self.target_com_id);
        }
    }

    fn do_action_loc_use(&mut self, a: i32, b: i32, c: i32) {
        if self.revision().is_377() {
            if self.interact_with_loc(b, c, a, ClientProt377::OPLOCU.id) {
                super::super::outbound_377::oplocu_377(
                    &mut self.out,
                    super::super::outbound_377::OpLocU377 {
                        location: (a >> 14) & 0x7fff,
                        selected_interface: self.obj_selected_com_id,
                        item_id: self.obj_com_id,
                        z: c + self.map_build_base_z,
                        selected_slot: self.obj_selected_slot,
                        x: b + self.map_build_base_x,
                    },
                );
            }
        } else if self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOCU)) {
            self.out.p2(self.obj_com_id);
            self.out.p2(self.obj_selected_slot);
            self.out.p2(self.obj_selected_com_id);
        }
    }
}
