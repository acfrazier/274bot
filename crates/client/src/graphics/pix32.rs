// Port of `~/experiments/Server/webclient/src/graphics/Pix32.ts`. The TS
// `extends Pix2D` inheritance collapses: plotting targets a `&mut Pix2D`.
// `fromJpeg` decodes a jag JPEG (title.dat); a 0x00 first byte is patched
// to 0xFF as client-ts `decodeJpeg`. Rotated plots read the source through
// `.get()` because out-of-bounds samples are normal there (TS typed arrays
// return `undefined` → 0); destination writes outside the framebuffer are
// skipped (TS silently ignores them).

use super::pix2d::Pix2D;
use super::pix8::Pix8;
use crate::datastruct::{LinkableTrait, Links};
use crate::io::JagFile;
use crate::render::budget::{BudgetCharge, ByteBudget, RenderLimit};

mod decode;
mod plot;
mod rotate;

/// One rotated, zoomed sprite plot ([`Pix32::rotate_plot_sprite`],
/// [`Pix32::scanline_rotate_plot_sprite`]): the `w`×`h` destination box at
/// (`x`, `y`), the sprite point (`anchor_x`, `anchor_y`) drawn at the box
/// centre, the angle `theta` (radians for `rotate_plot_sprite`, 2048ths of
/// a turn for `scanline_rotate_plot_sprite`, as in TS) and the `zoom` (256
/// is 1:1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RotateBlit {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub anchor_x: i32,
    pub anchor_y: i32,
    pub theta: f64,
    pub zoom: i32,
}

#[derive(Clone)]
pub struct Pix32 {
    pub data: Vec<i32>,
    pub wi: i32,  // width
    pub hi: i32,  // height
    pub xof: i32, // x offset
    pub yof: i32, // y offset
    pub owi: i32, // original width
    pub ohi: i32, // original height
    /// Cache-link state for the `LruCache` the `ObjType.spriteCache`
    /// renders into (Java `Linkable2` superclass).
    pub links: Links,
}

impl LinkableTrait for Pix32 {
    fn links(&self) -> &Links {
        &self.links
    }

    fn links_mut(&mut self) -> &mut Links {
        &mut self.links
    }

    fn sentinel() -> Self {
        Pix32::new(0, 0)
    }
}

impl Pix32 {
    pub fn new(width: i32, height: i32) -> Self {
        Pix32 {
            data: vec![0; (width as usize) * (height as usize)],
            wi: width,
            hi: height,
            owi: width,
            ohi: height,
            xof: 0,
            yof: 0,
            links: Links::new(0),
        }
    }

    /// `Pix32.fromJpeg(archive, name)`: decode a JPEG stored in the jag.
    /// Client-ts `decodeJpeg` patches a missing SOI (`data[0] !== 0xff`).
    pub fn from_jpeg(jag: &JagFile, name: &str) -> Option<Self> {
        let mut bytes = jag.read(name)?;
        if bytes.first().copied() != Some(0xff) {
            if bytes.is_empty() {
                return None;
            }
            bytes[0] = 0xff;
        }
        let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
            .ok()?
            .to_rgb8();
        let wi = decoded.width() as i32;
        let hi = decoded.height() as i32;
        let mut data = Vec::with_capacity((wi as usize) * (hi as usize));
        for pixel in decoded.pixels() {
            let [r, g, b] = pixel.0;
            data.push(((r as i32) << 16) | ((g as i32) << 8) | (b as i32));
        }
        Some(Pix32 {
            data,
            wi,
            hi,
            owi: wi,
            ohi: hi,
            xof: 0,
            yof: 0,
            links: Links::new(0),
        })
    }

    pub fn depack(jag: &JagFile, name: &str, sprite: i32) -> Option<Self> {
        decode::depack(jag, name, sprite)
    }

    pub(crate) fn depack_render(
        jag: &JagFile,
        name: &str,
        sprite: i32,
        scratch_budget: &ByteBudget,
        retained_budget: &ByteBudget,
    ) -> Result<Option<(Self, BudgetCharge)>, RenderLimit> {
        decode::depack_render(jag, name, sprite, scratch_budget, retained_budget)
    }

    pub fn rgb_adjust(&mut self, r: i32, g: i32, b: i32) {
        for i in 0..self.data.len() {
            let rgb = self.data[i];
            if rgb != 0 {
                let mut red = (rgb >> 16) & 0xff;
                red += r;
                red = red.clamp(1, 255);

                let mut green = (rgb >> 8) & 0xff;
                green += g;
                green = green.clamp(1, 255);

                let mut blue = rgb & 0xff;
                blue += b;
                blue = blue.clamp(1, 255);

                self.data[i] = (red << 16) + (green << 8) + blue;
            }
        }
    }

    pub fn trim(&mut self) {
        let mut pixels = vec![0; (self.owi as usize) * (self.ohi as usize)];
        for y in 0..self.hi {
            for x in 0..self.wi {
                pixels[((self.yof + y) * self.owi + self.xof + x) as usize] =
                    self.data[(self.wi * y + x) as usize];
            }
        }
        self.data = pixels;
        self.wi = self.owi;
        self.hi = self.ohi;
        self.xof = 0;
        self.yof = 0;
    }

    pub fn hflip(&mut self) {
        super::sprite::hflip(&mut self.data, self.wi, self.hi);
    }

    pub fn vflip(&mut self) {
        super::sprite::vflip(&mut self.data, self.wi, self.hi);
    }

    pub fn quick_plot_sprite(&self, surface: &mut Pix2D, x: i32, y: i32) {
        plot::quick_plot_sprite(self, surface, x, y);
    }

    pub fn plot_sprite(&self, surface: &mut Pix2D, x: i32, y: i32) {
        plot::plot_sprite(self, surface, x, y);
    }

    pub fn trans_plot_sprite(&self, surface: &mut Pix2D, x: i32, y: i32, alpha: i32) {
        plot::trans_plot_sprite(self, surface, x, y, alpha);
    }

    pub fn scanline_rotate_plot_sprite(
        &self,
        surface: &mut Pix2D,
        blit: RotateBlit,
        line_start: &[i32],
        line_width: &[i32],
    ) {
        plot::scanline_rotate_plot_sprite(self, surface, blit, line_start, line_width);
    }

    pub fn rotate_plot_sprite(&self, surface: &mut Pix2D, blit: RotateBlit) {
        plot::rotate_plot_sprite(self, surface, blit);
    }

    pub fn scanline_plot_sprite(&self, surface: &mut Pix2D, mask: &Pix8, x: i32, y: i32) {
        plot::scanline_plot_sprite(self, surface, mask, x, y);
    }
}
