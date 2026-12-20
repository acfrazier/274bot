use super::super::*;

enum PrivateChatLineKind {
    None,
    Visible,
    Increment,
}

enum ChatLineKind {
    None,
    Increment,
    Public,
    Private,
    Trade,
    Duel,
}

impl Client {
    pub(crate) fn add_private_chat_options(&mut self) {
        if self.split_private_chat == 0 {
            return;
        }
        let mut line = if self.reboot_timer != 0 { 1 } else { 0 };
        for i in 0..100 {
            if self.chat_text[i].is_empty() {
                continue;
            }
            let r#type = self.chat_type[i];
            let sender = self.chat_sender(i);
            match self.classify_private_chat_line(r#type, &sender) {
                PrivateChatLineKind::Visible => {
                    let y = 329 - line * 13;
                    if private_chat_hit(self.shell.mouse_x, self.shell.mouse_y, y) {
                        self.add_private_chat_sender_options(&sender);
                    }
                    line += 1;
                    if line >= 5 {
                        return;
                    }
                }
                PrivateChatLineKind::Increment => {
                    line += 1;
                    if line >= 5 {
                        return;
                    }
                }
                PrivateChatLineKind::None => {}
            }
        }
    }

    fn classify_private_chat_line(&self, r#type: i32, sender: &str) -> PrivateChatLineKind {
        if (r#type == 3 || r#type == 7)
            && (r#type == 7
                || self.chat_private_mode == 0
                || (self.chat_private_mode == 1 && self.is_friend(sender)))
        {
            return PrivateChatLineKind::Visible;
        }
        if (r#type == 5 || r#type == 6) && self.chat_private_mode < 2 {
            return PrivateChatLineKind::Increment;
        }
        PrivateChatLineKind::None
    }

    fn add_private_chat_sender_options(&mut self, sender: &str) {
        if self.staffmodlevel != 0 {
            let option = format!("Report abuse @whi@{sender}");
            self.push_option(
                option,
                MiniMenuAction::_PRIORITY + MiniMenuAction::ABUSE_REPORT,
                0,
                0,
                0,
            );
        }
        let option = format!("Add ignore @whi@{sender}");
        self.push_option(
            option,
            MiniMenuAction::_PRIORITY + MiniMenuAction::IGNORELIST_ADD,
            0,
            0,
            0,
        );
        let option = format!("Add friend @whi@{sender}");
        self.push_option(
            option,
            MiniMenuAction::_PRIORITY + MiniMenuAction::FRIENDLIST_ADD,
            0,
            0,
            0,
        );
    }

    pub(crate) fn add_chat_options(&mut self, _mouse_x: i32, mouse_y: i32) {
        let mut line = 0;
        for i in 0..100 {
            if self.chat_text[i].is_empty() {
                continue;
            }
            let r#type = self.chat_type[i];
            let y = self.chat_scroll_pos + 70 + 4 - line * 14;
            if y < -20 {
                break;
            }
            let sender = self.chat_sender(i);
            match self.classify_chat_line(r#type, &sender) {
                ChatLineKind::Increment => line += 1,
                ChatLineKind::Public => {
                    if self.chat_sender_is_not_self(&sender) {
                        self.add_chat_sender_options(mouse_y, y, &sender);
                    }
                    line += 1;
                }
                ChatLineKind::Private => {
                    self.add_chat_sender_options(mouse_y, y, &sender);
                    line += 1;
                }
                ChatLineKind::Trade => {
                    self.add_trade_chat_line_option(mouse_y, y, &sender);
                    line += 1;
                }
                ChatLineKind::Duel => {
                    self.add_duel_chat_line_option(mouse_y, y, &sender);
                    line += 1;
                }
                ChatLineKind::None => {}
            }
        }
    }

    fn chat_sender(&self, index: usize) -> String {
        let mut sender = self.chat_username[index].clone();
        if sender.starts_with("@cr1@") || sender.starts_with("@cr2@") {
            sender = sender[5..].to_string();
        }
        sender
    }

    fn classify_chat_line(&self, r#type: i32, sender: &str) -> ChatLineKind {
        match r#type {
            0 => ChatLineKind::Increment,
            1 | 2
                if r#type == 1
                    || self.chat_public_mode == 0
                    || (self.chat_public_mode == 1 && self.is_friend(sender)) =>
            {
                ChatLineKind::Public
            }
            3 | 7
                if self.split_private_chat == 0
                    && (r#type == 7
                        || self.chat_private_mode == 0
                        || (self.chat_private_mode == 1 && self.is_friend(sender))) =>
            {
                ChatLineKind::Private
            }
            4 if self.chat_trade_mode == 0
                || (self.chat_trade_mode == 1 && self.is_friend(sender)) =>
            {
                ChatLineKind::Trade
            }
            5 | 6 if self.split_private_chat == 0 && self.chat_private_mode < 2 => {
                ChatLineKind::Increment
            }
            8 if self.chat_trade_mode == 0
                || (self.chat_trade_mode == 1 && self.is_friend(sender)) =>
            {
                ChatLineKind::Duel
            }
            _ => ChatLineKind::None,
        }
    }

    fn chat_sender_is_not_self(&self, sender: &str) -> bool {
        // TS 2687: `localPlayer && sender !== localPlayer.name`.
        match &self.local_player {
            None => false,
            Some(player) => player.name.as_deref() != Some(sender),
        }
    }

    fn add_chat_sender_options(&mut self, mouse_y: i32, y: i32, sender: &str) {
        if mouse_y <= y - 14 || mouse_y > y {
            return;
        }
        if self.staffmodlevel >= 1 {
            let option = format!("Report abuse @whi@{sender}");
            self.push_option(option, MiniMenuAction::ABUSE_REPORT, 0, 0, 0);
        }
        let option = format!("Add ignore @whi@{sender}");
        self.push_option(option, MiniMenuAction::IGNORELIST_ADD, 0, 0, 0);
        let option = format!("Add friend @whi@{sender}");
        self.push_option(option, MiniMenuAction::FRIENDLIST_ADD, 0, 0, 0);
    }

    fn add_trade_chat_line_option(&mut self, mouse_y: i32, y: i32, sender: &str) {
        if mouse_y <= y - 14 || mouse_y > y {
            return;
        }
        let option = format!("Accept trade @whi@{sender}");
        self.push_option(option, MiniMenuAction::ACCEPT_TRADEREQ, 0, 0, 0);
    }

    fn add_duel_chat_line_option(&mut self, mouse_y: i32, y: i32, sender: &str) {
        if mouse_y <= y - 14 || mouse_y > y {
            return;
        }
        let option = format!("Accept duel @whi@{sender}");
        self.push_option(option, MiniMenuAction::ACCEPT_DUELREQ, 0, 0, 0);
    }
}

fn private_chat_hit(mouse_x: i32, mouse_y: i32, y: i32) -> bool {
    mouse_x > 4 && mouse_x < 516 && mouse_y - 4 > y - 10 && mouse_y - 4 <= y + 3
}
