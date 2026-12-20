use super::*;

impl Client {
    pub(super) fn title_screen_loop_impl(&mut self) {
        if self.hosted_title_label().is_some() {
            self.hosted_title_loop();
            return;
        }
        match self.loginscreen {
            0 => self.title_main_menu_loop(),
            2 => self.title_login_loop(),
            3 => self.title_quit_loop(),
            _ => {}
        }
    }

    fn hosted_title_loop(&mut self) {
        let clicked = title_button_clicked(
            self.shell.mouse_click_button,
            self.shell.mouse_click_x,
            self.shell.mouse_click_y,
            APPLET_W / 2,
            (APPLET_H / 2) + 40,
        );
        let mut enter = false;
        loop {
            match self.shell.poll_key() {
                -1 => break,
                10 | 13 => enter = true,
                _ => {}
            }
        }
        if clicked || enter {
            self.hosted_title_state |= HOST_TITLE_LOGIN_REQUESTED;
        }
    }

    fn title_main_menu_loop(&mut self) {
        let x = (APPLET_W / 2) - 80;
        let mut y = (APPLET_H / 2) + 20;
        y += 20;
        if title_button_clicked(
            self.shell.mouse_click_button,
            self.shell.mouse_click_x,
            self.shell.mouse_click_y,
            x,
            y,
        ) {
            self.loginscreen = 3;
            self.login_select = 0;
        }
        let x = (APPLET_W / 2) + 80;
        if title_button_clicked(
            self.shell.mouse_click_button,
            self.shell.mouse_click_x,
            self.shell.mouse_click_y,
            x,
            y,
        ) {
            self.login_mes1.clear();
            self.login_mes2 = "Enter your username & password.".into();
            self.loginscreen = 2;
            self.login_select = 0;
        }
    }

    fn title_login_loop(&mut self) {
        let mut y = (APPLET_H / 2) - 40;
        y += 30;
        y += 25;
        if self.shell.mouse_click_button == 1
            && self.shell.mouse_click_y >= y - 15
            && self.shell.mouse_click_y < y
        {
            self.login_select = 0;
        }
        y += 15;
        if self.shell.mouse_click_button == 1
            && self.shell.mouse_click_y >= y - 15
            && self.shell.mouse_click_y < y
        {
            self.login_select = 1;
        }
        let x = (APPLET_W / 2) - 80;
        y = (APPLET_H / 2) + 50;
        y += 20;
        if title_button_clicked(
            self.shell.mouse_click_button,
            self.shell.mouse_click_x,
            self.shell.mouse_click_y,
            x,
            y,
        ) && self.title_login_submit()
        {
            return;
        }
        let x = (APPLET_W / 2) + 80;
        if title_button_clicked(
            self.shell.mouse_click_button,
            self.shell.mouse_click_x,
            self.shell.mouse_click_y,
            x,
            y,
        ) {
            self.loginscreen = 0;
            self.login_user.clear();
            self.login_pass.clear();
        }
        self.title_login_keys();
    }

    fn title_login_submit(&mut self) -> bool {
        if self.external_reconnect_owner() {
            self.hosted_title_state |= HOST_TITLE_LOGIN_REQUESTED;
            return false;
        }
        let user = self.login_user.clone();
        let pass = self.login_pass.clone();
        let _ = self.login(&user, &pass, false);
        self.ingame
    }

    fn title_login_keys(&mut self) {
        loop {
            let key = self.shell.poll_key();
            if key == -1 {
                break;
            }
            let typed = char::from_u32(key as u32).filter(|&c| TITLE_CHARSET.contains(c));
            if self.login_select == 0 {
                Self::title_login_user_key(self, key, typed);
            } else if self.login_select == 1 {
                Self::title_login_pass_key(self, key, typed);
            }
        }
    }

    fn title_login_user_key(this: &mut Client, key: i32, typed: Option<char>) {
        if key == 8 && !this.login_user.is_empty() {
            this.login_user.pop();
        }
        if key == 9 || key == 10 || key == 13 {
            this.login_select = 1;
        }
        if let Some(c) = typed {
            this.login_user.push(c);
        }
        if this.login_user.len() > 12 {
            this.login_user.truncate(12);
        }
    }

    fn title_login_pass_key(this: &mut Client, key: i32, typed: Option<char>) {
        if key == 8 && !this.login_pass.is_empty() {
            this.login_pass.pop();
        }
        if key == 9 || key == 10 || key == 13 {
            this.login_select = 0;
        }
        if let Some(c) = typed {
            this.login_pass.push(c);
        }
        if this.login_pass.len() > 20 {
            this.login_pass.truncate(20);
        }
    }

    fn title_quit_loop(&mut self) {
        let x = APPLET_W / 2;
        let mut y = (APPLET_H / 2) + 50;
        y += 20;
        if title_button_clicked(
            self.shell.mouse_click_button,
            self.shell.mouse_click_x,
            self.shell.mouse_click_y,
            x,
            y,
        ) {
            self.loginscreen = 0;
        }
    }
}
