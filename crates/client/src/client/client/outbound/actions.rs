//! Revision-dispatched outbound entity/item/location interaction encoders.

use super::super::super::outbound_377;
use super::super::*;

impl Client {
    pub(crate) fn emit_held_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.emit_held_operation_legacy(action, a, b, c);
        } else {
            self.emit_held_operation_377(action, a, b, c);
        }
    }

    fn emit_held_operation_377(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            MiniMenuAction::OP_HELD1 => self.opheld1_packet_377(a, b, c),
            MiniMenuAction::OP_HELD4 => self.opheld4_packet_377(a, b, c),
            MiniMenuAction::OP_HELD2 => outbound_377::opheld2_377(&mut self.out, a, b, c),
            MiniMenuAction::OP_HELD3 => outbound_377::opheld3_377(&mut self.out, a, b, c),
            MiniMenuAction::OP_HELD5 => outbound_377::opheld5_377(&mut self.out, a, b, c),
            _ => self.emit_held_operation_legacy(action, a, b, c),
        }
    }

    fn emit_held_operation_legacy(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            x if x == MiniMenuAction::OP_HELD1 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPHELD1));
            }
            x if x == MiniMenuAction::OP_HELD2 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPHELD2));
            }
            x if x == MiniMenuAction::OP_HELD3 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPHELD3));
            }
            x if x == MiniMenuAction::OP_HELD4 => {
                self.oplogic9 += 1;
                if self.oplogic9 >= 116 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC9));
                    self.out.p3(13018169);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::OPHELD4));
            }
            x if x == MiniMenuAction::OP_HELD5 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPHELD5));
            }
            _ => {}
        }
        self.out.p2(a);
        self.out.p2(b);
        self.out.p2(c);
    }

    pub(crate) fn emit_target_held(&mut self, a: i32, b: i32, c: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::OPHELDT));
            self.out.p2(a);
            self.out.p2(b);
            self.out.p2(c);
            self.out.p2(self.target_com_id);
        } else {
            outbound_377::opheldt_377(&mut self.out, a, b, c, self.target_com_id);
        }
    }

    pub(crate) fn emit_use_held_on_held(&mut self, a: i32, b: i32, c: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::OPHELDU));
            self.out.p2(a);
            self.out.p2(b);
            self.out.p2(c);
            self.out.p2(self.obj_com_id);
            self.out.p2(self.obj_selected_slot);
            self.out.p2(self.obj_selected_com_id);
        } else {
            outbound_377::opheldu_377(
                &mut self.out,
                outbound_377::OpHeldU377 {
                    target_item_id: a,
                    selected_slot: self.obj_selected_slot,
                    item_id: self.obj_com_id,
                    selected_interface: self.obj_selected_com_id,
                    target_slot: b,
                    target_interface: c,
                },
            );
        }
    }

    pub(crate) fn emit_inventory_button(&mut self, action: i32, a: i32, b: i32, c: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.emit_inventory_button_legacy(action, a, b, c);
        } else {
            match action {
                x if x == MiniMenuAction::INV_BUTTON1 => {
                    outbound_377::inv_button1_377(&mut self.out, a, b, c);
                }
                x if x == MiniMenuAction::INV_BUTTON2 => {
                    outbound_377::inv_button2_377(&mut self.out, a, b, c);
                }
                x if x == MiniMenuAction::INV_BUTTON3 => {
                    outbound_377::inv_button3_377(&mut self.out, a, b, c);
                }
                x if x == MiniMenuAction::INV_BUTTON4 => {
                    outbound_377::inv_button4_377(&mut self.out, a, b, c);
                }
                _ => outbound_377::inv_button5_377(&mut self.out, a, b, c),
            }
        }
    }

    fn emit_inventory_button_legacy(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            x if x == MiniMenuAction::INV_BUTTON1 => {
                if (a & 0x3) == 0 {
                    self.oplogic6 += 1;
                }
                if self.oplogic6 >= 133 {
                    self.out
                        .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_OPLOGIC6));
                    self.out.p2(6118);
                }
                self.out.p1_enc(self.client_opcode(ClientProt::INV_BUTTON1));
            }
            x if x == MiniMenuAction::INV_BUTTON2 => {
                self.out.p1_enc(self.client_opcode(ClientProt::INV_BUTTON2));
            }
            x if x == MiniMenuAction::INV_BUTTON3 => {
                self.out.p1_enc(self.client_opcode(ClientProt::INV_BUTTON3));
            }
            x if x == MiniMenuAction::INV_BUTTON4 => {
                self.out.p1_enc(self.client_opcode(ClientProt::INV_BUTTON4));
            }
            x if x == MiniMenuAction::INV_BUTTON5 => {
                self.out.p1_enc(self.client_opcode(ClientProt::INV_BUTTON5));
            }
            _ => {}
        }
        self.out.p2(a);
        self.out.p2(b);
        self.out.p2(c);
    }

    pub(crate) fn emit_loc_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.emit_loc_operation_legacy(action, a, b, c);
        } else {
            self.emit_loc_operation_377(action, a, b, c);
        }
    }

    fn emit_loc_operation_377(&mut self, action: i32, a: i32, b: i32, c: i32) {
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
            MiniMenuAction::OP_LOC1 => outbound_377::oploc1_377(&mut self.out, x, z, loc_id),
            MiniMenuAction::OP_LOC2 => outbound_377::oploc2_377(&mut self.out, x, z, loc_id),
            MiniMenuAction::OP_LOC3 => outbound_377::oploc3_377(&mut self.out, x, z, loc_id),
            MiniMenuAction::OP_LOC4 => outbound_377::oploc4_377(&mut self.out, x, z, loc_id),
            _ => outbound_377::oploc5_377(&mut self.out, x, z, loc_id),
        }
    }

    fn emit_loc_operation_legacy(&mut self, action: i32, a: i32, b: i32, c: i32) {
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

    pub(crate) fn emit_loc_target(&mut self, a: i32, b: i32, c: i32) {
        if self.revision.spec().uses_legacy_wire {
            if self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOCT)) {
                self.out.p2(self.target_com_id);
            }
        } else if self.interact_with_loc(b, c, a, ClientProt377::OPLOCT.id) {
            outbound_377::oploct_377(
                &mut self.out,
                b + self.map_build_base_x,
                c + self.map_build_base_z,
                (a >> 14) & 0x7fff,
                self.target_com_id,
            );
        }
    }

    pub(crate) fn emit_loc_use(&mut self, a: i32, b: i32, c: i32) {
        if self.revision.spec().uses_legacy_wire {
            if self.interact_with_loc(b, c, a, self.client_opcode(ClientProt::OPLOCU)) {
                self.out.p2(self.obj_com_id);
                self.out.p2(self.obj_selected_slot);
                self.out.p2(self.obj_selected_com_id);
            }
        } else if self.interact_with_loc(b, c, a, ClientProt377::OPLOCU.id) {
            outbound_377::oplocu_377(
                &mut self.out,
                outbound_377::OpLocU377 {
                    location: (a >> 14) & 0x7fff,
                    selected_interface: self.obj_selected_com_id,
                    item_id: self.obj_com_id,
                    z: c + self.map_build_base_z,
                    selected_slot: self.obj_selected_slot,
                    x: b + self.map_build_base_x,
                },
            );
        }
    }

    pub(crate) fn emit_npc_operation(&mut self, action: i32, a: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.emit_npc_operation_legacy(action, a);
        } else {
            self.emit_npc_operation_377(action, a);
        }
    }

    fn emit_npc_operation_legacy(&mut self, action: i32, a: i32) {
        let opcode = match action {
            MiniMenuAction::OP_NPC1 => self.client_opcode(ClientProt::OPNPC1),
            MiniMenuAction::OP_NPC2 => self.client_opcode(ClientProt::OPNPC2),
            MiniMenuAction::OP_NPC3 => self.client_opcode(ClientProt::OPNPC3),
            MiniMenuAction::OP_NPC4 => self.client_opcode(ClientProt::OPNPC4),
            _ => self.client_opcode(ClientProt::OPNPC5),
        };
        self.out.p1_enc(opcode);
        self.out.p2(a);
    }

    fn emit_npc_operation_377(&mut self, action: i32, a: i32) {
        match action {
            MiniMenuAction::OP_NPC1 => outbound_377::opnpc1_377(&mut self.out, a),
            MiniMenuAction::OP_NPC2 => outbound_377::opnpc2_377(&mut self.out, a),
            MiniMenuAction::OP_NPC3 => self.opnpc3_packet_377(a),
            MiniMenuAction::OP_NPC4 => outbound_377::opnpc4_377(&mut self.out, a),
            MiniMenuAction::OP_NPC5 => outbound_377::opnpc5_377(&mut self.out, a),
            _ => {}
        }
    }

    pub(crate) fn emit_npc_target(&mut self, a: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::OPNPCT));
            self.out.p2(a);
            self.out.p2(self.target_com_id);
        } else {
            outbound_377::opnpct_377(&mut self.out, self.target_com_id, a);
        }
    }

    pub(crate) fn emit_npc_use(&mut self, a: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::OPNPCU));
            self.out.p2(a);
            self.out.p2(self.obj_com_id);
            self.out.p2(self.obj_selected_slot);
            self.out.p2(self.obj_selected_com_id);
        } else {
            outbound_377::opnpcu_377(
                &mut self.out,
                a,
                self.obj_com_id,
                self.obj_selected_slot,
                self.obj_selected_com_id,
            );
        }
    }

    pub(crate) fn emit_object_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.emit_object_operation_legacy(action, a, b, c);
        } else {
            self.emit_object_operation_377(action, a, b, c);
        }
    }

    fn emit_object_operation_377(&mut self, action: i32, a: i32, b: i32, c: i32) {
        let x = b + self.map_build_base_x;
        let z = c + self.map_build_base_z;
        match action {
            MiniMenuAction::OP_OBJ1 => outbound_377::opobj1_377(&mut self.out, a, x, z),
            MiniMenuAction::OP_OBJ2 => self.opobj2_packet_377(a, x, z),
            MiniMenuAction::OP_OBJ3 => {
                if (a & 0x3) == 0 {
                    self.oplogic4 += 1;
                }
                if self.oplogic4 >= 84 {
                    outbound_377::anticheat_oplogic4_377(&mut self.out);
                    self.oplogic4 = 0;
                }
                outbound_377::opobj3_377(&mut self.out, a, x, z);
            }
            MiniMenuAction::OP_OBJ4 => outbound_377::opobj4_377(&mut self.out, a, x, z),
            _ => outbound_377::opobj5_377(&mut self.out, a, x, z),
        }
    }

    fn emit_object_operation_legacy(&mut self, action: i32, a: i32, b: i32, c: i32) {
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
            MiniMenuAction::OP_OBJ2 => self.out.p1_enc(self.client_opcode(ClientProt::OPOBJ2)),
            MiniMenuAction::OP_OBJ3 => self.out.p1_enc(self.client_opcode(ClientProt::OPOBJ3)),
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

    pub(crate) fn emit_object_target(&mut self, a: i32, b: i32, c: i32) {
        let x = b + self.map_build_base_x;
        let z = c + self.map_build_base_z;
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::OPOBJT));
            self.out.p2(x);
            self.out.p2(z);
            self.out.p2(a);
            self.out.p2(self.target_com_id);
        } else {
            outbound_377::opobjt_377(&mut self.out, a, x, z, self.target_com_id);
        }
    }

    pub(crate) fn emit_object_use(&mut self, a: i32, b: i32, c: i32) {
        let x = b + self.map_build_base_x;
        let z = c + self.map_build_base_z;
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::OPOBJU));
            self.out.p2(x);
            self.out.p2(z);
            self.out.p2(a);
            self.out.p2(self.obj_com_id);
            self.out.p2(self.obj_selected_slot);
            self.out.p2(self.obj_selected_com_id);
        } else {
            outbound_377::opobju_377(
                &mut self.out,
                outbound_377::OpObjU377 {
                    object_id: a,
                    x,
                    z,
                    selected_object: self.obj_com_id,
                    selected_slot: self.obj_selected_slot,
                    selected_component: self.obj_selected_com_id,
                },
            );
        }
    }

    pub(crate) fn emit_player_operation(&mut self, action: i32, a: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.emit_player_operation_legacy(action, a);
        } else {
            match action {
                MiniMenuAction::OP_PLAYER1 => outbound_377::opplayer1_377(&mut self.out, a),
                MiniMenuAction::OP_PLAYER2 => outbound_377::opplayer2_377(&mut self.out, a),
                MiniMenuAction::OP_PLAYER3 => outbound_377::opplayer3_377(&mut self.out, a),
                MiniMenuAction::OP_PLAYER4 => outbound_377::opplayer4_377(&mut self.out, a),
                _ => outbound_377::opplayer5_377(&mut self.out, a),
            }
        }
    }

    fn emit_player_operation_legacy(&mut self, action: i32, a: i32) {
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
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER2))
            }
            MiniMenuAction::OP_PLAYER3 => {
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER3))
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
                self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYER5))
            }
            _ => {}
        }
        self.out.p2(a);
    }

    pub(crate) fn emit_player_request(&mut self, action: i32, a: i32, index: i32) {
        if self.revision.spec().uses_legacy_wire {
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
        } else if action == MiniMenuAction::ACCEPT_TRADEREQ {
            outbound_377::opplayer4_377(&mut self.out, index);
        } else {
            outbound_377::opplayer1_377(&mut self.out, index);
        }
    }

    pub(crate) fn emit_player_target(&mut self, a: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYERT));
            self.out.p2(a);
            self.out.p2(self.target_com_id);
        } else {
            outbound_377::opplayert_377(&mut self.out, a, self.target_com_id);
        }
    }

    pub(crate) fn emit_player_use(&mut self, a: i32) {
        if self.revision.spec().uses_legacy_wire {
            self.out.p1_enc(self.client_opcode(ClientProt::OPPLAYERU));
            self.out.p2(a);
            self.out.p2(self.obj_com_id);
            self.out.p2(self.obj_selected_slot);
            self.out.p2(self.obj_selected_com_id);
        } else {
            outbound_377::opplayeru_377(
                &mut self.out,
                a,
                self.obj_com_id,
                self.obj_selected_slot,
                self.obj_selected_com_id,
            );
        }
    }
}
