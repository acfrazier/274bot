use super::pix2d::{Blit, Pix2D};
use crate::io::Packet;

#[derive(Clone, Copy)]
pub(super) enum PalettePolicy {
    Raw,
    ZeroToOne,
}

pub(super) struct SpritePrefix {
    pub owi: i32,
    pub ohi: i32,
    pub palette_count: i32,
}

pub(super) struct SpriteDimensions {
    pub xof: i32,
    pub yof: i32,
    pub wi: i32,
    pub hi: i32,
    pub encoding: i32,
}

pub(super) struct Placement {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub xof: i32,
    pub yof: i32,
}

pub(super) fn read_prefix(dat: &mut Packet, index: &mut Packet) -> Option<SpritePrefix> {
    if dat.available() < 2 {
        return None;
    }
    index.pos = dat.g2() as usize;
    if index.available() < 5 {
        return None;
    }
    let owi = index.g2();
    let ohi = index.g2();
    let palette_count = index.g1();
    if index.available() < 3 * palette_count.saturating_sub(1) as usize {
        return None;
    }
    Some(SpritePrefix {
        owi,
        ohi,
        palette_count,
    })
}

pub(super) fn read_palette_into(index: &mut Packet, palette: &mut [i32], policy: PalettePolicy) {
    for i in 0..palette.len().saturating_sub(1) {
        let value = index.g3();
        palette[i + 1] = match policy {
            PalettePolicy::Raw => value,
            PalettePolicy::ZeroToOne => {
                if value == 0 {
                    1
                } else {
                    value
                }
            }
        };
    }
}

pub(super) fn skip_sprites(dat: &mut Packet, index: &mut Packet, sprite: i32) -> bool {
    for _ in 0..sprite {
        if index.available() < 6 {
            return false;
        }
        index.pos += 2;
        let a = index.g2();
        let b = index.g2();
        dat.pos = dat.pos.saturating_add((a as i64 * b as i64) as usize);
        index.pos += 1;
    }
    dat.pos <= dat.length() && index.pos <= index.length()
}

pub(super) fn read_dimensions(dat: &Packet, index: &mut Packet) -> Option<SpriteDimensions> {
    if dat.pos > dat.length() || index.pos > index.length() {
        return None;
    }
    if index.available() < 1 + 1 + 2 + 2 + 1 {
        return None;
    }
    let xof = index.g1();
    let yof = index.g1();
    let wi = index.g2();
    let hi = index.g2();
    let encoding = index.g1();
    let pixel_len = (wi as i64 * hi as i64) as usize;
    if dat.available() < pixel_len {
        return None;
    }
    Some(SpriteDimensions {
        xof,
        yof,
        wi,
        hi,
        encoding,
    })
}

pub(super) fn decode_rgb(
    dat: &mut Packet,
    data: &mut [i32],
    wi: i32,
    hi: i32,
    encoding: i32,
    palette: &[i32],
) {
    match encoding {
        0 => {
            for pixel in data {
                *pixel = palette.get(dat.g1() as usize).copied().unwrap_or(0);
            }
        }
        1 => {
            for x in 0..wi {
                for y in 0..hi {
                    data[(x + y * wi) as usize] =
                        palette.get(dat.g1() as usize).copied().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn decode_indices(dat: &mut Packet, data: &mut [i8], wi: i32, hi: i32, encoding: i32) {
    match encoding {
        0 => {
            for pixel in data {
                *pixel = dat.g1b() as i8;
            }
        }
        1 => {
            for x in 0..wi {
                for y in 0..hi {
                    data[(x + y * wi) as usize] = dat.g1b() as i8;
                }
            }
        }
        _ => {}
    }
}

struct ClipState {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dst_off: i32,
    src_off: i32,
    dst_step: i32,
    src_step: i32,
}

impl ClipState {
    fn new(surface: &Pix2D, placement: Placement) -> Self {
        let x = placement.x + placement.xof;
        let y = placement.y + placement.yof;
        Self {
            x,
            y,
            w: placement.w,
            h: placement.h,
            dst_off: x + y * surface.width,
            src_off: 0,
            dst_step: surface.width - placement.w,
            src_step: 0,
        }
    }

    fn clip_top(&mut self, surface: &Pix2D) {
        if self.y < surface.clip_min_y {
            let cutoff = surface.clip_min_y - self.y;
            self.h -= cutoff;
            self.y = surface.clip_min_y;
            self.src_off += cutoff * self.w;
            self.dst_off += cutoff * surface.width;
        }
    }

    fn clip_bottom(&mut self, surface: &Pix2D) {
        if self.y + self.h > surface.clip_max_y {
            self.h -= self.y + self.h - surface.clip_max_y;
        }
    }

    fn clip_left(&mut self, surface: &Pix2D) {
        if self.x < surface.clip_min_x {
            let cutoff = surface.clip_min_x - self.x;
            self.w -= cutoff;
            self.x = surface.clip_min_x;
            self.src_off += cutoff;
            self.dst_off += cutoff;
            self.src_step += cutoff;
            self.dst_step += cutoff;
        }
    }

    fn clip_right(&mut self, surface: &Pix2D) {
        if self.x + self.w > surface.clip_max_x {
            let cutoff = self.x + self.w - surface.clip_max_x;
            self.w -= cutoff;
            self.src_step += cutoff;
            self.dst_step += cutoff;
        }
    }

    fn blit(self) -> Option<Blit> {
        if self.w <= 0 || self.h <= 0 {
            return None;
        }
        Some(Blit {
            w: self.w,
            h: self.h,
            src_off: self.src_off,
            src_step: self.src_step,
            dst_off: self.dst_off,
            dst_step: self.dst_step,
        })
    }
}

pub(super) fn clipped_blit(surface: &Pix2D, placement: Placement) -> Option<Blit> {
    let mut state = ClipState::new(surface, placement);
    state.clip_top(surface);
    state.clip_bottom(surface);
    state.clip_left(surface);
    state.clip_right(surface);
    state.blit()
}

pub(super) fn hflip<T>(data: &mut [T], width: i32, height: i32) {
    for y in 0..height {
        let div = width / 2;
        for x in 0..div {
            let off1 = x + y * width;
            let off2 = width - x - 1 + y * width;
            data.swap(off1 as usize, off2 as usize);
        }
    }
}

pub(super) fn vflip<T>(data: &mut [T], width: i32, height: i32) {
    for y in 0..height / 2 {
        for x in 0..width {
            let off1 = x + y * width;
            let off2 = x + (height - y - 1) * width;
            data.swap(off1 as usize, off2 as usize);
        }
    }
}

pub(super) fn write_pixel(surface: &mut Pix2D, dst_off: i32, rgb: i32) {
    if let Some(p) = surface.pixels.get_mut(dst_off as usize) {
        *p = rgb;
        surface.mark_pixel(dst_off);
    }
}

pub(super) fn plot_masked<T: Copy + Default>(
    surface: &mut Pix2D,
    source: &[T],
    blit: Blit,
    mut colour: impl FnMut(T, i32) -> Option<i32>,
) {
    let Blit {
        w,
        h,
        mut src_off,
        src_step,
        mut dst_off,
        dst_step,
    } = blit;
    let qw = w >> 2;
    let rem = w & 0x3;
    for _ in 0..h {
        for _ in 0..qw {
            for _ in 0..4 {
                let value = source.get(src_off as usize).copied().unwrap_or_default();
                src_off += 1;
                if let Some(rgb) = colour(value, dst_off) {
                    write_pixel(surface, dst_off, rgb);
                }
                dst_off += 1;
            }
        }
        for _ in 0..rem {
            let value = source.get(src_off as usize).copied().unwrap_or_default();
            src_off += 1;
            if let Some(rgb) = colour(value, dst_off) {
                write_pixel(surface, dst_off, rgb);
            }
            dst_off += 1;
        }
        dst_off += dst_step;
        src_off += src_step;
    }
}

pub(super) fn plot_quick<T: Copy + Default + Into<i32>>(
    surface: &mut Pix2D,
    source: &[T],
    blit: Blit,
) {
    let Blit {
        w,
        h,
        mut src_off,
        src_step,
        mut dst_off,
        dst_step,
    } = blit;
    let qw = w >> 2;
    let rem = w & 0x3;
    for _ in 0..h {
        for _ in 0..qw {
            for _ in 0..4 {
                let rgb = source.get(src_off as usize).copied().unwrap_or_default();
                src_off += 1;
                write_pixel(surface, dst_off, rgb.into());
                dst_off += 1;
            }
        }
        for _ in 0..rem {
            let rgb = source.get(src_off as usize).copied().unwrap_or_default();
            src_off += 1;
            write_pixel(surface, dst_off, rgb.into());
            dst_off += 1;
        }
        dst_off += dst_step;
        src_off += src_step;
    }
}
