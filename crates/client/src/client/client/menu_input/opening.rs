use super::super::*;

struct MenuArea {
    area: i32,
    x: i32,
    y: i32,
    max_x: i32,
    max_y: i32,
}

impl Client {
    pub fn open_menu(&mut self) {
        let width = 8;
        let height = self.menu_num_entries * 15 + 21;
        let (click_x, click_y) = (self.shell.mouse_click_x, self.shell.mouse_click_y);
        if self.fullscreen_interface_id_0 != -1 {
            self.is_menu_open = true;
            self.menu_area = 0;
            self.menu_x = (click_x - width / 2).clamp(0, APPLET_W - width);
            self.menu_y = click_y.clamp(0, (APPLET_H - height).max(0));
            self.menu_width = width;
            self.menu_height = self.menu_num_entries * 15 + 22;
            return;
        }
        // the viewport (TS 8463-8482)
        if Self::world_viewport_hit(click_x, click_y) {
            let area = MenuArea {
                area: 0,
                x: click_x - width / 2 - 4,
                y: click_y - 4,
                max_x: 512,
                max_y: 334,
            };
            self.open_menu_in_area(area, width, height);
        }
        // the sidebar/tabs area (TS 8485-8508)
        if click_x > 553 && click_y > 205 && click_x < 743 && click_y < 466 {
            let area = MenuArea {
                area: 1,
                x: click_x - width / 2 - 553,
                y: click_y - 205,
                max_x: 190,
                max_y: 261,
            };
            self.open_menu_in_area(area, width, height);
        }
        // the chatbox area (TS 8511-8533)
        if click_x > 17 && click_y > 357 && click_x < 496 && click_y < 453 {
            let area = MenuArea {
                area: 2,
                x: click_x - width / 2 - 17,
                y: click_y - 357,
                max_x: 479,
                max_y: 96,
            };
            self.open_menu_in_area(area, width, height);
        }
    }

    fn open_menu_in_area(&mut self, area: MenuArea, width: i32, height: i32) {
        let mut x = area.x;
        let mut y = area.y;
        if area.area == 0 {
            if x + width > area.max_x {
                x = area.max_x - width;
            }
            if x < 0 {
                x = 0;
            }
            if y + height > area.max_y {
                y = area.max_y - height;
            }
            if y < 0 {
                y = 0;
            }
        } else {
            if x < 0 {
                x = 0;
            } else if x + width > area.max_x {
                x = area.max_x - width;
            }
            if y < 0 {
                y = 0;
            } else if y + height > area.max_y {
                y = area.max_y - height;
            }
        }
        self.is_menu_open = true;
        self.menu_area = area.area;
        self.menu_x = x;
        self.menu_y = y;
        self.menu_width = width;
        self.menu_height = self.menu_num_entries * 15 + 22;
    }
}
