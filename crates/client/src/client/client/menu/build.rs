use super::super::*;

impl Client {
    pub fn update_if_pointer(&mut self) {
        self.build_minimenu();
    }

    pub fn build_minimenu(&mut self) {
        if self.obj_drag_area != 0 {
            return;
        }
        self.reset_cancel_option();
        // Java 377 Client.java:3888-3899 routes only the main fullscreen root.
        if self.fullscreen_interface_id_0 != -1 {
            self.walk_fullscreen_interface();
            return;
        }
        self.add_private_chat_options();
        self.last_over_com_id = 0;
        self.add_viewport_options();
        self.update_over_main();
        self.add_side_options();
        self.update_over_side();
        self.add_chat_area_options();
        self.update_over_chat();
        self.sort_menu_options();
    }

    fn reset_cancel_option(&mut self) {
        if !self.ensure_menu_slot(0) {
            return;
        }
        if self.menu_option[0] != "Cancel" {
            self.menu_option[0].clear();
            self.menu_option[0].push_str("Cancel");
        }
        self.menu_action[0] = MiniMenuAction::CANCEL;
        self.menu_num_entries = 1;
    }

    fn walk_fullscreen_interface(&mut self) {
        self.last_over_com_id = 0;
        self.add_component_options(
            self.fullscreen_interface_id_0,
            self.shell.mouse_x,
            self.shell.mouse_y,
            0,
            0,
            0,
        );
        self.over_main_com_id = self.last_over_com_id;
    }

    fn add_viewport_options(&mut self) {
        if !Self::world_viewport_hit(self.shell.mouse_x, self.shell.mouse_y) {
            return;
        }
        if self.main_modal_id == -1 {
            self.add_world_options();
        } else {
            self.add_component_options(
                self.main_modal_id,
                self.shell.mouse_x,
                self.shell.mouse_y,
                4,
                4,
                0,
            );
        }
    }

    fn update_over_main(&mut self) {
        if self.last_over_com_id != self.over_main_com_id {
            self.over_main_com_id = self.last_over_com_id;
        }
    }

    fn add_side_options(&mut self) {
        self.last_over_com_id = 0;
        if !side_area_hit(self.shell.mouse_x, self.shell.mouse_y) {
            return;
        }
        if self.side_modal_id != -1 {
            self.add_component_options(
                self.side_modal_id,
                self.shell.mouse_x,
                self.shell.mouse_y,
                553,
                205,
                0,
            );
            return;
        }
        let icon_id = self
            .side_icon
            .get(self.active_icon as usize)
            .copied()
            .unwrap_or(-1);
        if icon_id != -1 {
            self.add_component_options(
                icon_id,
                self.shell.mouse_x,
                self.shell.mouse_y,
                553,
                205,
                0,
            );
        }
    }

    fn update_over_side(&mut self) {
        if self.last_over_com_id != self.over_side_com_id {
            self.redraw_side = true;
            self.over_side_com_id = self.last_over_com_id;
        }
    }

    fn add_chat_area_options(&mut self) {
        self.last_over_com_id = 0;
        if !chat_area_hit(self.shell.mouse_x, self.shell.mouse_y) {
            return;
        }
        if self.chat_modal_id != -1 {
            self.add_component_options(
                self.chat_modal_id,
                self.shell.mouse_x,
                self.shell.mouse_y,
                17,
                357,
                0,
            );
            return;
        }
        if self.shell.mouse_y < 434 && self.shell.mouse_x < 426 {
            self.add_chat_options(self.shell.mouse_x - 17, self.shell.mouse_y - 357);
        }
    }

    fn update_over_chat(&mut self) {
        if self.chat_modal_id != -1 && self.last_over_com_id != self.over_chat_com_id {
            self.redraw_chat = true;
            self.over_chat_com_id = self.last_over_com_id;
        }
    }

    // Bubble sort (TS 2569-2598): a `<1000` action directly above a
    // `>1000` one swaps all five fields, so the 1000+ examine entries
    // sink toward the bottom of the drawn menu (index 0 is Cancel).
    fn sort_menu_options(&mut self) {
        let mut sorted = false;
        while !sorted {
            sorted = true;
            for i in 0..(self.menu_num_entries - 1) {
                let (l, r) = (i as usize, (i + 1) as usize);
                let (left, right) = match (
                    self.menu_action.get(l).copied(),
                    self.menu_action.get(r).copied(),
                ) {
                    (Some(left), Some(right)) => (left, right),
                    _ => break,
                };
                if left < 1000 && right > 1000 {
                    self.swap_menu_entries(l, r);
                    sorted = false;
                }
            }
        }
    }

    fn swap_menu_entries(&mut self, l: usize, r: usize) {
        if l >= self.menu_option.len()
            || r >= self.menu_option.len()
            || l >= self.menu_action.len()
            || r >= self.menu_action.len()
            || l >= self.menu_param_a.len()
            || r >= self.menu_param_a.len()
            || l >= self.menu_param_b.len()
            || r >= self.menu_param_b.len()
            || l >= self.menu_param_c.len()
            || r >= self.menu_param_c.len()
        {
            return;
        }
        self.menu_option.swap(l, r);
        self.menu_action.swap(l, r);
        self.menu_param_b.swap(l, r);
        self.menu_param_c.swap(l, r);
        self.menu_param_a.swap(l, r);
    }
}

fn side_area_hit(x: i32, y: i32) -> bool {
    x > 553 && y > 205 && x < 743 && y < 466
}

fn chat_area_hit(x: i32, y: i32) -> bool {
    x > 17 && y > 357 && x < 496 && y < 453
}
