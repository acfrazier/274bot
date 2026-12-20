use crate::client::client::Client;
use crate::graphics::{Colour, Pix2D};
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

impl Renderer {
    /// `drawPrivateMessages` from Client.ts (4915-4986): the split
    /// private-chat overlay, drawn into `area_game` when clientcode 8 set
    /// `split_private_chat`. Incoming (3/7) and sent (5/6) lines stack
    /// bottom-up from y 329 with the double-shadowed cyan text; the
    /// `modIcons` crown plots ahead of the sender as Java 6215-6221. An
    /// active `rebootTimer` reserves the first line for the "System update
    /// in" text (TS 4922-4924).
    fn draw_private_messages(&mut self, client: &mut Client, surface: &mut Pix2D) {
        if client.split_private_chat == 0 {
            return;
        }
        let mut line_offset = if client.reboot_timer != 0 { 1 } else { 0 };
        for i in 0..100 {
            if client.chat_text[i].is_empty() {
                continue;
            }
            let r#type = client.chat_type[i];
            let (sender, modlevel) = private_sender(&client.chat_username[i]);
            let y = 329 - line_offset * 13;
            let incoming = (r#type == 3 || r#type == 7)
                && (r#type == 7
                    || client.chat_private_mode == 0
                    || (client.chat_private_mode == 1 && client.is_friend(&sender)));
            let sent = r#type == 5 && client.chat_private_mode < 2;
            let received = r#type == 6 && client.chat_private_mode < 2;
            if incoming {
                self.draw_private_incoming(client, i, &sender, modlevel, y, surface);
            } else if sent {
                self.draw_private_sent(client, i, y, surface);
            } else if received {
                self.draw_private_received(client, i, &sender, y, surface);
            } else {
                continue;
            }
            line_offset += 1;
            if line_offset >= 5 {
                return;
            }
        }
    }

    fn draw_private_incoming(
        &self,
        client: &Client,
        index: usize,
        sender: &str,
        modlevel: i32,
        y: i32,
        surface: &mut Pix2D,
    ) {
        let mut x = 4;
        if let Some(font) = self.media.p12.as_ref() {
            font.draw_string(surface, Some("From"), 4, y, Colour::BLACK);
            font.draw_string(surface, Some("From"), 4, y - 1, Colour::CYAN);
            x += font.string_wid(Some("From "));
        }
        x = self.plot_private_crown(surface, modlevel, x, y);
        if let Some(font) = self.media.p12.as_ref() {
            let text = format!("{sender}: {}", client.chat_text[index]);
            font.draw_string(surface, Some(&text), x, y, Colour::BLACK);
            font.draw_string(surface, Some(&text), x, y - 1, Colour::CYAN);
        }
    }

    fn draw_private_sent(&self, client: &Client, index: usize, y: i32, surface: &mut Pix2D) {
        if let Some(font) = self.media.p12.as_ref() {
            font.draw_string(surface, Some(&client.chat_text[index]), 4, y, Colour::BLACK);
            font.draw_string(
                surface,
                Some(&client.chat_text[index]),
                4,
                y - 1,
                Colour::CYAN,
            );
        }
    }

    fn draw_private_received(
        &self,
        client: &Client,
        index: usize,
        sender: &str,
        y: i32,
        surface: &mut Pix2D,
    ) {
        if let Some(font) = self.media.p12.as_ref() {
            let text = format!("To {sender}: {}", client.chat_text[index]);
            font.draw_string(surface, Some(&text), 4, y, Colour::BLACK);
            font.draw_string(surface, Some(&text), 4, y - 1, Colour::CYAN);
        }
    }

    fn plot_private_crown(&self, surface: &mut Pix2D, modlevel: i32, mut x: i32, y: i32) -> i32 {
        if modlevel == 1 {
            if let Some(sprite) = &self.media.mod_icons[0] {
                sprite.plot_sprite(surface, x, y - 12);
            }
            x += 14;
        }
        if modlevel == 2 {
            if let Some(sprite) = &self.media.mod_icons[1] {
                sprite.plot_sprite(surface, x, y - 12);
            }
            x += 14;
        }
        x
    }
}

fn private_sender(username: &str) -> (String, i32) {
    if let Some(sender) = username.strip_prefix("@cr1@") {
        return (sender.to_string(), 1);
    }
    if let Some(sender) = username.strip_prefix("@cr2@") {
        return (sender.to_string(), 2);
    }
    (username.to_string(), 0)
}

impl Renderer {}

impl Renderer {
    /// `otherOverlays` from client-ts (4853): draw the main overlay then the
    /// main modal into `area_game` at (0, 0), ahead of the (4, 4) blit.
    /// `animateInterface` runs before each draw (TS 4853-4861); with no
    /// menu open `buildMinimenu` rebuilds the menu (the pointer walk plus
    /// the option strings) before `draw_feedback` (TS 4865-4867), and the
    /// open minimenu (area 0) draws after the modal (TS 4868-4870).
    pub(crate) fn other_overlays(&mut self, client: &mut Client) -> Result<(), RenderLimit> {
        let mut game = self.area_game.take();
        let result = match game.as_mut() {
            Some(game) => {
                let mut surface = Pix2D::with_pixels(&mut game.pixels, game.width, game.height);
                self.draw_other_overlay_surface(client, &mut surface)
            }
            None => Ok(()),
        };
        self.area_game = game;
        result?;
        if !client.is_menu_open {
            client.build_minimenu();
            self.draw_feedback(client);
        }
        Ok(())
    }

    fn draw_other_overlay_surface(
        &mut self,
        client: &mut Client,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        self.pix3d.set_clipping(surface.width, surface.height);
        self.draw_private_messages(client, surface);
        self.draw_crosshair(client, surface);
        self.draw_main_overlay(client, surface)?;
        self.draw_main_modal(client, surface)?;
        if client.is_menu_open && client.menu_area == 0 {
            self.draw_minimenu(client, surface);
        }
        self.draw_multizone_icon(client, surface);
        self.draw_reboot_countdown(client, surface);
        Ok(())
    }

    fn draw_crosshair(&mut self, client: &mut Client, surface: &mut Pix2D) {
        if client.cross_mode == 1 {
            self.plot_crosshair(client, (client.cross_cycle / 100) as usize, surface);
        } else if client.cross_mode == 2 {
            if !client.revision().is_377() {
                client.outbound.legacy().cyclelogic5 += 1;
                if client.outbound.legacy().cyclelogic5 > 57 {
                    client.outbound.legacy().cyclelogic5 = 0;
                    client
                        .out
                        .p1_enc(client.client_opcode(crate::io::ClientProt::ANTICHEAT_CYCLELOGIC5));
                }
            }
            self.plot_crosshair(client, (client.cross_cycle / 100) as usize + 4, surface);
        }
    }

    fn plot_crosshair(&self, client: &Client, index: usize, surface: &mut Pix2D) {
        if let Some(s) = self.media.cross.get(index).and_then(|o| o.as_ref()) {
            s.plot_sprite(surface, client.cross_x - 12, client.cross_y - 12);
        }
    }

    fn draw_main_overlay(
        &mut self,
        client: &mut Client,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        if client.main_overlay_id == -1 {
            return Ok(());
        }
        if !client.hosted_animation_cycles {
            Renderer::animate_interface(client, client.main_overlay_id, client.world_update_num);
        }
        self.draw_interface(client, client.main_overlay_id, 0, 0, 0, surface)
    }

    fn draw_main_modal(
        &mut self,
        client: &mut Client,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        if client.main_modal_id == -1 {
            return Ok(());
        }
        if !client.hosted_animation_cycles {
            Renderer::animate_interface(client, client.main_modal_id, client.world_update_num);
        }
        if client.journal_paint_hidden() {
            return Ok(());
        }
        self.draw_interface(client, client.main_modal_id, 0, 0, 0, surface)
    }

    fn draw_multizone_icon(&self, client: &Client, surface: &mut Pix2D) {
        if client.in_multizone != 1 {
            return;
        }
        let icon = if client.revision().is_377() {
            self.media
                .sprites_377
                .as_ref()
                .and_then(|sprites| sprites.overlay_multiway.as_ref())
        } else {
            self.media.headicons[1].as_ref()
        };
        if let Some(icon) = icon {
            icon.plot_sprite(surface, 472, 296);
        }
    }

    fn draw_reboot_countdown(&mut self, client: &mut Client, surface: &mut Pix2D) {
        if client.reboot_timer == 0 {
            return;
        }
        let mut seconds = client.reboot_timer / 50;
        let minutes = seconds / 60;
        seconds %= 60;
        if let Some(p12) = self.media.p12.as_ref() {
            let text = if seconds < 10 {
                format!("System update in: {minutes}:0{seconds}")
            } else {
                format!("System update in: {minutes}:{seconds}")
            };
            p12.draw_string(surface, Some(&text), 4, 329, Colour::YELLOW);
        }
        if client.revision().is_377() {
            client.system_update_packet_377();
        }
    }
}

impl Renderer {
    /// `drawMinimenu` from client-ts (8383-8418): the menu box — `0x5d5447`
    /// fill, black title bar with `Choose Option`, then the options
    /// bottom-to-top (`menu_num_entries - 1 - i`), yellow when the pointer
    /// (offset to the panel's origin) sits in the option's row. The caller
    /// binds the panel surface holding the menu (0 viewport, 1 side,
    /// 2 chat).
    pub(super) fn draw_minimenu(&mut self, client: &mut Client, surface: &mut Pix2D) {
        self.measure_minimenu(client);
        let (mouse_x, mouse_y) = menu_mouse_position(client);
        self.draw_minimenu_frame(client, surface, (mouse_x, mouse_y));
    }

    fn measure_minimenu(&mut self, client: &mut Client) {
        let Some(b12) = self.media.b12.as_ref() else {
            return;
        };
        let mut width = b12.string_wid(Some("Choose Option"));
        for i in 0..client.menu_num_entries {
            let w = b12.string_wid(Some(&client.menu_option[i as usize]));
            if w > width {
                width = w;
            }
        }
        let width = width + 8;
        if width == client.menu_width {
            return;
        }
        client.menu_width = width;
        let (origin, max) = menu_bounds(client);
        let mut x = client.shell.mouse_click_x - (width / 2) - origin;
        if x + width > max {
            x = max - width;
        }
        client.menu_x = x.max(0);
    }

    fn draw_minimenu_frame(&self, client: &Client, surface: &mut Pix2D, mouse: (i32, i32)) {
        let x = client.menu_x;
        let y = client.menu_y;
        let w = client.menu_width;
        let h = client.menu_height;
        let background: i32 = 0x5d5447;
        surface.fill_rect(x, y, w, h, background);
        surface.fill_rect(x + 1, y + 1, w - 2, 16, Colour::BLACK);
        surface.draw_rect(x + 1, y + 18, w - 2, h - 19, Colour::BLACK);
        let Some(b12) = self.media.b12.as_ref() else {
            return;
        };
        b12.draw_string(surface, Some("Choose Option"), x + 3, y + 14, background);
        for i in 0..client.menu_num_entries {
            let option_y = y + (client.menu_num_entries - 1 - i) * 15 + 31;
            let rgb = if mouse.0 > x
                && mouse.0 < x + w
                && mouse.1 > option_y - 13
                && mouse.1 < option_y + 3
            {
                Colour::YELLOW
            } else {
                Colour::WHITE
            };
            b12.draw_string_tag(
                surface,
                &client.menu_option[i as usize],
                x + 3,
                option_y,
                rgb,
                true,
            );
        }
    }
}

fn menu_bounds(client: &Client) -> (i32, i32) {
    if client.fullscreen_interface_id_0 != -1 {
        return (0, 765);
    }
    match client.menu_area {
        0 => (4, 512),
        1 => (553, 190),
        _ => (17, 479),
    }
}

fn menu_mouse_position(client: &Client) -> (i32, i32) {
    let (mut mouse_x, mut mouse_y) = (client.shell.mouse_x, client.shell.mouse_y);
    if client.fullscreen_interface_id_0 == -1 {
        match client.menu_area {
            0 => {
                mouse_x -= 4;
                mouse_y -= 4;
            }
            1 => {
                mouse_x -= 553;
                mouse_y -= 205;
            }
            2 => {
                mouse_x -= 17;
                mouse_y -= 357;
            }
            _ => {}
        }
    }
    (mouse_x, mouse_y)
}

impl Renderer {}

impl Renderer {
    /// `drawFeedback` from client-ts (8421-8439): the tooltip line — the
    /// last menu option, or the Use/Target hint — into `area_game` at
    /// (4, 15) via `b12` anti-macro. Drawn when no menu is open.
    fn draw_feedback(&mut self, client: &mut Client) {
        let mut game = self.area_game.take();
        if let Some(game) = game.as_mut() {
            let mut surface = Pix2D::with_pixels(&mut game.pixels, game.width, game.height);
            self.draw_feedback_surface(client, &mut surface);
        }
        self.area_game = game;
    }
}

impl Renderer {
    fn draw_feedback_surface(&self, client: &Client, surface: &mut Pix2D) {
        if client.menu_num_entries < 2 && client.use_mode == 0 && client.target_mode == 0 {
            return;
        }

        let tooltip = if client.use_mode == 1 && client.menu_num_entries < 2 {
            format!("Use {} with...", client.obj_selected_name)
        } else if client.target_mode == 1 && client.menu_num_entries < 2 {
            format!("{}...", client.target_op)
        } else {
            client.menu_option[(client.menu_num_entries - 1) as usize].clone()
        };

        let tooltip = if client.menu_num_entries > 2 {
            format!(
                "{}@whi@ / {} more options",
                tooltip,
                client.menu_num_entries - 2
            )
        } else {
            tooltip
        };

        if let Some(b12) = &self.media.b12 {
            b12.draw_string_anti_macro(
                surface,
                &tooltip,
                4,
                15,
                Colour::WHITE,
                client.loop_cycle / 1000,
            );
        }
    }
}

impl Renderer {
    /// Java 377 Client.java:5683-5717: both layers share the full canvas.
    pub(crate) fn draw_fullscreen_377(&mut self, client: &mut Client) -> Result<(), RenderLimit> {
        if client.scene_state != 2 {
            return Ok(());
        }
        let layers = [
            client.fullscreen_interface_id_0,
            client.fullscreen_interface_id_1,
        ];
        if !client.hosted_animation_cycles {
            for id in layers {
                if id != -1 {
                    Self::animate_interface(client, id, client.world_update_num);
                }
            }
        }
        client.world_update_num = 0;
        client.redraw_frame = true;
        let mut pixels = std::mem::take(&mut self.draw_area.pixels);
        let mut surface =
            Pix2D::with_pixels(&mut pixels, self.draw_area.width, self.draw_area.height);
        surface.cls();
        self.pix3d.set_clipping(surface.width, surface.height);
        let result = (|| {
            for id in layers {
                if id != -1 {
                    self.draw_interface(client, id, 0, 0, 0, &mut surface)?;
                }
            }
            if client.is_menu_open {
                self.draw_minimenu(client, &mut surface);
            } else {
                client.build_minimenu();
                self.draw_feedback_surface(client, &mut surface);
            }
            Ok(())
        })();
        self.draw_area.pixels = pixels;
        result
    }
}
