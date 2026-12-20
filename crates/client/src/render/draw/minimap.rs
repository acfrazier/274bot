mod buffer;
mod detail;
mod dots;
mod draw;

use crate::client::client::Client;
use crate::graphics::{Colour, Pix2D};
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

impl Renderer {
    /// Java `REBUILD_NORMAL` / `checkMinimap` (Client.java / TS 6832-6835):
    /// bind `area_game` without cls so the last 3D frame stays frozen, plot
    /// "Loading - please wait." on top, blit (4, 4). Missing `p12` skips
    /// the string (the frozen pixels still blit). Gated on `draw`.
    /// `checkMinimap`'s draw-only loading splash (TS 5076): "Loading -
    /// please wait." into `area_game`, blitted at (4, 4) while the scene
    /// is not built. `mainredraw` runs it before the frame stages; the GPU
    /// backend re-runs it under the chrome recorder so the text is part of
    /// the quad frame.
    pub(crate) fn scene_loading_splash(&mut self, client: &mut Client) {
        if let Some(ag) = self.area_game.as_mut() {
            let mut surface = Pix2D::with_pixels(&mut ag.pixels, ag.width, ag.height);
            if let Some(p12) = self.media.p12.as_ref() {
                p12.centre_string(
                    &mut surface,
                    Some("Loading - please wait."),
                    257,
                    151,
                    Colour::BLACK,
                );
                p12.centre_string(
                    &mut surface,
                    Some("Loading - please wait."),
                    256,
                    150,
                    Colour::WHITE,
                );
            }
        }
        if client.draw {
            if let Some(ag) = self.area_game.as_ref() {
                ag.blit_into(&mut self.draw_area, 4, 4);
            }
        }
    }

    /// Render half of TS `checkMinimap` (5076) — the draw-only parts, run
    /// from `mainredraw` each frame (task-2b fix round 1): while the scene
    /// is loading (`scene_state == 1`) the splash is redrawn, and once the
    /// scene is built the minimap *image* is composed when `minimap_level`
    /// (reset by `login`/`map_build`) lags `minusedlevel`. The SIM half of
    /// `checkMinimap` — the low-mem level transition and `check_scene` →
    /// `map_build` — lives on `Client` and runs from `game_loop`
    /// independent of `draw` (a headless client still builds the scene).
    pub(super) fn check_minimap(&mut self, client: &mut Client) -> Result<(), RenderLimit> {
        if client.scene_state == 1 {
            self.scene_loading_splash(client);
        }
        if client.scene_state == 2 && client.minusedlevel != client.minimap_level {
            client.ensure_render_world();
            if client
                .world
                .as_deref()
                .expect(crate::render::RENDER_WORLD)
                .overlay_pending
            {
                self.world.materialize_overlay(
                    client
                        .world
                        .as_deref_mut()
                        .expect(crate::render::RENDER_WORLD),
                )?;
            }
            client.minimap_level = client.minusedlevel;
            self.minimap_build_buffer(client, client.minusedlevel);
        }
        Ok(())
    }
}
