// Focused Client implementation slice.
use super::super::*;

#[derive(Default)]
struct ComponentUpdate {
    text: Option<String>,
    button_type: Option<i32>,
    colour: Option<i32>,
    scroll_height: Option<i32>,
}

impl Client {
    pub(super) fn component_friends(&mut self, com_id: i32, mut client_code: i32) {
        let mut update = ComponentUpdate::default();
        if client_code == CC_FRIENDS_START && self.friend_server_status == 0 {
            update.text = Some("Loading friend list".into());
            update.button_type = Some(0);
        } else if client_code == CC_FRIENDS_START && self.friend_server_status == 1 {
            update.text = Some("Connecting to friendserver".into());
            update.button_type = Some(0);
        } else if client_code == 2 && self.friend_server_status != 2 {
            update.text = Some("Please wait...".into());
            update.button_type = Some(0);
        } else {
            let mut count = self.friend_count;
            if self.friend_server_status != 2 {
                count = 0;
            }
            if client_code > 700 {
                client_code -= 601;
            } else {
                client_code -= 1;
            }
            if client_code >= count {
                update.text = Some(String::new());
                update.button_type = Some(0);
            } else {
                update.text = Some(self.friend_username[client_code as usize].clone());
                update.button_type = Some(1);
            }
        }
        self.apply_component_update(com_id, update);
    }

    pub(super) fn component_friend_updates(&mut self, com_id: i32, mut client_code: i32) {
        let mut update = ComponentUpdate::default();
        let mut count = self.friend_count;
        if self.friend_server_status != 2 {
            count = 0;
        }
        if client_code > 800 {
            client_code -= 701;
        } else {
            client_code -= 101;
        }
        if client_code >= count {
            update.text = Some(String::new());
            update.button_type = Some(0);
        } else {
            let node = self.friend_node_id[client_code as usize];
            update.text = Some(if node == 0 {
                "@red@Offline".into()
            } else if node == self.node_id {
                format!("@gre@World-{}", node - 9)
            } else {
                format!("@yel@World-{}", node - 9)
            });
            update.button_type = Some(1);
        }
        self.apply_component_update(com_id, update);
    }

    pub(super) fn component_friend_size(&mut self, com_id: i32, height: i32) {
        let mut count = self.friend_count;
        if self.friend_server_status != 2 {
            count = 0;
        }
        let mut scroll_height = count * 15 + 20;
        if scroll_height <= height {
            scroll_height = height + 1;
        }
        self.apply_component_update(
            com_id,
            ComponentUpdate {
                scroll_height: Some(scroll_height),
                ..ComponentUpdate::default()
            },
        );
    }

    pub(super) fn component_ignores(&mut self, com_id: i32, mut client_code: i32) {
        client_code -= CC_IGNORES_START;
        let mut update = ComponentUpdate::default();
        if client_code >= self.ignore_count {
            update.text = Some(String::new());
            update.button_type = Some(0);
        } else {
            update.text = Some(JString::to_screen_name(&JString::to_raw_username(
                self.ignore_userhash[client_code as usize],
            )));
            update.button_type = Some(1);
        }
        self.apply_component_update(com_id, update);
    }

    pub(super) fn component_ignore_size(&mut self, com_id: i32, height: i32) {
        let mut scroll_height = self.ignore_count * 15 + 20;
        if scroll_height <= height {
            scroll_height = height + 1;
        }
        self.apply_component_update(
            com_id,
            ComponentUpdate {
                scroll_height: Some(scroll_height),
                ..ComponentUpdate::default()
            },
        );
    }

    pub(super) fn component_report_input(&mut self, com_id: i32) {
        let Some(mut text) = self
            .overlay_mut(com_id as usize)
            .map(|com| std::mem::take(&mut com.text))
        else {
            return;
        };
        text.clear();
        text.push_str(&self.report_abuse_input);
        text.push(if self.loop_cycle % 20 < 10 { '|' } else { ' ' });
        if let Some(com) = self.overlay_mut(com_id as usize) {
            com.text = text;
        }
    }

    pub(super) fn component_design_preview(&mut self, com_id: i32, preview_model: Option<Model>) {
        let model_yan = ((self.loop_cycle as f64 / 40.0).sin() * 256.0) as i32 & 0x7ff;
        if let Some(com) = self.overlay_mut(com_id as usize) {
            com.model_xan = 150;
            com.model_yan = model_yan;
            if let Some(model) = preview_model {
                com.model1_type = 5;
                com.model1_id = 0;
                IfType::cache_model(model, 5, 0);
            }
        }
    }

    pub(super) fn component_switch(
        &mut self,
        com_id: i32,
        client_code: i32,
        graphic2_name: String,
    ) {
        if self.idk_design_button1.is_none() {
            let current = self
                .if_(com_id as usize)
                .map(|com| com.graphic_name.to_string())
                .unwrap_or_default();
            self.idk_design_button1 = Some(current);
            self.idk_design_button2 = Some(graphic2_name);
        }
        let Some(mut text) = self
            .overlay_mut(com_id as usize)
            .map(|com| std::mem::take(&mut com.graphic_name))
        else {
            return;
        };
        let source = if (client_code == CC_SWITCH_TO_MALE) == self.idk_design_gender {
            self.idk_design_button2.as_deref()
        } else {
            self.idk_design_button1.as_deref()
        };
        source.unwrap_or_default().clone_into(&mut text);
        if let Some(com) = self.overlay_mut(com_id as usize) {
            com.graphic_name = text;
        }
    }

    pub(super) fn component_legacy_login(&mut self, com_id: i32, client_code: i32) {
        let Some(mut text) = self
            .overlay_mut(com_id as usize)
            .map(|com| std::mem::take(&mut com.text))
        else {
            return;
        };
        let colour = self.write_legacy_login(client_code, &mut text);
        if let Some(com) = self.overlay_mut(com_id as usize) {
            com.text = text;
            if let Some(colour) = colour {
                com.colour = colour;
            }
        }
    }

    pub(super) fn component_login_377(&mut self, com_id: i32, client_code: i32) {
        let Some(mut text) = self
            .overlay_mut(com_id as usize)
            .map(|com| std::mem::take(&mut com.text))
        else {
            return;
        };
        self.write_login_377(client_code, &mut text);
        if let Some(com) = self.overlay_mut(com_id as usize) {
            com.text = text;
        }
    }

    fn apply_component_update(&mut self, com_id: i32, update: ComponentUpdate) {
        if let Some(com) = self.overlay_mut(com_id as usize) {
            if let Some(text) = update.text {
                com.text = text;
            }
            if let Some(button_type) = update.button_type {
                com.button_type = button_type;
            }
            if let Some(colour) = update.colour {
                com.colour = colour;
            }
            if let Some(scroll_height) = update.scroll_height {
                com.scroll_height = scroll_height;
            }
        }
    }

    fn write_legacy_login(&self, client_code: i32, text: &mut String) -> Option<i32> {
        match client_code {
            613 => self.write_legacy_mute(text),
            650 | 655 => {
                self.write_legacy_last_login(text);
                None
            }
            651 => self.write_legacy_messages(text),
            652 => {
                self.write_legacy_recovery(text);
                None
            }
            653 => {
                self.legacy_recovery_membership_str().clone_into(text);
                None
            }
            654 => {
                self.legacy_recovery_account_str().clone_into(text);
                None
            }
            _ => None,
        }
    }

    fn write_legacy_mute(&self, text: &mut String) -> Option<i32> {
        if self.staffmodlevel < 1 {
            text.clear();
            None
        } else if self.report_abuse_mute_option {
            "Moderator option: Mute player for 48 hours: <ON>".clone_into(text);
            Some(16711680)
        } else {
            "Moderator option: Mute player for 48 hours: <OFF>".clone_into(text);
            Some(16777215)
        }
    }

    fn legacy_recovery_membership_str(&self) -> &'static str {
        match self.days_since_recovery_change {
            201 if self.members_warning == 1 => {
                "@whi@recommend you use a members world instead. You may use"
            }
            201 => "",
            200 => "We strongly recommend you do so now to secure your account.",
            _ => "If you do not remember making this change then cancel it immediately",
        }
    }

    fn legacy_recovery_account_str(&self) -> &'static str {
        match self.days_since_recovery_change {
            201 if self.members_warning == 1 => {
                "@whi@this world but member benefits are unavailable whilst here."
            }
            201 => "",
            _ => "Do this from the 'account management' area on our front webpage",
        }
    }

    fn write_legacy_last_login(&self, text: &mut String) {
        text.clear();
        if self.last_login_ip == 0 {
            return;
        }
        text.push_str("You last logged in ");
        match self.days_since_login {
            0 => text.push_str("earlier today"),
            1 => text.push_str("yesterday"),
            days => write!(text, "{days} days ago").expect("writing to String"),
        }
        text.push_str(" from: ");
        if let Some(dns) = &self.last_login_dns_display {
            text.push_str(dns);
        } else {
            write!(
                text,
                "{}",
                std::net::Ipv4Addr::from(self.last_login_ip as u32)
            )
            .expect("writing to String");
        }
    }

    fn write_legacy_messages(&self, text: &mut String) -> Option<i32> {
        match self.last_login_message_count {
            0 => {
                "0 unread messages".clone_into(text);
                Some(16776960)
            }
            1 => {
                "1 unread message".clone_into(text);
                Some(65280)
            }
            count if count > 1 => {
                text.clear();
                write!(text, "{count} unread messages").expect("writing to String");
                Some(65280)
            }
            _ => None,
        }
    }

    fn write_legacy_recovery(&self, text: &mut String) {
        match self.days_since_recovery_change {
            201 if self.members_warning == 1 => {
                "@yel@This is a non-members world: @whi@Since you are a member we".clone_into(text);
            }
            201 => text.clear(),
            200 => "You have not yet set any password recovery questions.".clone_into(text),
            days => {
                text.clear();
                match days {
                    0 => text.push_str("Earlier today"),
                    1 => text.push_str("Yesterday"),
                    _ => write!(text, "{days} days ago").expect("writing to String"),
                }
                text.push_str(" you changed your recovery questions");
            }
        }
    }

    fn write_login_377(&self, client_code: i32, text: &mut String) {
        let Some(info) = self.last_login_377() else {
            return;
        };
        match client_code {
            660 => self.write_login_377_last_address(info, text),
            661 => self.write_login_377_recovery(info, text),
            662 => self.write_login_377_messages(info, text),
            663 => self.write_login_377_password(info, text),
            665 => self.write_login_377_membership(info, text),
            667 => self.login_377_subscription_str(info).clone_into(text),
            668 => self.login_377_recovery_request_str(info).clone_into(text),
            _ => {}
        }
    }

    fn login_377_subscription_str(
        &self,
        info: &crate::client::packet_377::LastLogin377,
    ) -> &'static str {
        if info.members_days > 2 && !self.config.members {
            r"To switch to a members-only world:\n1) Logout and return to the world selection page.\n2) Choose one of the members world with a gold star next to it's name.\n\nIf you prefer you can continue to use this world,\nbut members only features will be unavailable here."
        } else if info.members_days > 0 {
            r"To extend or cancel a subscription:\n1) Logout and return to the frontpage of this website.\n2)Choose the relevant option from the 'membership' section.\n\nNote: If you are a credit card subscriber a top-up payment will\nautomatically be taken when 3 days credit remain.\n(unless you cancel your subscription, which can be done at any time.)"
        } else {
            r"To start a subscripton:\n1) Logout and return to the frontpage of this website.\n2) Choose 'Start a new subscription'"
        }
    }

    fn login_377_recovery_request_str(
        &self,
        info: &crate::client::packet_377::LastLogin377,
    ) -> &'static str {
        if info.recovery_change_day > info.current_day {
            r"To cancel this request:\n1) Logout and return to the frontpage of this website.\n2) Choose 'Cancel recovery questions'."
        } else {
            r"To change your recovery questions:\n1) Logout and return to the frontpage of this website.\n2) Choose 'Set new recovery questions'."
        }
    }

    fn write_login_377_last_address(
        &self,
        info: &crate::client::packet_377::LastLogin377,
        text: &mut String,
    ) {
        text.clear();
        text.push_str("You last logged in @red@");
        match info.current_day - info.previous_login_day {
            days if days <= 0 => text.push_str("earlier today"),
            1 => text.push_str("yesterday"),
            days => write!(text, "{days} days ago").expect("writing to String"),
        }
        write!(
            text,
            "@bla@ from: @red@{}",
            std::net::Ipv4Addr::from(info.last_address as u32)
        )
        .expect("writing to String");
    }

    fn write_login_377_recovery(
        &self,
        info: &crate::client::packet_377::LastLogin377,
        text: &mut String,
    ) {
        text.clear();
        if info.recovery_change_day == 0 {
            text.push_str(r"\nYou have not yet set any recovery questions.\nIt is @lre@strongly@yel@ recommended that you do so.\n\nIf you don't you will be @lre@unable to recover your\n@lre@password@yel@ if you forget it, or it is stolen.");
        } else if info.recovery_change_day <= info.current_day {
            text.push_str(r"\n\nRecovery Questions Last Set:\n@gre@");
            Client::write_login_date_377(text, info.recovery_change_day, info.current_day);
        } else {
            match info.current_day + 14 - info.recovery_change_day {
                days if days <= 0 => text.push_str("Earlier today"),
                1 => text.push_str("Yesterday"),
                days => write!(text, "{days} days ago").expect("writing to String"),
            }
            text.push_str(r" you requested@lre@ new recovery\n@lre@questions.@yel@ The requested change will occur\non: @lre@");
            Client::write_login_date_377(text, info.recovery_change_day, info.current_day);
            text.push_str(r"\n\nIf you do not remember making this request\ncancel it immediately, and change your password.");
        }
    }

    fn write_login_377_messages(
        &self,
        info: &crate::client::packet_377::LastLogin377,
        text: &mut String,
    ) {
        text.clear();
        match info.unread_messages {
            0 => text.push_str("You have @yel@0 unread messages"),
            1 => text.push_str("You have @gre@1 unread message"),
            count => {
                write!(text, "You have @gre@{count} unread messages").expect("writing to String")
            }
        }
        text.push_str(r"\nin your message centre.");
    }

    fn write_login_377_password(
        &self,
        info: &crate::client::packet_377::LastLogin377,
        text: &mut String,
    ) {
        text.clear();
        text.push_str(r"Last password change:\n@gre@");
        if info.days_since_password_change > 0
            && info.days_since_password_change <= info.current_day + 10
        {
            Client::write_login_date_377(text, info.days_since_password_change, info.current_day);
        } else {
            text.push_str("Never changed");
        }
    }

    fn write_login_377_membership(
        &self,
        info: &crate::client::packet_377::LastLogin377,
        text: &mut String,
    ) {
        text.clear();
        if info.members_days > 2 && !self.config.members {
            text.push_str(r"This is a non-members\nworld. To enjoy your\nmembers benefits we\nrecommend you play on a\nmembers world instead.");
        } else if info.members_days > 2 {
            write!(
                text,
                r"\n\nYou have @gre@{}@yel@ days of\nmember credit remaining.",
                info.members_days
            )
            .expect("writing to String");
        } else if info.members_days > 0 {
            write!(
                text,
                r"You have @gre@{}@yel@ days of\nmember credit remaining.\n\n@lre@Credit low! Renew now\n@lre@to avoid losing members.",
                info.members_days
            )
            .expect("writing to String");
        } else {
            text.push_str(r"You are not a member.\n\nChoose to subscribe and\nyou'll get loads of extra\nbenefits and features.");
        }
    }
}
