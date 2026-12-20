use crate::client::client::Client;
use crate::io::JagFile;
use crate::render::backend::{FrameKind, FrameOutput};
use crate::render::Renderer;

impl Renderer {
    /// `mainredraw` from Java — the frame render pass: title screen or
    /// in-game draw into `draw_area`. `draw` is the CPU-save switch: false
    /// skips the render entirely, so a headless bot burns no pixels while
    /// the network machine keeps running. Returns the composited frame (the
    /// backend-owned output, task-4 fix round 1), so the present target can
    /// consume it without re-reading `draw_area`.
    ///
    /// Re-homed onto `Renderer` (task 2b): it also runs the draw-only halves
    /// the sim loop used to touch — `check_minimap`'s render half (the
    /// loading splash and the minimap *image* build; `Client::check_minimap`
    /// runs the scene build on the sim loop) and `follow_camera`.
    pub fn mainredraw(&mut self, client: &mut Client) -> FrameOutput {
        if client.draw {
            if let Some(limit) = client.nav_debug_render_limit() {
                let kind = if client.ingame {
                    FrameKind::Game
                } else {
                    FrameKind::Title
                };
                return self.render_frame(client, kind, Some(limit));
            }
        }
        // A login-boundary mode change may leave the renderer's textures and
        // texel pool in the previous mode. Synchronize them before drawing
        // the first frame so CPU rasterization and GPU ground/water rendering
        // use the mode selected for login. Keep the backend and draw area
        // alive rather than rebuilding the renderer.
        if self.pix3d.low_mem != client.config.lowmem {
            self.pix3d.low_mem = client.config.lowmem;
            if let Ok(bytes) = std::fs::read(format!("{}/textures", client.resource_cache_dir())) {
                let jag = JagFile::new(bytes);
                self.pix3d.unpack_textures(&jag);
            }
            self.pix3d.reset_pool(20);
            self.pix3d.init_texture_palettes(0.8);
            self.pix3d.refresh_texture_averages();
            client.tex_average = self.pix3d.tex_average;
        }
        if !client.draw {
            return FrameOutput::PixMap(self.draw_area.clone());
        }
        if client.ingame {
            client.ensure_render_world();
            // Java `prepareGame` runs after login, before the first
            // `checkMinimap` compose (media/mapscene + scanline masks).
            // Doing it here — not inside `game_draw` after the compose —
            // means the first headed paint's minimap sees loaded sprites.
            self.prepare_game(client);
            if let Err(limit) = self.check_minimap(client) {
                return self.render_frame(client, FrameKind::Game, Some(limit));
            }
            // TS only follows while scene_state==2. We also chase during
            // scene_state==1 (GPU freeze-last-frame): otherwise a run-tick
            // of travel during rebuild trips the 500-unit orbit snap when
            // the new 3D appears.
            if !client.hosted_animation_cycles
                && (client.scene_state == 1 || client.scene_state == 2)
            {
                Renderer::follow_camera(client);
            }
            self.game_draw(client)
        } else {
            self.title_screen_draw(client)
        }
    }
}
