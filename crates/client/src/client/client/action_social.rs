// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn do_action_social(&mut self, option_id: i32, action: i32, b: i32, c: i32) {
        match action {
            MiniMenuAction::WALK => self.do_action_walk(b, c),
            x if is_social_list_action(x) => self.do_action_social_list(option_id, action),
            MiniMenuAction::MESSAGE_PRIVATE => self.do_action_message_private(option_id),
            _ => {}
        }
    }

    fn do_action_walk(&mut self, b: i32, c: i32) {
        // `World.updateMousePicking` from Client.ts doAction (9217-9222):
        // the menu-open row click uses the stored param coords; the
        // closed-menu last-entry path uses the live click. The ground
        // answer is consumed into MOVE_GAMECLICK by `game_loop`.
        if self.is_menu_open {
            if let Some(w) = self.world.as_deref_mut() {
                w.update_mouse_picking(b - 4, c - 4);
            }
        } else {
            if let Some(w) = self.world.as_deref_mut() {
                w.update_mouse_picking(self.shell.mouse_click_x - 4, self.shell.mouse_click_y - 4);
            }
        }
        if let Some(t) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|t| t.active() && t.input_pending)
        {
            t.armed = true;
            t.event(
                "walk_arm",
                &[
                    ("menu_open", self.is_menu_open as i64),
                    ("x", self.world.as_deref().map_or(-1, |w| w.click_x) as i64),
                    ("y", self.world.as_deref().map_or(-1, |w| w.click_y) as i64),
                    ("scene", self.scene_state as i64),
                ],
            );
        }
    }

    fn do_action_social_list(&mut self, option_id: i32, action: i32) {
        // TS 9226-9240: the `@whi@`-tagged option name resolves to the
        // userhash of the target player.
        let Some(option) = self.menu_option.get(option_id as usize).cloned() else {
            return;
        };
        let Some(tag) = option.find("@whi@") else {
            return;
        };
        let username = JString::to_userhash(option[tag + 5..].trim()) as i64;
        if action == MiniMenuAction::FRIENDLIST_ADD {
            self.add_friend(username);
        } else if action == MiniMenuAction::IGNORELIST_ADD {
            self.add_ignore(username);
        } else if action == MiniMenuAction::FRIENDLIST_DEL {
            self.del_friend(username);
        } else if action == MiniMenuAction::IGNORELIST_DEL {
            self.del_ignore(username);
        }
    }

    fn do_action_message_private(&mut self, option_id: i32) {
        // TS 9242-9266: open the PM social prompt only when the
        // resolved friend is online (`friendNodeId > 0`).
        let Some(option) = self.menu_option.get(option_id as usize).cloned() else {
            return;
        };
        if let Some(tag) = option.find("@whi@") {
            let userhash = JString::to_userhash(option[tag + 5..].trim()) as i64;
            let mut friend = -1;
            for i in 0..self.friend_count {
                if self.friend_userhash[i as usize] == userhash {
                    friend = i;
                    break;
                }
            }
            if friend != -1 && self.friend_node_id[friend as usize] > 0 {
                self.redraw_chat = true;
                self.clear_name_dialog_mode_377();
                self.dialog_input_open = false;
                self.social_input_open = true;
                self.social_input = String::new();
                self.social_input_type = 3;
                self.social_userhash = self.friend_userhash[friend as usize];
                self.social_input_header = format!(
                    "Enter message to send to {}",
                    self.friend_username[friend as usize]
                );
            }
        }
    }
}

fn is_social_list_action(action: i32) -> bool {
    matches!(
        action,
        MiniMenuAction::FRIENDLIST_ADD
            | MiniMenuAction::IGNORELIST_ADD
            | MiniMenuAction::FRIENDLIST_DEL
            | MiniMenuAction::IGNORELIST_DEL
    )
}
