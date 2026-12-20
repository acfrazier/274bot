// Port of `~/experiments/Server/webclient/src/graphics/PixFont.ts`. The TS
// `extends Linkable2` link chains are not needed until the client queues fonts,
// so the font is a plain struct; drawing targets a `&mut Pix2D`. `depack`
// returns `Result`. Char codes index the 256-slot arrays through `.get()`
// (TS out-of-range `charCodeAt` results read `undefined`).
//
// The tag/anti-macro draws are `&self`: the fonts are the process-wide
// shared `Media` copy, and their transient per-call state (`strikeout`,
// the reseeded `rand`) is local to the draw call.

use super::colour::Colour;
use super::pix2d::{Blit, Pix2D};
mod decode;
mod drawing;
use crate::io::JagFile;
use crate::util::JavaRandom;

pub struct PixFont {
    pub char_mask: Vec<Vec<i8>>,
    pub char_mask_width: [i32; 256],
    pub char_mask_height: [i32; 256],
    pub char_offset_x: [i32; 256],
    pub char_offset_y: [i32; 256],
    pub char_advance: [i32; 256],
    pub height: i32,
}

/// One character's mask and size, and the offset of the mask from the pen
/// position.
struct Glyph<'a> {
    mask: &'a [i8],
    ox: i32,
    oy: i32,
    w: i32,
    h: i32,
}

impl Default for PixFont {
    fn default() -> Self {
        Self::new()
    }
}

impl PixFont {
    pub fn new() -> Self {
        PixFont {
            char_mask: vec![Vec::new(); 256],
            char_mask_width: [0; 256],
            char_mask_height: [0; 256],
            char_offset_x: [0; 256],
            char_offset_y: [0; 256],
            char_advance: [0; 256],
            height: 0,
        }
    }

    pub fn depack(archive: &JagFile, name: &str, quill: bool) -> Option<Self> {
        decode::depack(archive, name, quill)
    }

    /// Sum of one row of a glyph mask; out-of-range reads stand in for the
    /// TS `undefined` (NaN), which never satisfies `<= hi / 7`.
    fn glyph_row_sum(mask: &[i8], wi: i32, hi: i32, last: bool) -> i64 {
        let mut space = 0i64;
        for y in (hi / 7)..hi {
            let idx = if last { wi + y * wi - 1 } else { y * wi };
            space += mask
                .get(idx as usize)
                .copied()
                .map(i64::from)
                .unwrap_or(i64::MIN);
        }
        space
    }

    fn glyph(&self, code: u32) -> Glyph<'_> {
        Glyph {
            mask: self
                .char_mask
                .get(code as usize)
                .map(|m| m.as_slice())
                .unwrap_or(&[]),
            ox: self.char_offset_x.get(code as usize).copied().unwrap_or(0),
            oy: self.char_offset_y.get(code as usize).copied().unwrap_or(0),
            w: self
                .char_mask_width
                .get(code as usize)
                .copied()
                .unwrap_or(0),
            h: self
                .char_mask_height
                .get(code as usize)
                .copied()
                .unwrap_or(0),
        }
    }

    pub fn centre_string(&self, surface: &mut Pix2D, str: Option<&str>, x: i32, y: i32, rgb: i32) {
        let str = match str {
            Some(s) => s,
            None => return,
        };
        self.draw_string(
            surface,
            Some(str),
            x - self.string_wid(Some(str)) / 2,
            y,
            rgb,
        );
    }

    pub fn centre_string_tag(
        &self,
        surface: &mut Pix2D,
        str: &str,
        x: i32,
        y: i32,
        rgb: i32,
        shadowed: bool,
    ) {
        self.draw_string_tag(
            surface,
            str,
            x - self.string_wid(Some(str)) / 2,
            y,
            rgb,
            shadowed,
        );
    }

    fn tag_span_at<'a>(str: &'a str, bytes: &[u8], i: usize) -> Option<(&'a str, usize)> {
        if bytes[i] != b'@' {
            return None;
        }
        let rest = &str[i + 1..];
        let mut chars = rest.char_indices();
        chars.next()?;
        chars.next()?;
        chars.next()?;
        let (end_rel, closing) = chars.next()?;
        if closing != '@' {
            return None;
        }
        Some((&rest[..end_rel], 1 + end_rel + 1))
    }

    pub fn string_wid(&self, str: Option<&str>) -> i32 {
        let str = match str {
            Some(s) => s,
            None => return 0,
        };
        let bytes = str.as_bytes();
        let mut w = 0;
        let mut c = 0;
        while c < bytes.len() {
            if let Some((_, span)) = Self::tag_span_at(str, bytes, c) {
                c += span;
            } else {
                let ch = str[c..].chars().next().unwrap_or('\0');
                w += self
                    .char_advance
                    .get(ch as u32 as usize)
                    .copied()
                    .unwrap_or(0);
                c += ch.len_utf8();
            }
        }
        w
    }

    pub fn draw_string(
        &self,
        surface: &mut Pix2D,
        str: Option<&str>,
        mut x: i32,
        mut y: i32,
        rgb: i32,
    ) {
        let str = match str {
            Some(s) => s,
            None => return,
        };
        y -= self.height;
        for c in str.chars() {
            let code = c as u32;
            if code != 32 {
                self.plot_letter(surface, &self.glyph(code), x, y, rgb);
            }
            x += self.char_advance.get(code as usize).copied().unwrap_or(0);
        }
    }

    pub fn centre_string_wave(
        &self,
        surface: &mut Pix2D,
        str: Option<&str>,
        mut x: i32,
        y: i32,
        rgb: i32,
        phase: i32,
    ) {
        let str = match str {
            Some(s) => s,
            None => return,
        };
        x -= self.string_wid(Some(str)) / 2;
        let off_y = y - self.height;
        for (i, c) in str.chars().enumerate() {
            let code = c as u32;
            if code != 32 {
                let wave = (f64::sin(i as f64 / 2.0 + phase as f64 / 5.0) * 5.0) as i32;
                self.plot_letter(surface, &self.glyph(code), x, off_y + wave, rgb);
            }
            x += self.char_advance.get(code as usize).copied().unwrap_or(0);
        }
    }

    pub fn draw_string_tag(
        &self,
        surface: &mut Pix2D,
        str: &str,
        mut x: i32,
        mut y: i32,
        mut rgb: i32,
        shadowed: bool,
    ) {
        // The strikeout flag is per-call scratch (the fonts are the shared
        // `Media` copy): the `@str@` tag sets it, the end-of-line hline
        // reads it.
        let mut strikeout = false;
        let start_x = x;
        let bytes = str.as_bytes();
        y -= self.height;
        let mut i = 0;
        while i < bytes.len() {
            if let Some((tag, span)) = Self::tag_span_at(str, bytes, i) {
                if tag == "str" {
                    strikeout = true;
                } else {
                    let tag = self.update_state(tag);
                    if tag != -1 {
                        rgb = tag;
                    }
                }
                i += span;
            } else {
                let ch = str[i..].chars().next().unwrap_or('\0');
                let code = ch as u32;
                if code != 32 {
                    let glyph = self.glyph(code);
                    if shadowed {
                        self.plot_letter(surface, &glyph, x + 1, y + 1, Colour::BLACK);
                    }
                    self.plot_letter(surface, &glyph, x, y, rgb);
                }
                x += self.char_advance.get(code as usize).copied().unwrap_or(0);
                i += ch.len_utf8();
            }
        }
        if strikeout {
            surface.hline(
                start_x,
                y + (self.height as f64 * 0.7) as i32,
                x - start_x,
                Colour::DARKRED,
            );
        }
    }

    /// TS `drawStringAntiMacro(str, x, y, rgb, shadowed, seed)` with
    /// `shadowed` always set: its only caller (the tooltip) draws the black
    /// drop shadow.
    pub fn draw_string_anti_macro(
        &self,
        surface: &mut Pix2D,
        str: &str,
        mut x: i32,
        y: i32,
        mut rgb: i32,
        seed: i32,
    ) {
        // `self.rand` is reseeded at every call, so a local instance
        // reproduces the exact draw sequence (the shared fonts hold no
        // per-call state).
        let mut rand = JavaRandom::new(seed as i64);
        let rand_alpha = (rand.next_int() & 0x1f) + 192;
        let off_y = y - self.height;
        let bytes = str.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if let Some((tag, span)) = Self::tag_span_at(str, bytes, i) {
                if tag != "str" {
                    let tag = self.update_state(tag);
                    if tag != -1 {
                        rgb = tag;
                    }
                }
                i += span;
            } else {
                let ch = str[i..].chars().next().unwrap_or('\0');
                let code = ch as u32;
                if code != 32 {
                    let glyph = self.glyph(code);
                    self.plot_letter_trans(surface, &glyph, x + 1, off_y + 1, Colour::BLACK, 192);
                    self.plot_letter_trans(surface, &glyph, x, off_y, rgb, rand_alpha);
                }
                x += self.char_advance.get(code as usize).copied().unwrap_or(0);
                if (rand.next_int() & 0x3) == 0 {
                    x += 1;
                }
                i += ch.len_utf8();
            }
        }
    }

    pub fn update_state(&self, tag: &str) -> i32 {
        drawing::basic_tag_colour(tag)
            .or_else(|| drawing::extended_tag_colour(tag))
            .unwrap_or(-1)
    }

    pub fn draw_string_right(
        &self,
        surface: &mut Pix2D,
        str: &str,
        x: i32,
        y: i32,
        rgb: i32,
        shadowed: bool,
    ) {
        if shadowed {
            self.draw_string(
                surface,
                Some(str),
                x - self.string_wid(Some(str)) + 1,
                y + 1,
                Colour::BLACK,
            );
        }
        self.draw_string(surface, Some(str), x - self.string_wid(Some(str)), y, rgb);
    }

    /// Plot `glyph` in `rgb` with the pen at (`x`, `y`).
    fn plot_letter(&self, surface: &mut Pix2D, glyph: &Glyph<'_>, x: i32, y: i32, rgb: i32) {
        if let Some(blit) = drawing::glyph_blit(surface, glyph, x, y) {
            self.plot(surface, glyph.mask, rgb, blit);
        }
    }

    fn plot(&self, surface: &mut Pix2D, src: &[i8], rgb: i32, blit: Blit) {
        let Blit {
            w,
            h,
            mut src_off,
            src_step,
            mut dst_off,
            dst_step,
        } = blit;
        let hw = w >> 2;
        let rem = w & 0x3;

        for _ in 0..h {
            for _ in 0..hw {
                for _ in 0..4 {
                    Self::plot_opaque_pixel(surface, src, &mut src_off, &mut dst_off, rgb);
                }
            }
            for _ in 0..rem {
                Self::plot_opaque_pixel(surface, src, &mut src_off, &mut dst_off, rgb);
            }
            dst_off += dst_step;
            src_off += src_step;
        }
    }

    fn plot_letter_trans(
        &self,
        surface: &mut Pix2D,
        glyph: &Glyph<'_>,
        x: i32,
        y: i32,
        rgb: i32,
        alpha: i32,
    ) {
        if let Some(blit) = drawing::glyph_blit(surface, glyph, x, y) {
            self.plot_trans(surface, glyph.mask, rgb, blit, alpha);
        }
    }

    fn plot_opaque_pixel(
        surface: &mut Pix2D,
        src: &[i8],
        src_off: &mut i32,
        dst_off: &mut i32,
        rgb: i32,
    ) {
        if src.get(*src_off as usize).copied().unwrap_or(0) == 0 {
            *dst_off += 1;
        } else {
            if let Some(p) = surface.pixels.get_mut(*dst_off as usize) {
                *p = rgb;
                surface.mark_pixel(*dst_off);
            }
            *dst_off += 1;
        }
        *src_off += 1;
    }

    fn plot_trans(&self, surface: &mut Pix2D, src: &[i8], rgb: i32, blit: Blit, alpha: i32) {
        let Blit {
            w,
            h,
            mut src_off,
            src_step,
            mut dst_off,
            dst_step,
        } = blit;
        let mixed = ((((rgb & 0xff00ff).wrapping_mul(alpha)) & 0xff00_ff00u32 as i32)
            + (((rgb & 0xff00).wrapping_mul(alpha)) & 0xff0000))
            >> 8;
        let inv_alpha = 256 - alpha;

        for _ in 0..h {
            for _ in 0..w {
                if src.get(src_off as usize).copied().unwrap_or(0) == 0 {
                    dst_off += 1;
                } else {
                    let dst_rgb = surface.pixels[dst_off as usize];
                    surface.pixels[dst_off as usize] = (((((dst_rgb & 0xff00ff)
                        .wrapping_mul(inv_alpha))
                        & 0xff00_ff00u32 as i32)
                        + (((dst_rgb & 0xff00).wrapping_mul(inv_alpha)) & 0xff0000))
                        >> 8)
                        .wrapping_add(mixed);
                    surface.mark_pixel(dst_off);
                    dst_off += 1;
                }
                src_off += 1;
            }
            dst_off += dst_step;
            src_off += src_step;
        }
    }
}
