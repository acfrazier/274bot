use super::common::overlay_entity;
use crate::client::client::Client;
use crate::graphics::Pix2D;
use crate::render::budget::RenderLimit;
use crate::render::Renderer;

impl Renderer {
    /// `entityOverlays` from Java (8870-end): the overhead prayer headicons,
    /// the hint crowns, the chat bubbles, the health bars and the hitmarks
    /// over every ready entity, drawn into `area_game` (bound here — `take`
    /// /put back as `other_overlays` does, since `game_draw_main` drops its
    /// bind before this runs). Chat bubbles collect into the `chat_*` stacks
    /// and are pushed up past each other before drawing. `coord_arrow` is a
    /// separate stub.
    pub fn entity_overlays(&mut self, client: &mut Client) -> Result<(), RenderLimit> {
        client.ensure_render_world();
        self.chat_count = 0;
        let mut game = self.area_game.take();
        let result = self.draw_entity_overlays(client, game.as_mut());
        self.area_game = game;
        result
    }

    fn draw_entity_overlays(
        &mut self,
        client: &mut Client,
        game: Option<&mut crate::graphics::PixMap>,
    ) -> Result<(), RenderLimit> {
        let Some(game) = game else {
            return Ok(());
        };
        let mut surface = Pix2D::with_pixels(&mut game.pixels, game.width, game.height);
        self.pix3d.set_clipping(surface.width, surface.height);
        self.draw_entity_overlay_pass(client, &mut surface)?;
        self.draw_chat_bubbles(client, &mut surface);
        Ok(())
    }

    fn draw_entity_overlay_pass(
        &mut self,
        client: &Client,
        surface: &mut Pix2D,
    ) -> Result<(), RenderLimit> {
        let player_count = client.player_count;
        let entity_count = player_count + client.npc_count;
        for index in -1..entity_count {
            let Some(view) = overlay_entity(client, index, player_count) else {
                continue;
            };
            if !view.ready {
                continue;
            }
            self.draw_entity_header(client, &view, index, player_count, surface);
            self.collect_entity_chat(client, &view, index, player_count)?;
            self.draw_entity_health(client, &view, surface);
            self.draw_entity_hitmarks(client, &view, surface);
        }
        Ok(())
    }
}
