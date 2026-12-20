// Focused Client implementation slice.
use super::*;

const SIDE_ICON_HITS: [(i32, i32, i32, i32, usize); 14] = [
    (539, 573, 169, 204, 0),
    (569, 599, 168, 204, 1),
    (597, 627, 168, 204, 2),
    (625, 669, 168, 202, 3),
    (666, 696, 168, 204, 4),
    (694, 724, 168, 204, 5),
    (722, 756, 169, 204, 6),
    (540, 574, 466, 501, 7),
    (572, 602, 466, 502, 8),
    (599, 629, 466, 502, 9),
    (627, 671, 467, 501, 10),
    (669, 699, 466, 502, 11),
    (696, 726, 466, 502, 12),
    (724, 758, 466, 501, 13),
];

impl Client {
    pub fn add_chat(&mut self, r#type: i32, text: &str, sender: &str) {
        if !self.revision.is_377() && r#type == 0 && self.tut_com_id != -1 {
            self.tut_com_message = Some(text.to_string());
            self.shell.mouse_click_button = 0;
        }
        if self.chat_modal_id == -1 {
            self.redraw_chat = true;
        }
        self.chat_seq += 1;
        for i in (1..100).rev() {
            self.chat_type[i] = self.chat_type[i - 1];
            self.chat_username[i] = std::mem::take(&mut self.chat_username[i - 1]);
            self.chat_text[i] = std::mem::take(&mut self.chat_text[i - 1]);
        }
        self.chat_type[0] = r#type;
        self.chat_username[0] = sender.to_string();
        self.chat_text[0] = text.to_string();
    }

    pub fn apply_message_game(&mut self, payload: &mut Packet) {
        let message = payload.gjstr();

        if message.ends_with(":tradereq:") {
            let player = message[..message.find(':').unwrap_or(0)].to_string();
            let username = JString::to_userhash(&player) as i64;
            let mut ignored = false;
            for i in 0..self.ignore_count {
                if self.ignore_userhash[i as usize] == username {
                    ignored = true;
                    break;
                }
            }
            if !ignored && self.chat_disabled == 0 {
                self.add_chat(4, "wishes to trade with you.", &player);
            }
        } else if message.ends_with(":duelreq:") {
            let player = message[..message.find(':').unwrap_or(0)].to_string();
            let username = JString::to_userhash(&player) as i64;
            let mut ignored = false;
            for i in 0..self.ignore_count {
                if self.ignore_userhash[i as usize] == username {
                    ignored = true;
                    break;
                }
            }
            if !ignored && self.chat_disabled == 0 {
                self.add_chat(8, "wishes to duel with you.", &player);
            }
        } else {
            self.add_chat(0, &message, "");
        }
    }

    pub fn is_friend(&self, username: &str) -> bool {
        if username.is_empty() {
            return false;
        }
        for i in 0..self.friend_count {
            if username.eq_ignore_ascii_case(&self.friend_username[i as usize]) {
                return true;
            }
        }
        match &self.local_player {
            None => false,
            Some(p) => p
                .name
                .as_deref()
                .is_some_and(|n| username.eq_ignore_ascii_case(n)),
        }
    }

    pub fn add_friend(&mut self, userhash: i64) {
        if userhash == 0 {
            return;
        }
        if (self.friend_count >= 100 && self.members_account != 1) || self.friend_count >= 200 {
            self.add_chat(
                0,
                "Your friendlist is full. Max of 100 for free users, and 200 for members",
                "",
            );
            return;
        }
        let display_name = JString::to_screen_name(&JString::to_raw_username(userhash));
        for i in 0..self.friend_count {
            if self.friend_userhash[i as usize] == userhash {
                self.add_chat(
                    0,
                    &format!("{display_name} is already on your friend list"),
                    "",
                );
                return;
            }
        }
        for i in 0..self.ignore_count {
            if self.ignore_userhash[i as usize] == userhash {
                self.add_chat(
                    0,
                    &format!("Please remove {display_name} from your ignore list first"),
                    "",
                );
                return;
            }
        }
        let Some(local_name) = self.local_player.as_ref().and_then(|p| p.name.clone()) else {
            return;
        };
        if display_name != local_name {
            self.friend_username[self.friend_count as usize] = display_name;
            self.friend_userhash[self.friend_count as usize] = userhash;
            self.friend_node_id[self.friend_count as usize] = 0;
            self.friend_count += 1;
            self.redraw_side = true;
            self.out
                .p1_enc(self.client_opcode(ClientProt::FRIENDLIST_ADD));
            self.out.p8(userhash);
        }
    }

    pub fn add_ignore(&mut self, userhash: i64) {
        if userhash == 0 {
            return;
        }
        if self.ignore_count >= 100 {
            self.add_chat(0, "Your ignore list is full. Max of 100 hit", "");
            return;
        }
        let display_name = JString::to_screen_name(&JString::to_raw_username(userhash));
        for i in 0..self.ignore_count {
            if self.ignore_userhash[i as usize] == userhash {
                self.add_chat(
                    0,
                    &format!("{display_name} is already on your ignore list"),
                    "",
                );
                return;
            }
        }
        for i in 0..self.friend_count {
            if self.friend_userhash[i as usize] == userhash {
                self.add_chat(
                    0,
                    &format!("Please remove {display_name} from your friend list first"),
                    "",
                );
                return;
            }
        }
        self.ignore_userhash[self.ignore_count as usize] = userhash;
        self.ignore_count += 1;
        self.redraw_side = true;
        self.out
            .p1_enc(self.client_opcode(ClientProt::IGNORELIST_ADD));
        self.out.p8(userhash);
    }

    pub fn del_friend(&mut self, userhash: i64) {
        if userhash == 0 {
            return;
        }
        for i in 0..self.friend_count {
            if self.friend_userhash[i as usize] == userhash {
                self.friend_count -= 1;
                self.redraw_side = true;
                for j in i..self.friend_count {
                    self.friend_username[j as usize] =
                        std::mem::take(&mut self.friend_username[(j + 1) as usize]);
                    self.friend_node_id[j as usize] = self.friend_node_id[(j + 1) as usize];
                    self.friend_userhash[j as usize] = self.friend_userhash[(j + 1) as usize];
                }
                self.out
                    .p1_enc(self.client_opcode(ClientProt::FRIENDLIST_DEL));
                self.out.p8(userhash);
                return;
            }
        }
    }

    pub fn del_ignore(&mut self, userhash: i64) {
        if userhash == 0 {
            return;
        }
        for i in 0..self.ignore_count {
            if self.ignore_userhash[i as usize] == userhash {
                self.ignore_count -= 1;
                self.redraw_side = true;
                for j in i..self.ignore_count {
                    self.ignore_userhash[j as usize] = self.ignore_userhash[(j + 1) as usize];
                }
                self.out
                    .p1_enc(self.client_opcode(ClientProt::IGNORELIST_DEL));
                self.out.p8(userhash);
                return;
            }
        }
    }

    pub fn apply_update_ignorelist(&mut self, payload: &mut Packet, psize: i32) {
        self.ignore_count = (psize / 8).min(100);
        for i in 0..self.ignore_count {
            self.ignore_userhash[i as usize] = payload.g8();
        }
    }

    pub fn apply_chat_filter_settings(&mut self, payload: &mut Packet) {
        self.chat_public_mode = payload.g1();
        self.chat_private_mode = payload.g1();
        self.chat_trade_mode = payload.g1();
        self.redraw_chat_mode = true;
        self.redraw_chat = true;
    }

    pub fn apply_message_private(&mut self, payload: &mut Packet, psize: i32) {
        let from = payload.g8();
        let message_id = payload.g4();
        let staff_mod_level = payload.g1();

        let mut ignored = false;
        for i in 0..100 {
            if self.private_message_ids[i] == message_id {
                ignored = true;
                break;
            }
        }
        if staff_mod_level <= 1 {
            for i in 0..self.ignore_count {
                if self.ignore_userhash[i as usize] == from {
                    ignored = true;
                    break;
                }
            }
        }

        if !ignored && self.chat_disabled == 0 {
            self.private_message_ids[self.private_message_count as usize] = message_id;
            self.private_message_count = (self.private_message_count + 1) % 100;

            let uncompressed = WordPack::unpack(payload, (psize - 13) as usize);
            let filtered = WordFilter::filter(&uncompressed);
            let sender = JString::to_screen_name(&JString::to_raw_username(from));
            if staff_mod_level == 2 || staff_mod_level == 3 {
                self.add_chat(7, &filtered, &format!("@cr2@{sender}"));
            } else if staff_mod_level == 1 {
                self.add_chat(7, &filtered, &format!("@cr1@{sender}"));
            } else {
                self.add_chat(3, &filtered, &sender);
            }
        }
    }

    pub fn apply_friendlist_loaded(&mut self, payload: &mut Packet) {
        self.friend_server_status = payload.g1();
        self.redraw_side = true;
    }

    pub fn apply_update_friendlist(&mut self, payload: &mut Packet) {
        let username = payload.g8();
        let world = payload.g1();
        self.update_friend_377_289(username, world);
    }

    pub(super) fn update_friend_377_289(&mut self, username: i64, world: i32) {
        let mut display_name = Some(JString::to_screen_name(&JString::to_raw_username(username)));
        for i in 0..self.friend_count {
            if self.friend_userhash[i as usize] == username {
                if self.friend_node_id[i as usize] != world {
                    self.friend_node_id[i as usize] = world;
                    self.redraw_side = true;
                    if world > 0 {
                        let name = display_name.as_deref().unwrap_or("");
                        self.add_chat(5, &format!("{name} has logged in."), "");
                    }
                    if world == 0 {
                        let name = display_name.as_deref().unwrap_or("");
                        self.add_chat(5, &format!("{name} has logged out."), "");
                    }
                }
                display_name = None;
                break;
            }
        }

        if let Some(display_name) = display_name {
            if self.friend_count < 200 {
                self.friend_userhash[self.friend_count as usize] = username;
                self.friend_username[self.friend_count as usize] = display_name;
                self.friend_node_id[self.friend_count as usize] = world;
                self.friend_count += 1;
                self.redraw_side = true;
            }
        }

        self.sort_friendlist();
    }

    fn sort_friendlist(&mut self) {
        let mut sorted = false;
        while !sorted {
            sorted = true;
            for i in 0..self.friend_count - 1 {
                if (self.friend_node_id[i as usize] != self.node_id
                    && self.friend_node_id[(i + 1) as usize] == self.node_id)
                    || (self.friend_node_id[i as usize] == 0
                        && self.friend_node_id[(i + 1) as usize] != 0)
                {
                    let (row, next) = (i as usize, (i + 1) as usize);
                    self.friend_node_id.swap(row, next);
                    self.friend_username.swap(row, next);
                    self.friend_userhash.swap(row, next);
                    self.redraw_side = true;
                    sorted = false;
                }
            }
        }
    }

    pub fn handle_tab_clicks(&mut self) {
        if self.fullscreen_interface_id_0 != -1 {
            return;
        }
        if self.shell.mouse_click_button == 0 {
            return;
        }
        let (x, y) = (self.shell.mouse_click_x, self.shell.mouse_click_y);

        for (left, right, top, bottom, icon) in SIDE_ICON_HITS {
            if left <= x && x <= right && top <= y && y <= bottom && self.side_icon[icon] != -1 {
                self.active_icon = icon as i32;
                self.redraw_side = true;
                self.redraw_icons = true;
                return;
            }
        }
    }

    pub fn handle_obj_drag(&mut self) {
        if self.obj_drag_area == 0 {
            return;
        }
        self.obj_drag_cycles += 1;
        if self.shell.mouse_x > self.obj_grab_x + 5
            || self.shell.mouse_x < self.obj_grab_x - 5
            || self.shell.mouse_y > self.obj_grab_y + 5
            || self.shell.mouse_y < self.obj_grab_y - 5
        {
            self.obj_grab_threshold = true;
        }
        if self.shell.mouse_button != 0 {
            return;
        }
        if self.obj_drag_area == 2 {
            self.redraw_side = true;
        }
        if self.obj_drag_area == 3 {
            self.redraw_chat = true;
        }
        self.obj_drag_area = 0;
        if self.obj_grab_threshold && self.obj_drag_cycles >= 5 {
            // drop: re-walk the pointer so `hovered_slot`/`hovered_slot_com_id`
            // are the live drop target, not the pre-drag hover (TS 2247-2248).
            self.hovered_slot_com_id = -1;
            self.update_if_pointer();
            if self.hovered_slot_com_id == self.obj_drag_com_id
                && self.hovered_slot != self.obj_drag_slot
            {
                self.finish_obj_drag();
            }
        } else if (self.one_mouse_button == 1
            || self.is_add_friend_option(self.menu_num_entries - 1))
            && self.menu_num_entries > 2
        {
            // TS 2291-2293: a quick release without a grab opens the
            // multi-entry menu instead.
            self.open_menu();
        } else if self.menu_num_entries > 0 {
            // TS 2294-2296: a quick release falls back to the last menu
            // entry (the left-click Wear/Eat/Drop the drag grabbed).
            self.doAction(self.menu_num_entries - 1);
        }
        // TS 2298-2299: with the drop consumed, reset the outline timeout
        // and clear the click so the tab/side/main/chat click handlers that
        // run after this tick don't also fire on the release frame.
        self.selected_cycle = 10;
        self.shell.mouse_click_button = 0;
    }

    fn finish_obj_drag(&mut self) {
        let com_id = self.obj_drag_com_id as usize;
        let src = self.obj_drag_slot as usize;
        let dst = self.hovered_slot as usize;
        let client_code = self.if_(com_id).map(|com| com.client_code).unwrap_or(-1);
        let obj_replace = self.if_(com_id).map(|com| com.obj_replace).unwrap_or(false);
        if let Some(com) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            let mut mode = 0;
            if self.bank_arrange_mode == 1 && client_code == CC_BANKMODE {
                mode = 1;
            }
            if com
                .link_obj_type
                .as_ref()
                .is_some_and(|t| t.get(dst).copied().unwrap_or(0) <= 0)
            {
                mode = 0;
            }
            match (
                obj_replace,
                com.link_obj_type.as_mut(),
                com.link_obj_number.as_mut(),
            ) {
                (true, Some(t), Some(n)) => {
                    t[dst] = t[src];
                    n[dst] = n[src];
                    t[src] = -1;
                    n[src] = 0;
                }
                (_, _, _) if mode == 1 => {
                    let mut s = self.obj_drag_slot;
                    while s != self.hovered_slot {
                        if s > self.hovered_slot {
                            com.swap_slots(s as usize, (s - 1) as usize);
                            s -= 1;
                        } else {
                            com.swap_slots(s as usize, (s + 1) as usize);
                            s += 1;
                        }
                    }
                }
                _ => {
                    com.swap_slots(src, dst);
                }
            }
            self.send_obj_drag(mode);
        }
    }

    fn send_obj_drag(&mut self, mode: i32) {
        if self.revision.is_377() {
            super::super::outbound_377::inv_buttond_377(
                &mut self.out,
                self.obj_drag_com_id,
                self.obj_drag_slot,
                self.hovered_slot,
                mode,
            );
        } else {
            self.out.p1_enc(self.client_opcode(ClientProt::INV_BUTTOND));
            self.out.p2(self.obj_drag_com_id);
            self.out.p2(self.obj_drag_slot);
            self.out.p2(self.hovered_slot);
            self.out.p1(mode);
        }
    }

    pub(crate) fn obj_drag_start(&mut self, com_id: i32, slot: i32, x: i32, y: i32) -> bool {
        let Some(com) = self.if_(com_id as usize) else {
            return false;
        };
        if !(com.obj_swap || com.obj_replace) {
            return false;
        }
        if com
            .link_obj_type
            .as_ref()
            .is_some_and(|t| t.get(slot as usize).copied().unwrap_or(0) <= 0)
        {
            return false;
        }
        // Copy the modal layer before the writes: `if_` borrows the whole
        // client (the shared decode is behind an `Arc`), so the mutable
        // drag-state stores below need the borrow to end first.
        let layer_id = com.layer_id;
        self.obj_grab_threshold = false;
        self.obj_drag_cycles = 0;
        self.obj_drag_com_id = com_id;
        self.obj_drag_slot = slot;
        self.obj_drag_area = 2;
        self.obj_grab_x = x;
        self.obj_grab_y = y;
        if layer_id == self.main_modal_id {
            self.obj_drag_area = 1;
        }
        if layer_id == self.chat_modal_id {
            self.obj_drag_area = 3;
        }
        true
    }

    fn open_friend_input(&mut self, client_code: i32) {
        let (input_type, header) = if client_code == CC_ADD_FRIEND {
            (1, "Enter name of friend to add to list")
        } else if client_code == CC_DEL_FRIEND {
            (2, "Enter name of friend to delete from list")
        } else {
            return;
        };
        self.redraw_chat = true;
        self.clear_name_dialog_mode_377();
        self.dialog_input_open = false;
        self.social_input_open = true;
        self.social_input = String::new();
        self.social_input_type = input_type;
        self.social_input_header = header.into();
    }

    fn open_ignore_input(&mut self, client_code: i32) {
        let (input_type, header) = if client_code == CC_ADD_IGNORE {
            (4, "Enter name of player to add to list")
        } else {
            (5, "Enter name of player to delete from list")
        };
        self.redraw_chat = true;
        self.clear_name_dialog_mode_377();
        self.dialog_input_open = false;
        self.social_input_open = true;
        self.social_input = String::new();
        self.social_input_type = input_type;
        self.social_input_header = header.into();
    }

    fn step_kit_design(&mut self, client_code: i32) {
        let part = ((client_code - CC_CHANGE_HEAD_L) / 2) as usize;
        let direction = client_code & 0x1;
        let mut kit = self.idk_design_part[part];
        if kit == -1 {
            return;
        }
        let want = part as i32 + if self.idk_design_gender { 0 } else { 7 };
        for _ in 0..self.cache.idks.len() {
            if direction == 0 {
                kit -= 1;
                if kit < 0 {
                    kit = self.cache.idks.len() as i32 - 1;
                }
            } else {
                kit += 1;
                if kit >= self.cache.idks.len() as i32 {
                    kit = 0;
                }
            }
            if let Some(idk) = self.cache.idks.get(kit as usize) {
                if !idk.disable && idk.part == want {
                    self.idk_design_part[part] = kit;
                    self.idk_design_redraw = true;
                    break;
                }
            }
        }
    }

    fn step_colour_design(&mut self, client_code: i32) {
        let part = ((client_code - CC_RECOLOUR_HAIR_L) / 2) as usize;
        let direction = client_code & 0x1;
        let mut colour = self.idk_design_colour[part];
        if direction == 0 {
            colour -= 1;
            if colour < 0 {
                colour = recol1d()[part].len() as i32 - 1;
            }
        } else {
            colour += 1;
            if colour >= recol1d()[part].len() as i32 {
                colour = 0;
            }
        }
        self.idk_design_colour[part] = colour;
        self.idk_design_redraw = true;
    }

    fn send_design(&mut self) {
        if self.revision.is_377() {
            super::super::outbound_377::idk_savedesign_377(
                &mut self.out,
                if self.idk_design_gender { 0 } else { 1 },
                &self.idk_design_part,
                &self.idk_design_colour,
            );
        } else {
            self.out
                .p1_enc(self.client_opcode(ClientProt::IDK_SAVEDESIGN));
            self.out.p1(if self.idk_design_gender { 0 } else { 1 });
            for i in 0..7 {
                self.out.p1(self.idk_design_part[i]);
            }
            for i in 0..5 {
                self.out.p1(self.idk_design_colour[i]);
            }
        }
    }

    pub fn client_button(&mut self, com_id: i32) -> bool {
        let Some(client_code) = self.if_(com_id as usize).map(|com| com.client_code) else {
            return false;
        };
        if self.friend_server_status == 2 {
            self.open_friend_input(client_code);
        }

        if client_code == CC_LOGOUT {
            self.pending_local_idle_request = false;
            self.logout_timer = 250;
            return true;
        }
        if client_code == CC_ADD_IGNORE || client_code == CC_DEL_IGNORE {
            self.open_ignore_input(client_code);
            return false;
        }
        if self.handle_design_button(client_code) {
            return client_code == CC_ACCEPT_DESIGN;
        }
        self.handle_report_abuse_button(client_code);
        false
    }

    fn handle_design_button(&mut self, client_code: i32) -> bool {
        if (CC_CHANGE_HEAD_L..=CC_CHANGE_FEET_R).contains(&client_code) {
            self.step_kit_design(client_code);
            return true;
        }
        if (CC_RECOLOUR_HAIR_L..=CC_RECOLOUR_SKIN_R).contains(&client_code) {
            self.step_colour_design(client_code);
            return true;
        }
        if client_code == CC_SWITCH_TO_MALE && !self.idk_design_gender {
            self.idk_design_gender = true;
            self.validate_idk_design();
            return true;
        }
        if client_code == CC_SWITCH_TO_FEMALE && self.idk_design_gender {
            self.idk_design_gender = false;
            self.validate_idk_design();
            return true;
        }
        if client_code == CC_ACCEPT_DESIGN {
            self.send_design();
            return true;
        }
        false
    }

    fn handle_report_abuse_button(&mut self, client_code: i32) {
        if !self.revision.is_377() && client_code == CC_REPORT_MUTE_289 {
            self.report_abuse_mute_option = !self.report_abuse_mute_option;
        } else if !self.revision.is_377()
            && (CC_REPORT_REASON_START..=CC_REPORT_REASON_END_289).contains(&client_code)
        {
            self.report_abuse_289(client_code);
        } else if self.revision.is_377() && client_code == CC_REPORT_MUTE_377 {
            self.report_abuse_mute_option = !self.report_abuse_mute_option;
        } else if self.revision.is_377()
            && (CC_REPORT_REASON_START..=CC_REPORT_REASON_END_377).contains(&client_code)
        {
            self.report_abuse_377(client_code);
        }
    }

    fn report_abuse_289(&mut self, client_code: i32) {
        self.close_modal();
        if self.report_abuse_input.is_empty() {
            return;
        }
        let userhash = JString::to_userhash(&self.report_abuse_input) as i64;
        self.out
            .p1_enc(self.client_opcode(ClientProt::REPORT_ABUSE));
        self.out.p8(userhash);
        self.out.p1(client_code - CC_REPORT_REASON_START);
        self.out
            .p1(if self.report_abuse_mute_option { 1 } else { 0 });
    }

    fn report_abuse_377(&mut self, client_code: i32) {
        self.close_modal();
        if self.report_abuse_input.is_empty() {
            return;
        }
        let userhash = JString::to_userhash(&self.report_abuse_input) as i64;
        super::super::outbound_377::send_snapshot_377(
            &mut self.out,
            userhash,
            client_code - CC_REPORT_REASON_START,
            self.report_abuse_mute_option,
        );
    }
}
