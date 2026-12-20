mod raster;
mod triangle;

use super::super::pix2d::Pix2D;
use super::types::Pix3DDraw;
use triangle::Vertex;

impl Pix3DDraw {
    /// TS `gouraudTriangle(xA, xB, xC, yA, yB, yC, colourA, colourB,
    /// colourC)`: shaded triangle into `surface`, clipping against
    /// `surface.clip_max_y` and (with `hclip`) `surface.size_x`. `x`, `y` and
    /// `colour` hold vertices A, B and C in order. Colours are 16-bit shade
    /// indices into the colour table.
    pub fn gouraud_triangle(
        &mut self,
        surface: &mut Pix2D,
        x: [i32; 3],
        y: [i32; 3],
        colour: [i32; 3],
    ) {
        debug_assert!(
            !self.scanline.is_empty(),
            "set_clipping/set_render_clipping must be called before rasterising"
        );
        let vertex = |i: usize| Vertex {
            x: x[i],
            y: y[i],
            colour: colour[i],
        };
        self.raster_triangle(surface, [vertex(0), vertex(1), vertex(2)]);
    }

    /// TS `gouraudRaster`: a gouraud span of `surface.pixels` starting at
    /// `off`, `colourA/B` are shade values (the colour table is indexed by
    /// `colour >> 8`). The TS `len` parameter is dropped: it is always 0 and
    /// recomputed here.
    ///
    /// Writes go through `put_pixel`, so an out-of-bounds offset (negative
    /// `off`, or past the buffer) is a silent no-op like a TS typed-array
    /// write; `hclip` still clamps spans to `[0, size_x]` when set.
    fn gouraud_raster(
        &self,
        surface: &mut Pix2D,
        x_a: i32,
        x_b: i32,
        colour_a: i32,
        colour_b: i32,
        off: i32,
    ) {
        if self.low_detail {
            self.raster_low_detail(surface, x_a, x_b, colour_a, colour_b, off);
        } else if x_a < x_b {
            self.raster_full(surface, x_a, x_b, colour_a, colour_b, off);
        }
    }
}
