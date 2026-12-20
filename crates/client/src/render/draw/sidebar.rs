use crate::client::client::Client;
use crate::graphics::{Pix2D, Pix8};
use crate::io::ClientProt;
use crate::render::Renderer;

impl Renderer {
    /// `redrawIcons` from client-ts (4005), 1:1: when the flashing tab is the
    /// active one, clear `tut_flash_icon` and send `TUT_CLICKSIDE` +
    /// `active_icon` (4006-4011). Then plot `backhmid1` into
    /// `area_backhmid1` and, when `side_modal_id == -1`, the redstone
    /// highlight under `active_icon` (tabs 0-6) plus the side icons whose
    /// tab is bound (`side_icon[i] != -1`); blit at (516, 160). Then
    /// `backbase2` into `area_backbase2` with the tabs 7-13 redstone and
    /// icons, and blit at (496, 466). Offsets verbatim from 4018-4112. Each
    /// icon plots only when it is not the flashing tab, or it is on its
    /// blink half-cycle (`loop_cycle % 20 < 10`), TS 4037-4112. The
    /// bottom-row guard index quirk of 4090-4111 (checks `side_icon[8]`
    /// while plotting `sideicons[7]`, and so on) is kept 1:1. The trailing
    /// `areaGame.setPixels()` is a no-op here (no global Pix2D target).
    pub(crate) fn draw_icons(&mut self, client: &mut Client) {
        if client.tut_flash_icon != -1 && client.tut_flash_icon == client.active_icon {
            client.tut_flash_icon = -1;
            client
                .out
                .p1_enc(client.client_opcode(ClientProt::TUT_CLICKSIDE));
            client.out.p1(client.active_icon);
        }
        if client.journal_paint_hidden() {
            return;
        }
        self.draw_top_sidebar(client);
        self.draw_bottom_sidebar(client);
    }

    fn draw_top_sidebar(&mut self, client: &Client) {
        let Some(mut area) = self.area_backhmid1.take() else {
            return;
        };
        let media = self.media.clone();
        let Some(backhmid1) = &media.backhmid1 else {
            self.area_backhmid1 = Some(area);
            return;
        };
        let mut surface = Pix2D::with_pixels(&mut area.pixels, area.width, area.height);
        backhmid1.plot_sprite(&mut surface, 0, 0);
        if client.side_modal_id == -1 {
            self.draw_top_sidebar_icons(client, &mut surface);
        }
        area.blit_into(&mut self.draw_area, 516, 160);
        self.area_backhmid1 = Some(area);
    }

    fn draw_top_sidebar_icons(&self, client: &Client, surface: &mut Pix2D) {
        if client.side_icon.get(client.active_icon as usize).copied() != Some(-1) {
            let (redstone, x, y) = self.top_redstone(client.active_icon);
            if let Some(s) = redstone {
                s.plot_sprite(surface, x, y);
            }
        }
        for (icon, x, y) in [
            (0, 29, 13),
            (1, 53, 11),
            (2, 82, 11),
            (3, 115, 12),
            (4, 153, 13),
            (5, 180, 11),
            (6, 208, 13),
        ] {
            if client.side_icon[icon] != -1
                && (client.tut_flash_icon != icon as i32 || client.loop_cycle % 20 < 10)
            {
                self.plot_sidebar_icon(surface, icon, x, y);
            }
        }
    }

    fn top_redstone(&self, active_icon: i32) -> (Option<&Pix8>, i32, i32) {
        match active_icon {
            0 => (self.media.redstone1.as_ref(), 22, 10),
            1 => (self.media.redstone2.as_ref(), 54, 8),
            2 => (self.media.redstone2.as_ref(), 82, 8),
            3 => (self.media.redstone3.as_ref(), 110, 8),
            4 => (self.media.redstone2h.as_ref(), 153, 8),
            5 => (self.media.redstone2h.as_ref(), 181, 8),
            6 => (self.media.redstone1h.as_ref(), 209, 9),
            _ => (None, 0, 0),
        }
    }

    fn plot_sidebar_icon(&self, surface: &mut Pix2D, icon: usize, x: i32, y: i32) {
        if let Some(s) = &self.media.sideicons[icon] {
            s.plot_sprite(surface, x, y);
        }
    }

    fn draw_bottom_sidebar(&mut self, client: &Client) {
        let Some(mut area) = self.area_backbase2.take() else {
            return;
        };
        let media = self.media.clone();
        let Some(backbase2) = &media.backbase2 else {
            self.area_backbase2 = Some(area);
            return;
        };
        let mut surface = Pix2D::with_pixels(&mut area.pixels, area.width, area.height);
        backbase2.plot_sprite(&mut surface, 0, 0);
        if client.side_modal_id == -1 {
            self.draw_bottom_sidebar_icons(client, &mut surface);
        }
        area.blit_into(&mut self.draw_area, 496, 466);
        self.area_backbase2 = Some(area);
    }

    fn draw_bottom_sidebar_icons(&self, client: &Client, surface: &mut Pix2D) {
        if client.side_icon.get(client.active_icon as usize).copied() != Some(-1) {
            let (redstone, x, y) = self.bottom_redstone(client.active_icon);
            if let Some(s) = redstone {
                s.plot_sprite(surface, x, y);
            }
        }
        for (guard, sprite, x, y) in [
            (8, 7, 74, 2),
            (9, 8, 102, 3),
            (10, 9, 137, 4),
            (11, 10, 174, 2),
            (12, 11, 201, 2),
            (13, 12, 226, 2),
        ] {
            if client.side_icon[guard] != -1
                && (client.tut_flash_icon != guard as i32 || client.loop_cycle % 20 < 10)
            {
                self.plot_sidebar_icon(surface, sprite, x, y);
            }
        }
    }

    fn bottom_redstone(&self, active_icon: i32) -> (Option<&Pix8>, i32, i32) {
        match active_icon {
            7 => (self.media.redstone1v.as_ref(), 42, 0),
            8 => (self.media.redstone2v.as_ref(), 74, 0),
            9 => (self.media.redstone2v.as_ref(), 102, 0),
            10 => (self.media.redstone3v.as_ref(), 130, 1),
            11 => (self.media.redstone2hv.as_ref(), 173, 0),
            12 => (self.media.redstone2hv.as_ref(), 201, 0),
            13 => (self.media.redstone1hv.as_ref(), 229, 0),
            _ => (None, 0, 0),
        }
    }
}
