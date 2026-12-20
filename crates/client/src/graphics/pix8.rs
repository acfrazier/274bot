// Port of `~/experiments/Server/webclient/src/graphics/Pix8.ts`. The TS
// `extends Pix2D` inheritance collapses: plotting targets a `&mut Pix2D`
// instead of the global statics. `depack` throws in TS; here it returns
// `Result` and callers skip missing archives. Out-of-bounds reads follow the
// TS typed-array semantics (undefined → palette index 0 → black/transparent).

use super::pix2d::{Blit, Pix2D};
use super::sprite::{
    clipped_blit, decode_indices, hflip, read_palette_into, read_prefix, skip_sprites, vflip,
    PalettePolicy, Placement,
};
use crate::io::{JagFile, Packet};

/// One clipped scaled blit ([`Pix8::scale_plot_sprite`]): `h` rows of `w`
/// pixels written from `dst_off`, skipping `dst_step` after each row. The
/// source position (`off_w`, `off_h`) is 16.16 fixed point, stepped by
/// `scale_crop_width` per pixel and `scale_crop_height` per row, in a source
/// `src_width` pixels wide.
struct ScaleBlit {
    w: i32,
    h: i32,
    dst_off: i32,
    dst_step: i32,
    off_w: i32,
    off_h: i32,
    scale_crop_width: i32,
    scale_crop_height: i32,
    src_width: i32,
}

struct ScaleParams {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    off_w: i32,
    off_h: i32,
    scale_crop_width: i32,
    scale_crop_height: i32,
    src_width: i32,
}

#[derive(Clone)]
pub struct Pix8 {
    pub data: Vec<i8>,
    pub bpal: Vec<i32>, // base palette
    pub wi: i32,        // width
    pub hi: i32,        // height
    pub xof: i32,       // x offset
    pub yof: i32,       // y offset
    pub owi: i32,       // original width
    pub ohi: i32,       // original height
}

impl Pix8 {
    pub fn new(width: i32, height: i32, palette: Vec<i32>) -> Self {
        Pix8 {
            data: vec![0; (width as usize) * (height as usize)],
            wi: width,
            hi: height,
            owi: width,
            ohi: height,
            xof: 0,
            yof: 0,
            bpal: palette,
        }
    }

    pub fn depack(jag: &JagFile, name: &str, sprite: i32) -> Option<Self> {
        let mut dat = Packet::new(jag.read(&format!("{name}.dat"))?);
        let mut index = Packet::new(jag.read("index.dat")?);
        let prefix = read_prefix(&mut dat, &mut index)?;
        let mut bpal = vec![0i32; prefix.palette_count as usize];
        read_palette_into(&mut index, &mut bpal, PalettePolicy::Raw);
        if !skip_sprites(&mut dat, &mut index, sprite) {
            return None;
        }
        let dimensions = super::sprite::read_dimensions(&dat, &mut index)?;
        let mut image = Pix8::new(dimensions.wi, dimensions.hi, bpal);
        image.xof = dimensions.xof;
        image.yof = dimensions.yof;
        image.owi = prefix.owi;
        image.ohi = prefix.ohi;
        decode_indices(
            &mut dat,
            &mut image.data,
            dimensions.wi,
            dimensions.hi,
            dimensions.encoding,
        );
        Some(image)
    }

    pub fn halve_size(&mut self) {
        self.owi /= 2;
        self.ohi /= 2;

        let mut pixels = vec![0i8; (self.owi as usize) * (self.ohi as usize)];
        let mut off = 0;
        for y in 0..self.hi {
            for x in 0..self.wi {
                let dst = ((x + self.xof) >> 1) + ((y + self.yof) >> 1) * self.owi;
                pixels[dst as usize] = self.data[off];
                off += 1;
            }
        }

        self.data = pixels;
        self.wi = self.owi;
        self.hi = self.ohi;
        self.xof = 0;
        self.yof = 0;
    }

    pub fn trim(&mut self) {
        if self.wi == self.owi && self.hi == self.ohi {
            return;
        }

        let mut pixels = vec![0i8; (self.owi as usize) * (self.ohi as usize)];
        let mut off = 0;
        for y in 0..self.hi {
            for x in 0..self.wi {
                pixels[(x + self.xof + (y + self.yof) * self.owi) as usize] = self.data[off];
                off += 1;
            }
        }

        self.data = pixels;
        self.wi = self.owi;
        self.hi = self.ohi;
        self.xof = 0;
        self.yof = 0;
    }

    pub fn rgb_adjust(&mut self, r: i32, g: i32, b: i32) {
        for i in 0..self.bpal.len() {
            let mut red = (self.bpal[i] >> 16) & 0xff;
            red += r;
            red = red.clamp(0, 255);

            let mut green = (self.bpal[i] >> 8) & 0xff;
            green += g;
            green = green.clamp(0, 255);

            let mut blue = self.bpal[i] & 0xff;
            blue += b;
            blue = blue.clamp(0, 255);

            self.bpal[i] = (red << 16) + (green << 8) + blue;
        }
    }

    pub fn hflip(&mut self) {
        hflip(&mut self.data, self.wi, self.hi);
    }

    pub fn vflip(&mut self) {
        vflip(&mut self.data, self.wi, self.hi);
    }

    pub fn plot_sprite(&self, surface: &mut Pix2D, x: i32, y: i32) {
        let placement = Placement {
            x,
            y,
            w: self.wi,
            h: self.hi,
            xof: self.xof,
            yof: self.yof,
        };
        if let Some(blit) = clipped_blit(surface, placement) {
            self.plot(surface, blit);
        }
    }

    fn plot(&self, surface: &mut Pix2D, blit: Blit) {
        super::sprite::plot_masked(surface, &self.data, blit, |pal_index, _| {
            if pal_index == 0 {
                None
            } else {
                Some(
                    self.bpal
                        .get((pal_index as u8) as usize)
                        .copied()
                        .unwrap_or(0),
                )
            }
        });
    }

    // mapview applet:

    pub fn scale_plot_sprite(
        &self,
        surface: &mut Pix2D,
        arg0: i32,
        arg1: i32,
        arg2: i32,
        arg3: i32,
    ) {
        let blit = self.scale_blit(surface, arg0, arg1, arg2, arg3);
        self.plot_scale(surface, blit);
    }

    fn scale_parameters(
        &self,
        mut arg0: i32,
        mut arg1: i32,
        mut arg2: i32,
        mut arg3: i32,
    ) -> ScaleParams {
        let local24 = self.owi;
        let local27 = self.ohi;
        let local33 = local24.wrapping_shl(16).checked_div(arg2).unwrap_or(0);
        let local39 = local27.wrapping_shl(16).checked_div(arg3).unwrap_or(0);
        arg0 += (self.xof.wrapping_mul(arg2) + local24 - 1) / local24;
        arg1 += (self.yof.wrapping_mul(arg3) + local27 - 1) / local27;
        let local7 = if self.xof.wrapping_mul(arg2) % local24 != 0 {
            (local24.wrapping_sub(self.xof.wrapping_mul(arg2) % local24))
                .wrapping_shl(16)
                .checked_div(arg2)
                .unwrap_or(0)
        } else {
            0
        };
        let local9 = if self.yof.wrapping_mul(arg3) % local27 != 0 {
            (local27.wrapping_sub(self.yof.wrapping_mul(arg3) % local27))
                .wrapping_shl(16)
                .checked_div(arg3)
                .unwrap_or(0)
        } else {
            0
        };
        arg2 = arg2.wrapping_mul(self.wi - (local7 >> 16)) / local24;
        arg3 = arg3.wrapping_mul(self.hi - (local9 >> 16)) / local27;
        ScaleParams {
            x: arg0,
            y: arg1,
            w: arg2,
            h: arg3,
            off_w: local7,
            off_h: local9,
            scale_crop_width: local33,
            scale_crop_height: local39,
            src_width: self.wi,
        }
    }

    fn scale_blit(&self, surface: &Pix2D, arg0: i32, arg1: i32, arg2: i32, arg3: i32) -> ScaleBlit {
        let params = self.scale_parameters(arg0, arg1, arg2, arg3);
        let mut x = params.x;
        let mut y = params.y;
        let mut w = params.w;
        let mut h = params.h;
        let mut off_w = params.off_w;
        let mut off_h = params.off_h;
        let mut dst_off = x + y * surface.width;
        let mut dst_step = surface.width - w;
        if y < surface.clip_min_y {
            let cutoff = surface.clip_min_y - y;
            h -= cutoff;
            y = 0;
            dst_off = dst_off.wrapping_add(cutoff.wrapping_mul(surface.width));
            off_h = off_h.wrapping_add(params.scale_crop_height.wrapping_mul(cutoff));
        }
        if y + h > surface.clip_max_y {
            h -= y + h - surface.clip_max_y;
        }
        if x < surface.clip_min_x {
            let cutoff = surface.clip_min_x - x;
            w -= cutoff;
            x = 0;
            dst_off += cutoff;
            off_w = off_w.wrapping_add(params.scale_crop_width.wrapping_mul(cutoff));
            dst_step += cutoff;
        }
        if x + w > surface.clip_max_x {
            let cutoff = x + w - surface.clip_max_x;
            w -= cutoff;
            dst_step += cutoff;
        }
        ScaleBlit {
            w,
            h,
            dst_off,
            dst_step,
            off_w,
            off_h,
            scale_crop_width: params.scale_crop_width,
            scale_crop_height: params.scale_crop_height,
            src_width: params.src_width,
        }
    }

    fn plot_scale(&self, surface: &mut Pix2D, blit: ScaleBlit) {
        let ScaleBlit {
            w,
            h,
            mut dst_off,
            dst_step,
            mut off_w,
            mut off_h,
            scale_crop_width,
            scale_crop_height,
            src_width,
        } = blit;
        let last_off_w = off_w;
        for _ in 0..h {
            let off_y = (off_h >> 16) * src_width;
            for _ in 0..w {
                let index = (off_w >> 16) + off_y;
                let rgb = self.data.get(index as usize).copied();
                match rgb {
                    // TS: out-of-bounds src reads as `undefined`, which is not
                    // `== 0` and writes `bpal[0]` (= 0) into the destination.
                    None => {
                        if let Some(p) = surface.pixels.get_mut(dst_off as usize) {
                            *p = self.bpal.first().copied().unwrap_or(0);
                            surface.mark_pixel(dst_off);
                        }
                        dst_off += 1;
                    }
                    Some(0) => {
                        dst_off += 1;
                    }
                    Some(rgb) => {
                        if let Some(p) = surface.pixels.get_mut(dst_off as usize) {
                            *p = self.bpal.get((rgb as u8) as usize).copied().unwrap_or(0);
                            surface.mark_pixel(dst_off);
                        }
                        dst_off += 1;
                    }
                }
                off_w = off_w.wrapping_add(scale_crop_width);
            }
            off_h = off_h.wrapping_add(scale_crop_height);
            off_w = last_off_w;
            dst_off += dst_step;
        }
    }
}
