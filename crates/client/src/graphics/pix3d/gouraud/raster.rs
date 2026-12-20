use super::super::super::pix2d::Pix2D;
use super::super::tables::Pix3D;
use super::super::types::Pix3DDraw;

#[derive(Clone, Copy)]
pub(super) struct LowSpan {
    off: i32,
    quads: i32,
    tail: i32,
    colour: i32,
    step: i32,
}

fn lookup_rgb(colour: i32) -> i32 {
    Pix3D::colour_table()
        .get((colour >> 8) as usize)
        .copied()
        .unwrap_or(0)
}

fn scale(rgb: i32, mask: i32, factor: i32) -> i32 {
    (((rgb & mask).wrapping_mul(factor)) >> 8) & mask
}

fn scaled_src(rgb: i32, inv_alpha: i32) -> i32 {
    scale(rgb, 0xff00ff, inv_alpha) + scale(rgb, 0xff00, inv_alpha)
}

impl Pix3DDraw {
    pub(super) fn raster_low_detail(
        &self,
        surface: &mut Pix2D,
        x_a: i32,
        x_b: i32,
        colour_a: i32,
        colour_b: i32,
        off: i32,
    ) {
        if self.hclip {
            self.raster_low_clipped(surface, x_a, x_b, colour_a, colour_b, off);
        } else if x_a < x_b {
            self.raster_low_open(surface, x_a, x_b, colour_a, colour_b, off);
        }
    }

    fn raster_low_clipped(
        &self,
        surface: &mut Pix2D,
        mut x_a: i32,
        mut x_b: i32,
        mut colour_a: i32,
        colour_b: i32,
        mut off: i32,
    ) {
        let colour_step = if x_b - x_a > 3 {
            (colour_b - colour_a) / (x_b - x_a)
        } else {
            0
        };
        if x_b > surface.size_x {
            x_b = surface.size_x;
        }
        if x_a < 0 {
            colour_a = colour_a.wrapping_sub(x_a.wrapping_mul(colour_step));
            x_a = 0;
        }
        if x_a >= x_b {
            return;
        }
        off += x_a;
        let span = LowSpan {
            off,
            quads: (x_b - x_a) >> 2,
            tail: (x_b - x_a) & 0x3,
            colour: colour_a,
            step: colour_step.wrapping_shl(2),
        };
        if Self::span_in_bounds(surface, off, x_b - x_a) {
            self.low_span_fast(surface, span);
            surface.mark_row(off, x_b - x_a);
        } else {
            self.low_span(surface, span);
        }
    }

    fn low_span_fast(&self, surface: &mut Pix2D, span: LowSpan) {
        if self.trans == 0 {
            Self::low_opaque_fast(surface, span);
        } else {
            Self::low_blend_fast(surface, span, self.trans);
        }
    }

    fn low_opaque_fast(surface: &mut Pix2D, span: LowSpan) {
        let mut idx = span.off as usize;
        let mut colour = span.colour;
        for _ in 0..span.quads {
            let rgb = lookup_rgb(colour);
            colour = colour.wrapping_add(span.step);
            for _ in 0..4 {
                surface.pixels[idx] = rgb;
                idx += 1;
            }
        }
        if span.tail > 0 {
            let rgb = lookup_rgb(colour);
            for _ in 0..span.tail {
                surface.pixels[idx] = rgb;
                idx += 1;
            }
        }
    }

    fn low_blend_fast(surface: &mut Pix2D, span: LowSpan, alpha: i32) {
        let mut idx = span.off as usize;
        let mut colour = span.colour;
        let inv_alpha = 256 - alpha;
        for _ in 0..span.quads {
            let src = scaled_src(lookup_rgb(colour), inv_alpha);
            colour = colour.wrapping_add(span.step);
            for _ in 0..4 {
                let d = surface.pixels[idx];
                surface.pixels[idx] = src + scale(d, 0xff00ff, alpha) + scale(d, 0xff00, alpha);
                idx += 1;
            }
        }
        if span.tail > 0 {
            let src = scaled_src(lookup_rgb(colour), inv_alpha);
            for _ in 0..span.tail {
                let d = surface.pixels[idx];
                surface.pixels[idx] = src + scale(d, 0xff00ff, alpha) + scale(d, 0xff00, alpha);
                idx += 1;
            }
        }
    }

    fn raster_low_open(
        &self,
        surface: &mut Pix2D,
        x_a: i32,
        x_b: i32,
        colour_a: i32,
        colour_b: i32,
        mut off: i32,
    ) {
        off += x_a;
        let quads = (x_b - x_a) >> 2;
        let step = if quads > 0 {
            ((colour_b - colour_a)
                .wrapping_mul(Pix3D::div_table().get(quads as usize).copied().unwrap_or(0)))
                >> 15
        } else {
            0
        };
        let span = LowSpan {
            off,
            quads,
            tail: (x_b - x_a) & 0x3,
            colour: colour_a,
            step,
        };
        self.low_span(surface, span);
    }

    fn low_span(&self, surface: &mut Pix2D, span: LowSpan) {
        if self.trans == 0 {
            Self::low_opaque(surface, span);
        } else {
            Self::low_blend(surface, span, self.trans);
        }
    }

    fn low_opaque(surface: &mut Pix2D, span: LowSpan) {
        let LowSpan {
            mut off,
            quads,
            tail,
            mut colour,
            step,
        } = span;
        for _ in 0..quads {
            let rgb = lookup_rgb(colour);
            colour = colour.wrapping_add(step);
            for _ in 0..4 {
                Self::put_pixel(surface, off, rgb);
                off += 1;
            }
        }
        if tail > 0 {
            let rgb = lookup_rgb(colour);
            for _ in 0..tail {
                Self::put_pixel(surface, off, rgb);
                off += 1;
            }
        }
    }

    fn low_blend(surface: &mut Pix2D, span: LowSpan, alpha: i32) {
        let LowSpan {
            mut off,
            quads,
            tail,
            mut colour,
            step,
        } = span;
        let inv_alpha = 256 - alpha;
        for _ in 0..quads {
            let src = scaled_src(lookup_rgb(colour), inv_alpha);
            colour = colour.wrapping_add(step);
            for _ in 0..4 {
                Self::blend_put(surface, off, src, alpha);
                off += 1;
            }
        }
        if tail > 0 {
            let src = scaled_src(lookup_rgb(colour), inv_alpha);
            for _ in 0..tail {
                Self::blend_put(surface, off, src, alpha);
                off += 1;
            }
        }
    }

    fn blend_put(surface: &mut Pix2D, off: i32, src: i32, alpha: i32) {
        let d = Self::pixel(surface, off);
        Self::put_pixel(
            surface,
            off,
            src + scale(d, 0xff00ff, alpha) + scale(d, 0xff00, alpha),
        );
    }

    pub(super) fn raster_full(
        &self,
        surface: &mut Pix2D,
        mut x_a: i32,
        mut x_b: i32,
        mut colour_a: i32,
        colour_b: i32,
        mut off: i32,
    ) {
        let colour_step = (colour_b - colour_a) / (x_b - x_a);
        if self.hclip {
            if x_b > surface.size_x {
                x_b = surface.size_x;
            }
            if x_a < 0 {
                colour_a = colour_a.wrapping_sub(x_a.wrapping_mul(colour_step));
                x_a = 0;
            }
            if x_a >= x_b {
                return;
            }
        }
        off += x_a;
        let len = x_b - x_a;
        if self.hclip && Self::span_in_bounds(surface, off, len) {
            if self.trans == 0 {
                Self::full_opaque_fast(surface, off, len, colour_a, colour_step);
            } else {
                Self::full_blend_fast(surface, off, len, colour_a, colour_step, self.trans);
            }
            surface.mark_row(off, len);
            return;
        }
        if self.trans == 0 {
            Self::full_opaque(surface, off, len, colour_a, colour_step);
        } else {
            Self::full_blend(surface, off, len, colour_a, colour_step, self.trans);
        }
    }

    fn full_opaque_fast(surface: &mut Pix2D, off: i32, len: i32, mut colour: i32, step: i32) {
        for idx in (off as usize..).take(len as usize) {
            surface.pixels[idx] = lookup_rgb(colour);
            colour = colour.wrapping_add(step);
        }
    }

    fn full_blend_fast(
        surface: &mut Pix2D,
        off: i32,
        len: i32,
        mut colour: i32,
        step: i32,
        alpha: i32,
    ) {
        let inv_alpha = 256 - alpha;
        for idx in (off as usize..).take(len as usize) {
            let rgb = lookup_rgb(colour);
            colour = colour.wrapping_add(step);
            let d = surface.pixels[idx];
            surface.pixels[idx] =
                scaled_src(rgb, inv_alpha) + scale(d, 0xff00ff, alpha) + scale(d, 0xff00, alpha);
        }
    }

    fn full_opaque(surface: &mut Pix2D, mut off: i32, len: i32, mut colour: i32, step: i32) {
        for _ in 0..len {
            Self::put_pixel(surface, off, lookup_rgb(colour));
            off += 1;
            colour = colour.wrapping_add(step);
        }
    }

    fn full_blend(
        surface: &mut Pix2D,
        mut off: i32,
        len: i32,
        mut colour: i32,
        step: i32,
        alpha: i32,
    ) {
        let inv_alpha = 256 - alpha;
        for _ in 0..len {
            let rgb = lookup_rgb(colour);
            colour = colour.wrapping_add(step);
            Self::blend_put(surface, off, scaled_src(rgb, inv_alpha), alpha);
            off += 1;
        }
    }
}
