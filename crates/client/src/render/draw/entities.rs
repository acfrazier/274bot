mod chat;
mod common;
mod insertion;
mod overlays;
mod phases;

use crate::client::client::Client;
use crate::render::Renderer;

impl Renderer {
    /// `coordArrow` from client-ts (4781): a no-op while `hintType`/
    /// `headicons` are not ported.
    pub(crate) fn coord_arrow(&mut self, _client: &mut Client) {}
}

impl Renderer {
    /// Java `textureRunAnims`: wrap-scroll the two hardcoded animated
    /// textures used by revision 274. The cycle gate means a texture only
    /// advances after this paint submitted it (CPU `getTexels`, or the GPU
    /// mesh stamp). Returns the per-id scroll result for the GPU atlas
    /// refresh: index 0 is texture 17 and index 1 is texture 24.
    pub(crate) fn texture_run_anims(&mut self, client: &mut Client, cycle: i32) -> [bool; 2] {
        let mut scrolled = [false; 2];
        if self.pix3d.low_mem {
            return scrolled;
        }

        for (result, id) in scrolled.iter_mut().zip([17usize, 24]) {
            if self.pix3d.tex_cycle[id] < cycle {
                continue;
            }
            let Some(texture) = self.pix3d.textures[id].as_mut() else {
                continue;
            };
            let len = (texture.wi as usize).saturating_mul(texture.hi as usize);
            if len == 0 || len > self.texture_buffer.len() || texture.data.len() < len {
                continue;
            }
            let mask = len - 1;
            let shift = (texture.wi * client.world_update_num * 2) as usize;
            for i in 0..len {
                self.texture_buffer[i] = texture.data[i.wrapping_sub(shift) & mask];
            }
            std::mem::swap(&mut texture.data, &mut self.texture_buffer);
            self.pix3d.push_texture(id as i32);
            *result = true;
        }

        scrolled
    }
}
