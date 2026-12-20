use crate::client::client::Client;
use crate::client::title_flames::TitleFlames;
use crate::graphics::{Colour, Pix2D, Pix32, PixMap};
use crate::render::backend::FrameOutput;
use crate::render::media::Media;
use crate::render::Renderer;

fn plot_title_bg(map: &mut Option<PixMap>, background: &Pix32, x: i32, y: i32) {
    if let Some(map) = map {
        let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
        background.quick_plot_sprite(&mut surface, x, y);
    }
}

impl Renderer {
    /// `drawProgress` from client-ts (3840): the loading-progress bar.
    /// Always records `last_progress_percent`/`last_progress_message`;
    /// with `draw` off that is all it does. With `draw` on and no title
    /// pixmaps yet, paints the `GameShell.drawProgress` fallback (274)
    /// into `draw_area`: 304×34 outline, `progress * 3` × 30 fill in
    /// `0x8c1111`, remainder black, centred at `(width/2, height/2 - 18)`
    /// (the message text no-ops while `b12` is not loaded). With title
    /// pixmaps present, draws the TS 3840 bar on `image_title4` (360×200)
    /// and blits the title regions as TS 3868-3883, compositing
    /// `draw_area` the way `title_screen_draw` does.
    pub fn draw_progress(&mut self, client: &mut Client, message: &str, progress: i32) {
        client.last_progress_percent = progress;
        client.last_progress_message = message.to_string();
        if !client.draw {
            return;
        }
        self.prepare_title(client);
        if self.image_title4.is_none() {
            self.draw_fallback_progress(message, progress);
            self.present_progress(client);
            return;
        }
        self.draw_title_progress(message, progress);
        self.blit_title_progress(client);
        self.present_progress(client);
    }

    fn draw_fallback_progress(&mut self, message: &str, progress: i32) {
        let width = self.draw_area.width;
        let height = self.draw_area.height;
        let y = (height / 2) - 18;
        let mid_x = width / 2;
        let mut surface = Pix2D::with_pixels(&mut self.draw_area.pixels, width, height);
        surface.draw_rect(mid_x - 152, y, 304, 34, 0x8c1111);
        surface.fill_rect(mid_x - 150, y + 2, progress * 3, 30, 0x8c1111);
        surface.fill_rect(
            mid_x - 150 + progress * 3,
            y + 2,
            300 - progress * 3,
            30,
            Colour::BLACK,
        );
        if let Some(b12) = self.media.b12.as_ref() {
            b12.centre_string(&mut surface, Some(message), mid_x, y + 22, Colour::WHITE);
        }
    }

    fn draw_title_progress(&mut self, message: &str, progress: i32) {
        let w = 360;
        let h = 200;
        let offset_y = 20;
        if let Some(map4) = self.image_title4.as_mut() {
            let mut surface = Pix2D::with_pixels(&mut map4.pixels, w, h);
            if let Some(b12) = self.media.b12.as_ref() {
                b12.centre_string(
                    &mut surface,
                    Some("RuneScape is loading - please wait..."),
                    w / 2,
                    (h / 2) - offset_y - 26,
                    Colour::WHITE,
                );
            }
            let mid_y = (h / 2) - 18 - offset_y;
            surface.draw_rect((w / 2) - 152, mid_y, 304, 34, 0x8c1111);
            surface.draw_rect((w / 2) - 151, mid_y + 1, 302, 32, Colour::BLACK);
            surface.fill_rect((w / 2) - 150, mid_y + 2, progress * 3, 30, 0x8c1111);
            surface.fill_rect(
                (w / 2) - 150 + progress * 3,
                mid_y + 2,
                300 - progress * 3,
                30,
                Colour::BLACK,
            );
            if let Some(b12) = self.media.b12.as_ref() {
                b12.centre_string(
                    &mut surface,
                    Some(message),
                    w / 2,
                    (h / 2) + 5 - offset_y,
                    Colour::WHITE,
                );
            }
        }
    }

    fn blit_title_progress(&mut self, client: &mut Client) {
        if let Some(t4) = &self.image_title4 {
            t4.blit_into(&mut self.draw_area, 202, 171);
        }
        if client.redraw_frame {
            client.redraw_frame = false;
            let regions = [
                (&self.image_title2, 128, 0),
                (&self.image_title3, 202, 371),
                (&self.image_title5, 0, 265),
                (&self.image_title6, 562, 265),
                (&self.image_title7, 128, 171),
                (&self.image_title8, 562, 171),
            ];
            for (region, x, y) in regions {
                if let Some(region) = region {
                    region.blit_into(&mut self.draw_area, x, y);
                }
            }
        }
        if let Some(t0) = &self.image_title0 {
            t0.blit_into(&mut self.draw_area, 0, 0);
        }
        if let Some(t1) = &self.image_title1 {
            t1.blit_into(&mut self.draw_area, 637, 0);
        }
    }
}

impl Renderer {
    /// Java `messageBox` presents immediately. `run` only presents after
    /// maininit, so the loading bar has to present here or the title looks
    /// like loading already finished.
    fn present_progress(&mut self, client: &mut Client) {
        if let Some(present) = client.present.as_mut() {
            let _ = present.poll(&mut client.shell);
            present.present(FrameOutput::PixMap(self.draw_area.clone()));
        }
    }
}

impl Renderer {
    pub(crate) fn tick_title_flames(&mut self, client: &mut Client) {
        let Some(flames) = self.title_flames.as_mut() else {
            return;
        };
        if !flames.active {
            return;
        }
        let (Some(left), Some(right)) = (self.image_title0.as_mut(), self.image_title1.as_mut())
        else {
            return;
        };
        flames.render_flames(left, right, client.loop_cycle);
    }
}

impl Renderer {
    /// `prepareTitle` from client-ts (1579): create the 9 title `PixMap`
    /// regions (sizes as TS) on the first frame, load the `title` jag from
    /// the cache, the four fonts, and the titlebox/titlebutton sprites.
    /// `unload_title` drops every per-head region on login or logout
    /// teardown; the `image_title2` gate then rebuilds all nine from the
    /// shared media on the next title draw.
    pub(crate) fn prepare_title(&mut self, client: &mut Client) {
        if self.image_title2.is_some() {
            return;
        }

        // Java `prepareTitle` (Client.java 1481-1488) nulls the game-frame
        // areas before allocating the title regions, so a second login
        // re-runs `prepareGame` instead of early-returning on a surviving
        // `areaChatback`. `draw_area` stays: Rust keeps one compositor
        // PixMap and the logout teardown cls it.
        self.area_chat = None;
        self.area_map = None;
        self.area_side = None;
        self.area_game = None;
        self.area_backbase1 = None;
        self.area_backbase2 = None;
        self.area_backhmid1 = None;

        self.image_title0 = Some(PixMap::new(128, 265));
        self.image_title1 = Some(PixMap::new(128, 265));
        self.image_title2 = Some(PixMap::new(509, 171));
        self.image_title3 = Some(PixMap::new(360, 132));
        self.image_title4 = Some(PixMap::new(360, 200));
        self.image_title5 = Some(PixMap::new(202, 238));
        self.image_title6 = Some(PixMap::new(203, 238));
        self.image_title7 = Some(PixMap::new(74, 94));
        self.image_title8 = Some(PixMap::new(75, 94));

        // The fonts + title content are the process-wide `Media` (task 6):
        // the first title draw decoded them once; each head re-plots its
        // own regions from the shared decodes.
        self.media = Media::process(client.resource_cache_dir(), client.revision());
        self.load_title_background();
        self.load_title_images();

        client.redraw_frame = true;
    }
}

impl Renderer {
    /// The fonts live on the process-wide `Media` (task 6): resolve the
    /// shared copy. TS `maininit` 848 loads the four fonts before both
    /// title and game draw, so an in-game client that never drew the title
    /// still has `p12` for the chat-mode labels.
    pub(super) fn load_fonts(&mut self, client: &mut Client) {
        self.media = Media::process(client.resource_cache_dir(), client.revision());
    }
}

impl Renderer {
    /// `loadTitleBackground` from client-ts (1627): JPEG `title.dat` tiled
    /// across the 9 title regions, mirrored, then the `logo` sprite. The
    /// JPEG + mirror are the shared `Media` decodes; the regions are this
    /// head's copies (the torch flames paint into 0/1).
    fn load_title_background(&mut self) {
        if let Some(background) = &self.media.title_dat {
            plot_title_bg(&mut self.image_title0, background, 0, 0);
            plot_title_bg(&mut self.image_title1, background, -637, 0);
            plot_title_bg(&mut self.image_title2, background, -128, 0);
            plot_title_bg(&mut self.image_title3, background, -202, -371);
            plot_title_bg(&mut self.image_title4, background, -202, -171);
            plot_title_bg(&mut self.image_title5, background, 0, -265);
            plot_title_bg(&mut self.image_title6, background, -562, -265);
            plot_title_bg(&mut self.image_title7, background, -128, -171);
            plot_title_bg(&mut self.image_title8, background, -562, -171);
        }
        if let Some(background) = &self.media.title_dat_flipped {
            plot_title_bg(&mut self.image_title0, background, 382, 0);
            plot_title_bg(&mut self.image_title1, background, -255, 0);
            plot_title_bg(&mut self.image_title2, background, 254, 0);
            plot_title_bg(&mut self.image_title3, background, 180, -371);
            plot_title_bg(&mut self.image_title4, background, 180, -171);
            plot_title_bg(&mut self.image_title5, background, 382, -265);
            plot_title_bg(&mut self.image_title6, background, -180, -265);
            plot_title_bg(&mut self.image_title7, background, 254, -171);
            plot_title_bg(&mut self.image_title8, background, -180, -171);
        }

        if let Some(logo) = &self.media.logo {
            if let Some(map2) = self.image_title2.as_mut() {
                let w = map2.width;
                let h = map2.height;
                let mut surface = Pix2D::with_pixels(&mut map2.pixels, w, h);
                logo.plot_sprite(
                    &mut surface,
                    (crate::client::client::APPLET_W / 2) - (logo.wi / 2) - 128,
                    18,
                );
            }
        }
    }
}

impl Renderer {
    /// `loadTitleImages` from client-ts (1697): the `titlebox` and
    /// `titlebutton` sprites plus the 12 `runes` sprites, cloned from the
    /// shared `Media` decodes (the shared copies are immutable).
    fn load_title_images(&mut self) {
        self.image_titlebox = self.media.titlebox.clone();
        self.image_titlebutton = self.media.titlebutton.clone();

        self.image_runes = self.media.runes.clone();
        if self.title_flames.is_none() {
            if let (Some(left), Some(right)) = (&self.image_title0, &self.image_title1) {
                let mut flames = TitleFlames::new(self.image_runes.clone());
                flames.setup_fire(left, right);
                flames.start();
                self.title_flames = Some(flames);
            }
        }
    }
}

impl Renderer {
    /// `unloadTitle` from client-ts (1992): stop the torch flames and drop
    /// the title sprites. Also release every per-head title region: the
    /// hosted title can rebuild them from shared `Media` after logout.
    pub fn unload_title(&mut self) {
        if let Some(flames) = self.title_flames.as_mut() {
            flames.close();
        }
        self.title_flames = None;
        self.image_titlebox = None;
        self.image_titlebutton = None;
        self.image_runes = Vec::new();
        self.image_title0 = None;
        self.image_title1 = None;
        self.image_title2 = None;
        self.image_title3 = None;
        self.image_title4 = None;
        self.image_title5 = None;
        self.image_title6 = None;
        self.image_title7 = None;
        self.image_title8 = None;
    }
}
