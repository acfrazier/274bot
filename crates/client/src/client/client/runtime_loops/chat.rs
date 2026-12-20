use super::*;
use crate::client::outbound_377;

// J274 Client.java:10208-10212,10404-10407; Enter is ignored in report abuse.
impl Client {
    pub(super) fn chat_mode_loop_impl(&mut self) {
        if self.fullscreen_interface_id_0 != -1 || self.shell.mouse_click_button != 1 {
            return;
        }
        if self.title_chat_mode_click(6, 106) {
            self.chat_public_mode = (self.chat_public_mode + 1) % 4;
            self.chat_mode_changed();
        }
        if self.title_chat_mode_click(135, 235) {
            self.chat_private_mode = (self.chat_private_mode + 1) % 3;
            self.chat_mode_changed();
        }
        if self.title_chat_mode_click(273, 373) {
            self.chat_trade_mode = (self.chat_trade_mode + 1) % 3;
            self.chat_mode_changed();
        }
        if self.shell.mouse_click_x < 412
            || self.shell.mouse_click_x > 512
            || self.shell.mouse_click_y < 467
            || self.shell.mouse_click_y > 499
        {
            return;
        }
        self.open_report_abuse();
    }

    fn title_chat_mode_click(&self, min_x: i32, max_x: i32) -> bool {
        self.shell.mouse_click_x >= min_x
            && self.shell.mouse_click_x <= max_x
            && self.shell.mouse_click_y >= 467
            && self.shell.mouse_click_y <= 499
    }

    fn chat_mode_changed(&mut self) {
        self.redraw_chat_mode = true;
        self.redraw_chat = true;
        self.chat_mode_packet();
    }

    fn chat_mode_packet(&mut self) {
        self.out
            .p1_enc(self.client_opcode(ClientProt::CHAT_SETMODE));
        self.out.p1(self.chat_public_mode);
        self.out.p1(self.chat_private_mode);
        self.out.p1(self.chat_trade_mode);
    }

    fn open_report_abuse(&mut self) {
        if !self.revision.is_274() && self.main_modal_id != -1 {
            self.add_chat(
                0,
                "Please close the interface you have open before using 'report abuse'",
                "",
            );
            return;
        }
        self.close_modal();
        self.report_abuse_input.clear();
        self.report_abuse_mute_option = false;
        let report = self
            .ifaces_merged()
            .find(|e| e.client_code == CC_REPORT_INPUT)
            .map(|e| e.layer_id);
        if let Some(layer_id) = report {
            self.report_abuse_com_id = layer_id;
            self.main_modal_id = layer_id;
        }
    }

    pub(super) fn consume_chat_key_impl(&mut self, key: i32) {
        if self.main_modal_id != -1 && self.main_modal_id == self.report_abuse_com_id {
            self.consume_report_abuse_key(key);
            return;
        }
        if self.social_input_open {
            self.consume_social_input_key(key);
            return;
        }
        // Java 377 chatbackInputOpen == 2 has a separate name dialog.
        if self.name_dialog_open_377() {
            self.consume_name_dialog_key_377(key);
            return;
        }
        // TS 3022-3047: digits, backspace, and 10/13 submit the amount.
        if self.dialog_input_open {
            self.consume_amount_dialog_key(key);
            return;
        }
        if self.chat_modal_id != -1 || self.fullscreen_interface_id_0 != -1 {
            return;
        }
        self.consume_public_chat_key(key);
    }

    fn consume_report_abuse_key(&mut self, key: i32) {
        if key == 8 {
            self.report_abuse_input.pop();
        } else if ((97..=122).contains(&key)
            || (65..=90).contains(&key)
            || (48..=57).contains(&key)
            || key == 32)
            && self.report_abuse_input.encode_utf16().count() < 12
        {
            self.report_abuse_input
                .push(char::from_u32(key as u32).expect("key range-checked to ASCII"));
        }
    }

    fn consume_social_input_key(&mut self, key: i32) {
        if (32..=122).contains(&key) && self.social_input.len() < 80 {
            self.social_input
                .push(char::from_u32(key as u32).expect("key range-checked to ASCII"));
            self.redraw_chat = true;
        }
        if key == 8 && !self.social_input.is_empty() {
            self.social_input.pop();
            self.redraw_chat = true;
        }
        if key == 13 || key == 10 {
            self.social_input_open = false;
            self.redraw_chat = true;
            self.submit_social_input();
        }
    }

    fn submit_social_input(&mut self) {
        if self.social_input_type == 1 {
            let userhash = JString::to_userhash(&self.social_input) as i64;
            self.add_friend(userhash);
        }
        if self.social_input_type == 2 && self.friend_count > 0 {
            let userhash = JString::to_userhash(&self.social_input) as i64;
            self.del_friend(userhash);
        }
        if self.social_input_type == 3 && !self.social_input.is_empty() {
            self.send_private_social_input();
        }
        if self.social_input_type == 4 && self.ignore_count < 100 {
            let userhash = JString::to_userhash(&self.social_input) as i64;
            self.add_ignore(userhash);
        }
        if self.social_input_type == 5 && self.ignore_count > 0 {
            let userhash = JString::to_userhash(&self.social_input) as i64;
            self.del_ignore(userhash);
        }
    }

    fn send_private_social_input(&mut self) {
        if self.revision.is_377() {
            outbound_377::message_private_377(
                &mut self.out,
                self.social_userhash,
                &self.social_input,
            );
        } else {
            self.out
                .p1_enc(self.client_opcode(ClientProt::MESSAGE_PRIVATE));
            self.out.p1(0);
            let start = self.out.pos;
            self.out.p8(self.social_userhash);
            WordPack::pack(&mut self.out, &self.social_input);
            self.out.psize1((self.out.pos - start) as i32);
        }
        let mut text = JString::to_sentence_case(&self.social_input);
        text = WordFilter::filter(&text);
        let screen_name = JString::to_screen_name(&JString::to_raw_username(self.social_userhash));
        self.add_chat(6, &text, &screen_name);
        if self.chat_private_mode == 2 {
            self.chat_private_mode = 1;
            self.redraw_chat_mode = true;
            self.chat_mode_packet();
        }
    }

    fn consume_amount_dialog_key(&mut self, key: i32) {
        if (48..=57).contains(&key) && self.dialog_input.len() < 10 {
            self.dialog_input
                .push(char::from_u32(key as u32).expect("key range-checked to ASCII"));
            self.redraw_chat = true;
        }
        if key == 8 && !self.dialog_input.is_empty() {
            self.dialog_input.pop();
            self.redraw_chat = true;
        }
        if key == 13 || key == 10 {
            if !self.dialog_input.is_empty() {
                let value: i32 = self.dialog_input.parse().unwrap_or(0);
                self.out
                    .p1_enc(self.client_opcode(ClientProt::RESUME_P_COUNTDIALOG));
                self.out.p4(value);
            }
            self.clear_name_dialog_mode_377();
            self.dialog_input_open = false;
            self.redraw_chat = true;
        }
    }

    // J274 Client.java:10193-10199 counts poll calls, not queued chars.
    fn consume_public_chat_key(&mut self, key: i32) {
        if key >= 32
            && (key <= 122 || (self.chat_input.starts_with("::") && key <= 126))
            && self.chat_input.len() < 80
        {
            self.chat_input
                .push(char::from_u32(key as u32).expect("key range-checked to ASCII"));
            self.redraw_chat = true;
        }
        if key == 8 && !self.chat_input.is_empty() {
            self.chat_input.pop();
            self.redraw_chat = true;
        }
        if (key == 13 || key == 10) && !self.chat_input.is_empty() {
            if self.chat_input.starts_with("::") {
                let input = std::mem::take(&mut self.chat_input);
                let _ = self.send_cheat(&input[2..]);
            } else {
                self.send_public_chat();
            }
            self.chat_input.clear();
            self.redraw_chat = true;
        }
    }

    // TS 3169-3179: filter and echo the sender's own message.
    fn send_public_chat(&mut self) {
        let (colour, effect, body) = self.public_chat_prefixes();
        self.write_public_chat(colour, effect, &body);
        let text = WordFilter::filter(&JString::to_sentence_case(&body));
        self.echo_public_chat(&text, colour, effect);
        let name = self.public_chat_sender_name();
        let sender = if self.staffmodlevel == 2 {
            format!("@cr2@{name}")
        } else if self.staffmodlevel == 1 {
            format!("@cr1@{name}")
        } else {
            name
        };
        self.add_chat(2, &text, &sender);
        // TS 3183-3189: sending while off switches to friends.
        if self.chat_public_mode == 2 {
            self.chat_public_mode = 3;
            self.redraw_chat_mode = true;
            self.chat_mode_packet();
        }
    }

    fn public_chat_prefixes(&mut self) -> (i32, i32, String) {
        if self.revision.is_377() {
            let (colour, effect, body) = outbound_377::public_chat_prefixes_377(&self.chat_input);
            return (colour, effect, body.to_string());
        }
        let mut text = self.chat_input.clone();
        let mut colour = 0;
        for (prefix, value) in [
            ("yellow:", 0),
            ("red:", 1),
            ("green:", 2),
            ("cyan:", 3),
            ("purple:", 4),
            ("white:", 5),
            ("flash1:", 6),
            ("flash2:", 7),
            ("flash3:", 8),
            ("glow1:", 9),
            ("glow2:", 10),
            ("glow3:", 11),
        ] {
            if text.starts_with(prefix) {
                colour = value;
                text = text[prefix.len()..].to_string();
            }
        }
        let mut effect = 0;
        if self.revision.is_289() {
            for (prefix, value) in [
                ("wave2:", 2),
                ("wave:", 1),
                ("shake:", 3),
                ("scroll:", 4),
                ("slide:", 5),
            ] {
                if text.starts_with(prefix) {
                    effect = value;
                    text = text[prefix.len()..].to_string();
                    break;
                }
            }
        } else {
            if text.starts_with("wave:") {
                effect = 1;
                text = text[5..].to_string();
            }
            if text.starts_with("scroll:") {
                effect = 2;
                text = text[7..].to_string();
            }
        }
        (colour, effect, text)
    }

    fn write_public_chat(&mut self, colour: i32, effect: i32, body: &str) {
        if self.revision.is_377() {
            outbound_377::message_public_377(&mut self.out, colour, effect, body);
        } else {
            self.out
                .p1_enc(self.client_opcode(ClientProt::MESSAGE_PUBLIC));
            self.out.p1(0);
            let start = self.out.pos;
            self.out.p1(colour);
            self.out.p1(effect);
            WordPack::pack(&mut self.out, body);
            self.out.psize1((self.out.pos - start) as i32);
        }
    }

    fn echo_public_chat(&mut self, text: &str, colour: i32, effect: i32) {
        if let Some(p) = self.local_player.as_mut() {
            if p.name.is_some() {
                p.chat_message = Some(text.to_string());
                p.chat_colour = colour;
                p.chat_effect = effect;
                p.chat_timer = 150;
            }
        }
    }

    fn public_chat_sender_name(&self) -> String {
        self.local_player
            .as_ref()
            .and_then(|p| p.name.clone())
            .or_else(|| {
                let user = self.login_user.clone();
                (!user.is_empty()).then_some(user)
            })
            .unwrap_or_else(|| "player".to_string())
    }
}
