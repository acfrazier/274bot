// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn do_action_items(
        &mut self,
        option_id: i32,
        action: i32,
        a: i32,
        b: i32,
        c: i32,
    ) -> bool {
        if is_held_operation(action) || is_inventory_button(action) {
            self.do_action_item_button(action, a, b, c);
            return false;
        }
        if action == MiniMenuAction::OP_HELD6 {
            self.do_action_held_examine(a, b, c);
            return false;
        }
        if self.do_action_item_mode(action, a, b, c) {
            return true;
        }
        self.do_action_interface_action(option_id, action, c);
        false
    }

    fn do_action_item_mode(&mut self, action: i32, a: i32, b: i32, c: i32) -> bool {
        match action {
            MiniMenuAction::USEHELD_START => {
                self.do_action_use_held_start(a, b, c);
                true
            }
            MiniMenuAction::TGT_BUTTON => {
                self.do_action_target_button(c);
                true
            }
            MiniMenuAction::TGT_HELD => {
                self.do_action_target_held(a, b, c);
                false
            }
            MiniMenuAction::USEHELD_ONHELD => {
                self.do_action_use_held_on_held(a, b, c);
                false
            }
            _ => false,
        }
    }

    fn do_action_interface_action(&mut self, option_id: i32, action: i32, c: i32) {
        match action {
            MiniMenuAction::IF_BUTTON => self.do_action_if_button(c),
            MiniMenuAction::TOGGLE_BUTTON => self.do_action_toggle_button(c),
            MiniMenuAction::SELECT_BUTTON => self.do_action_select_button(c),
            MiniMenuAction::PAUSE_BUTTON => self.do_action_pause_button(c),
            MiniMenuAction::CLOSE_BUTTON => self.close_modal(),
            MiniMenuAction::ABUSE_REPORT => self.do_action_abuse_report(option_id),
            _ => {}
        }
    }

    fn do_action_item_button(&mut self, action: i32, a: i32, b: i32, c: i32) {
        if is_held_operation(action) {
            self.do_action_held_operation(action, a, b, c);
        } else {
            self.do_action_inventory_button(action, a, b, c);
        }
        self.mark_selected(b, c);
    }

    fn do_action_held_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        // Revision-specific writers retain Java's transformed layouts and
        // menu-anticheat trigger points, without entering the legacy path.
        if self.revision.is_377() {
            self.send_held_operation_377(action, a, b, c);
        } else {
            self.send_held_operation_legacy(action, a, b, c);
        }
    }

    fn send_held_operation_377(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            MiniMenuAction::OP_HELD1 => self.opheld1_packet_377(a, b, c),
            MiniMenuAction::OP_HELD4 => self.opheld4_packet_377(a, b, c),
            MiniMenuAction::OP_HELD2 => {
                super::super::outbound_377::opheld2_377(&mut self.out, a, b, c);
            }
            MiniMenuAction::OP_HELD3 => {
                super::super::outbound_377::opheld3_377(&mut self.out, a, b, c);
            }
            MiniMenuAction::OP_HELD5 => {
                super::super::outbound_377::opheld5_377(&mut self.out, a, b, c);
            }
            _ => self.send_held_operation_legacy(action, a, b, c),
        }
    }

    fn send_held_operation_legacy(&mut self, action: i32, a: i32, b: i32, c: i32) {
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

    fn do_action_held_examine(&mut self, a: i32, b: i32, c: i32) {
        let obj = self.cache.objs.get(a as usize).cloned().unwrap_or_default();
        // TS 8999-9010: a com-link count >= 100000 reports "<n> x <name>"
        let examine = self
            .if_(c as usize)
            .and_then(|com| com.link_obj_number.as_ref())
            .and_then(|numbers| numbers.get(b as usize).copied())
            .filter(|&n| n >= 100000)
            .map(|n| format!("{n} x {}", obj.name))
            .unwrap_or_else(|| {
                if obj.desc.is_empty() {
                    format!("It's a {}.", obj.name)
                } else {
                    obj.desc
                }
            });
        self.add_chat(0, &examine, "");
    }

    fn do_action_use_held_start(&mut self, a: i32, b: i32, c: i32) {
        // TS 9013-9022: arms Use mode and returns before the wipe.
        self.use_mode = 1;
        self.obj_selected_slot = b;
        self.obj_selected_com_id = c;
        self.obj_com_id = a;
        self.obj_selected_name = self
            .cache
            .objs
            .get(a as usize)
            .map(|o| o.name.clone())
            .unwrap_or_default();
        self.target_mode = 0;
        self.redraw_side = true;
    }

    fn do_action_target_button(&mut self, c: i32) {
        // TS 9024-9050: target mode for the spell, `targetOp` from the
        // verb prefix/suffix and base; returns before the wipe. The
        // reads run before the stores below (a view borrows the whole
        // client).
        let target_mask = self.if_(c as usize).map(|com| com.target_mask).unwrap_or(0);
        let (prefix, suffix) = self
            .if_(c as usize)
            .map(|com| {
                let verb = com.target_verb.clone();
                match verb.find(' ') {
                    Some(space) => (verb[..space].to_string(), verb[space + 1..].to_string()),
                    None => (verb.clone(), verb),
                }
            })
            .unwrap_or_default();
        let base = self
            .if_(c as usize)
            .map(|com| com.target_base.clone())
            .unwrap_or_default();
        self.target_mode = 1;
        self.target_com_id = c;
        self.target_mask = target_mask;
        self.use_mode = 0;
        self.redraw_side = true;
        self.target_op = format!("{prefix} {base} {suffix}");

        if self.target_mask == 0x10 {
            self.redraw_side = true;
            self.active_icon = 3;
            self.redraw_icons = true;
        }
    }

    fn do_action_target_held(&mut self, a: i32, b: i32, c: i32) {
        if self.revision.is_377() {
            super::super::outbound_377::opheldt_377(&mut self.out, a, b, c, self.target_com_id);
        } else {
            self.out.p1_enc(self.client_opcode(ClientProt::OPHELDT));
            self.out.p2(a);
            self.out.p2(b);
            self.out.p2(c);
            self.out.p2(self.target_com_id);
        }
        self.mark_selected(b, c);
    }

    fn do_action_use_held_on_held(&mut self, a: i32, b: i32, c: i32) {
        if self.revision().is_377() {
            super::super::outbound_377::opheldu_377(
                &mut self.out,
                super::super::outbound_377::OpHeldU377 {
                    target_item_id: a,
                    selected_slot: self.obj_selected_slot,
                    item_id: self.obj_com_id,
                    selected_interface: self.obj_selected_com_id,
                    target_slot: b,
                    target_interface: c,
                },
            );
        } else {
            self.out.p1_enc(self.client_opcode(ClientProt::OPHELDU));
            self.out.p2(a);
            self.out.p2(b);
            self.out.p2(c);
            self.out.p2(self.obj_com_id);
            self.out.p2(self.obj_selected_slot);
            self.out.p2(self.obj_selected_com_id);
        }
        self.mark_selected(b, c);
    }

    fn do_action_inventory_button(&mut self, action: i32, a: i32, b: i32, c: i32) {
        // Java 377's inventory buttons use their own transformed layouts.
        if self.revision.is_377() {
            match action {
                x if x == MiniMenuAction::INV_BUTTON1 => {
                    super::super::outbound_377::inv_button1_377(&mut self.out, a, b, c);
                }
                x if x == MiniMenuAction::INV_BUTTON2 => {
                    super::super::outbound_377::inv_button2_377(&mut self.out, a, b, c);
                }
                x if x == MiniMenuAction::INV_BUTTON3 => {
                    super::super::outbound_377::inv_button3_377(&mut self.out, a, b, c);
                }
                x if x == MiniMenuAction::INV_BUTTON4 => {
                    super::super::outbound_377::inv_button4_377(&mut self.out, a, b, c);
                }
                _ => {
                    super::super::outbound_377::inv_button5_377(&mut self.out, a, b, c);
                }
            }
        } else {
            self.send_inventory_button_legacy(action, a, b, c);
        }
    }

    fn send_inventory_button_legacy(&mut self, action: i32, a: i32, b: i32, c: i32) {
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

    fn do_action_if_button(&mut self, c: i32) {
        // TS 9144-9154: `clientButton` runs for any positive client
        // code and can veto the send. Handled codes either open a
        // prompt (social), arm a timer (logout) or cycle the design
        // kit; the logout/accept-design arms return `true` so the
        // click is sent, everything else returns `false`.
        let client_code = self
            .if_(c as usize)
            .map(|com| com.client_code)
            .unwrap_or(-1);
        let mut notify = true;
        if client_code > 0 {
            notify = self.client_button(c);
        }
        if notify {
            self.send_if_button(c);
        }
    }

    fn send_if_button(&mut self, c: i32) {
        if self.revision.is_377() {
            super::super::outbound_377::if_button(&mut self.out, c);
        } else {
            self.out.p1_enc(self.client_opcode(ClientProt::IF_BUTTON));
            self.out.p2(c);
        }
    }

    fn do_action_toggle_button(&mut self, c: i32) {
        self.send_if_button(c);
        // An owned script copy: the varp writes below need `&mut self`
        // while the script is read (the view borrow would conflict).
        let script = self.action_script(c);
        if let Some(script) = script {
            // TS 9163-9169: scripts[0][0] == 5 flips varp scripts[0][1].
            if script.first() == Some(&5) {
                let varp = script.get(1).copied().unwrap_or(0);
                let current = self.var.get(varp as usize).copied().unwrap_or(0);
                grow_write(&mut self.var, varp, 1 - current);
                self.client_var(varp);
                self.redraw_side = true;
            }
        }
    }

    fn do_action_select_button(&mut self, c: i32) {
        self.send_if_button(c);
        let script = self.action_script(c);
        let operand = self.action_script_operand(c);
        if let Some(script) = script {
            // TS 9172-9183: scripts[0][0] == 5 sets varp scripts[0][1]
            // to scriptOperand[0] when it differs.
            if script.first() == Some(&5) {
                let varp = script.get(1).copied().unwrap_or(0);
                if let Some(operand) = operand {
                    if self.var.get(varp as usize).copied() != Some(operand) {
                        grow_write(&mut self.var, varp, operand);
                        self.client_var(varp);
                        self.redraw_side = true;
                    }
                }
            }
        }
    }

    fn action_script(&self, c: i32) -> Option<Vec<i32>> {
        let component = self.if_(c as usize)?;
        component.scripts.as_ref()?.first().cloned()
    }

    fn action_script_operand(&self, c: i32) -> Option<i32> {
        let component = self.if_(c as usize)?;
        component.script_operand.as_ref()?.first().copied()
    }

    fn do_action_pause_button(&mut self, c: i32) {
        // TS 9186-9191: RESUME_PAUSEBUTTON, not IF_BUTTON.
        if !self.resumed_pause_button {
            if self.revision.is_377() {
                super::super::outbound_377::resume_pausebutton_377(&mut self.out, c);
            } else {
                self.out
                    .p1_enc(self.client_opcode(ClientProt::RESUME_PAUSEBUTTON));
                self.out.p2(c);
            }
            self.resumed_pause_button = true;
        }
    }

    fn do_action_abuse_report(&mut self, option_id: i32) {
        let option = self.menu_option[option_id as usize].clone();
        if let Some(tag) = option.find("@whi@") {
            if !self.revision.is_274() && self.main_modal_id != -1 {
                self.add_chat(
                    0,
                    "Please close the interface you have open before using 'report abuse'",
                    "",
                );
            } else {
                self.close_modal();
                self.report_abuse_input = option[tag + 5..].trim().to_string();
                self.report_abuse_mute_option = false;
                let report = self
                    .ifaces_merged()
                    .find(|com| com.client_code == CC_REPORT_INPUT)
                    .map(|com| com.layer_id);
                if let Some(layer_id) = report {
                    self.report_abuse_com_id = layer_id;
                    self.main_modal_id = layer_id;
                }
            }
        }
    }
}

fn is_held_operation(action: i32) -> bool {
    matches!(
        action,
        MiniMenuAction::OP_HELD1
            | MiniMenuAction::OP_HELD2
            | MiniMenuAction::OP_HELD3
            | MiniMenuAction::OP_HELD4
            | MiniMenuAction::OP_HELD5
    )
}

fn is_inventory_button(action: i32) -> bool {
    matches!(
        action,
        MiniMenuAction::INV_BUTTON1
            | MiniMenuAction::INV_BUTTON2
            | MiniMenuAction::INV_BUTTON3
            | MiniMenuAction::INV_BUTTON4
            | MiniMenuAction::INV_BUTTON5
    )
}
