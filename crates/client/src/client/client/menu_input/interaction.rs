use super::super::*;

impl Client {
    pub(crate) fn add_social_options(&mut self, component: &IfTypeView<'_>) -> bool {
        let mut client_code = component.client_code;
        if (CC_FRIENDS_START..=CC_FRIENDS_UPDATE_END).contains(&client_code)
            || (CC_FRIENDS2_START..=CC_FRIENDS2_UPDATE_END).contains(&client_code)
        {
            client_code = social_friend_index(client_code);
            let option = format!("Remove @whi@{}", self.friend_username[client_code as usize]);
            self.push_option(option, MiniMenuAction::FRIENDLIST_DEL, 0, 0, 0);
            let option = format!(
                "Message @whi@{}",
                self.friend_username[client_code as usize]
            );
            self.push_option(option, MiniMenuAction::MESSAGE_PRIVATE, 0, 0, 0);
            return true;
        }
        if (CC_IGNORES_START..=CC_IGNORES_END).contains(&client_code) {
            let option = format!("Remove @whi@{}", component.text);
            self.push_option(option, MiniMenuAction::IGNORELIST_DEL, 0, 0, 0);
            return true;
        }
        false
    }

    pub fn mouse_loop(&mut self) {
        if self.obj_drag_area != 0 {
            return;
        }
        let mut button = self.adjusted_mouse_button();
        if self.is_menu_open {
            if button == 1 {
                self.close_open_menu();
            } else {
                self.check_menu_leave();
            }
            return;
        }
        if self.try_start_drag(button) {
            return;
        }
        button = self.adjust_closed_menu_button(button);
        if button == 1 && self.menu_num_entries > 0 {
            self.doAction(self.menu_num_entries - 1);
        } else if button == 2 && self.menu_num_entries > 0 {
            self.open_menu();
        }
    }

    fn adjusted_mouse_button(&self) -> i32 {
        // TS 8263-8265: a target-mode click in the 516..765 x 160..205
        // strip (minimap/feedback area) is swallowed.
        if self.fullscreen_interface_id_0 == -1
            && self.target_mode == 1
            && self.shell.mouse_click_x >= 516
            && self.shell.mouse_click_y >= 160
            && self.shell.mouse_click_x <= 765
            && self.shell.mouse_click_y <= 205
        {
            return 0;
        }
        self.shell.mouse_click_button
    }

    fn close_open_menu(&mut self) {
        if let Some(option) =
            self.menu_option_at(self.shell.mouse_click_x, self.shell.mouse_click_y)
        {
            self.doAction(option);
        }
        self.is_menu_open = false;
        self.redraw_menu_area();
    }

    fn redraw_menu_area(&mut self) {
        if self.menu_area == 1 {
            self.redraw_side = true;
        } else if self.menu_area == 2 {
            self.redraw_chat = true;
        }
    }

    fn check_menu_leave(&mut self) {
        // TS 8293-8325: leave-check on the live pointer position.
        let (mut x, mut y) = (self.shell.mouse_x, self.shell.mouse_y);
        if self.fullscreen_interface_id_0 == -1 {
            match self.menu_area {
                0 => {
                    x -= 4;
                    y -= 4;
                }
                1 => {
                    x -= 553;
                    y -= 205;
                }
                2 => {
                    x -= 17;
                    y -= 357;
                }
                _ => {}
            }
        }
        if x < self.menu_x - 10
            || x > self.menu_x + self.menu_width + 10
            || y < self.menu_y - 10
            || y > self.menu_y + self.menu_height + 10
        {
            self.is_menu_open = false;
            if self.menu_area == 1 {
                self.redraw_side = true;
            }
            if self.menu_area == 2 {
                self.redraw_chat = true;
            }
        }
    }

    fn try_start_drag(&mut self, button: i32) -> bool {
        // TS 8339-8368: drag start from the last entry when it is a
        // held/inv action on a swap/replace component (`paramB` slot,
        // `paramC` com id, grab at the click coords).
        if button != 1 || self.menu_num_entries <= 0 {
            return false;
        }
        let last = self.menu_num_entries as usize - 1;
        let (Some(&action), Some(&slot), Some(&com_id)) = (
            self.menu_action.get(last),
            self.menu_param_b.get(last),
            self.menu_param_c.get(last),
        ) else {
            return false;
        };
        if !Self::is_drag_start_action(action) {
            return false;
        }
        self.obj_drag_start(
            com_id,
            slot,
            self.shell.mouse_click_x,
            self.shell.mouse_click_y,
        )
    }

    fn adjust_closed_menu_button(&self, mut button: i32) -> i32 {
        // TS 8370-8372: a one-button mouse (or an add-friend last
        // entry) left-click opens a multi-entry menu instead.
        if button == 1
            && (self.one_mouse_button == 1 || self.is_add_friend_option(self.menu_num_entries - 1))
            && self.menu_num_entries > 2
        {
            button = 2;
        }
        button
    }

    pub(crate) fn is_drag_start_action(action: i32) -> bool {
        matches!(
            action,
            MiniMenuAction::INV_BUTTON1
                | MiniMenuAction::INV_BUTTON2
                | MiniMenuAction::INV_BUTTON3
                | MiniMenuAction::INV_BUTTON4
                | MiniMenuAction::INV_BUTTON5
                | MiniMenuAction::OP_HELD1
                | MiniMenuAction::OP_HELD2
                | MiniMenuAction::OP_HELD3
                | MiniMenuAction::OP_HELD4
                | MiniMenuAction::OP_HELD5
                | MiniMenuAction::USEHELD_START
                | MiniMenuAction::OP_HELD6
        )
    }

    pub(crate) fn is_add_friend_option(&self, option: i32) -> bool {
        if option < 0 {
            return false;
        }
        let Some(mut action) = self.menu_action.get(option as usize).copied() else {
            return false;
        };
        if action >= MiniMenuAction::_PRIORITY {
            action -= MiniMenuAction::_PRIORITY;
        }
        action == MiniMenuAction::FRIENDLIST_ADD
    }
}

fn social_friend_index(mut client_code: i32) -> i32 {
    if client_code >= 801 {
        client_code -= 701;
    } else if client_code >= 701 {
        client_code -= 601;
    } else if client_code >= CC_FRIENDS_UPDATE_START {
        client_code -= CC_FRIENDS_UPDATE_START;
    } else {
        client_code -= 1;
    }
    client_code
}
