mod raster;
mod triangle;

use super::super::pix2d::Pix2D;
use super::tables::Pix3D;
use super::types::{Pix3DDraw, TextureMap, TextureSpace, TextureSpan};
use triangle::Corners;

impl Pix3DDraw {
    /// TS `textureTriangle`: texture-mapped triangle into `surface`. `x`, `y`
    /// and `shade` hold screen vertices A, B and C in order; `texture_space`
    /// is the texture-space triangle. Its origin unpacks to the TS
    /// `originX/Y/Z` parameter names (they shadow the TS `originX`/`originY`
    /// statics exactly like the TS parameters do); `self.origin_y` below is
    /// the screen origin.
    pub fn texture_triangle(
        &mut self,
        surface: &mut Pix2D,
        x: [i32; 3],
        y: [i32; 3],
        shade: [i32; 3],
        texture_space: TextureSpace,
        texture: i32,
    ) {
        debug_assert!(
            !self.scanline.is_empty(),
            "set_clipping/set_render_clipping must be called before rasterising"
        );
        let Some(texels) = self.get_texels(texture as usize) else {
            return;
        };
        let (scan, [u_stride, v_stride, w_stride]) = triangle::basis(texture_space, surface.width);
        let map = TextureMap {
            texels: &texels,
            u_stride,
            v_stride,
            w_stride,
        };
        self.fill_textured_triangle(surface, &map, scan, &Corners { x, y, shade });
        // The TS never removes the texel row from `active_texels`.
        self.active_texels[texture as usize] = Some(texels);
    }

    /// LowMem texel fetch: 4096-texel texture blocks, shade-selected via the
    /// `shade_a` block offset in `cur_u`. The shift count is masked like TS
    /// `>>>` (mod 32); out-of-range reads follow TS `undefined >>> n` → 0.
    fn texel_low_mem(texels: &[i32], cur_u: i32, cur_v: i32, shade_shift: i32) -> i32 {
        let idx = ((cur_v & 0xfc0) + (cur_u >> 6)) as usize;
        texels.get(idx).copied().unwrap_or(0) >> (shade_shift & 31)
    }
    fn texel_high_mem(texels: &[i32], cur_u: i32, cur_v: i32, shade_shift: i32) -> i32 {
        let idx = ((cur_v & 0x3f80) + (cur_u >> 7)) as usize;
        texels.get(idx).copied().unwrap_or(0) >> (shade_shift & 31)
    }
}
