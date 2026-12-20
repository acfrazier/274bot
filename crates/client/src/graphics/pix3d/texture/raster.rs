use super::{Pix2D, Pix3D, Pix3DDraw, TextureMap, TextureSpan};

trait MemLayout {
    const W_SHIFT: i32;
    const U_MAX: i32;

    fn shade_bits(shade_a: i32) -> i32;
    fn texel(texels: &[i32], cur_u: i32, cur_v: i32, shade_shift: i32) -> i32;

    fn project(u: i32, v: i32, w: i32, u_min: i32, prev: (i32, i32)) -> (i32, i32) {
        let cur_w = w >> Self::W_SHIFT;
        if cur_w == 0 {
            return prev;
        }
        (
            u.wrapping_div(cur_w).clamp(u_min, Self::U_MAX),
            v.wrapping_div(cur_w),
        )
    }
}

struct LowMem;
struct HighMem;

impl MemLayout for LowMem {
    const W_SHIFT: i32 = 12;
    const U_MAX: i32 = 4032;

    fn shade_bits(shade_a: i32) -> i32 {
        (shade_a >> 3) & 0xc0000
    }

    fn texel(texels: &[i32], cur_u: i32, cur_v: i32, shade_shift: i32) -> i32 {
        Pix3DDraw::texel_low_mem(texels, cur_u, cur_v, shade_shift)
    }
}

impl MemLayout for HighMem {
    const W_SHIFT: i32 = 14;
    const U_MAX: i32 = 16256;

    fn shade_bits(shade_a: i32) -> i32 {
        shade_a & 0x600000
    }

    fn texel(texels: &[i32], cur_u: i32, cur_v: i32, shade_shift: i32) -> i32 {
        Pix3DDraw::texel_high_mem(texels, cur_u, cur_v, shade_shift)
    }
}

struct ShadeSpan {
    x_a: i32,
    shade_a: i32,
    shade_stride: i32,
    strides: i32,
    tail: i32,
}

struct Walker {
    off: i32,
    u: i32,
    v: i32,
    w: i32,
    cur_u: i32,
    cur_v: i32,
    next_u: i32,
    next_v: i32,
    step_u: i32,
    step_v: i32,
    shade_a: i32,
    shade_stride: i32,
    shade_shift: i32,
}

impl Walker {
    fn new<L: MemLayout>(
        map: &TextureMap<'_>,
        span: &TextureSpan,
        shading: &ShadeSpan,
        dx: i32,
    ) -> Self {
        let mut u = span.u.wrapping_add((map.u_stride >> 3).wrapping_mul(dx));
        let mut v = span.v.wrapping_add((map.v_stride >> 3).wrapping_mul(dx));
        let mut w = span.w.wrapping_add((map.w_stride >> 3).wrapping_mul(dx));
        let (cur_u, cur_v) = L::project(u, v, w, 0, (0, 0));
        u = u.wrapping_add(map.u_stride);
        v = v.wrapping_add(map.v_stride);
        w = w.wrapping_add(map.w_stride);
        let (next_u, next_v) = L::project(u, v, w, 7, (0, 0));
        let mut walker = Self {
            off: span.off + shading.x_a,
            u,
            v,
            w,
            cur_u,
            cur_v,
            next_u,
            next_v,
            step_u: 0,
            step_v: 0,
            shade_a: shading.shade_a,
            shade_stride: shading.shade_stride,
            shade_shift: 0,
        };
        walker.set_steps();
        walker.apply_shade::<L>();
        walker
    }

    fn set_steps(&mut self) {
        self.step_u = (self.next_u - self.cur_u) >> 3;
        self.step_v = self.next_v.wrapping_sub(self.cur_v) >> 3;
    }

    fn apply_shade<L: MemLayout>(&mut self) {
        self.cur_u = self.cur_u.wrapping_add(L::shade_bits(self.shade_a));
        self.shade_shift = self.shade_a >> 23;
    }

    fn advance_block<L: MemLayout>(&mut self, map: &TextureMap<'_>) {
        self.cur_u = self.next_u;
        self.cur_v = self.next_v;
        self.u = self.u.wrapping_add(map.u_stride);
        self.v = self.v.wrapping_add(map.v_stride);
        self.w = self.w.wrapping_add(map.w_stride);
        (self.next_u, self.next_v) =
            L::project(self.u, self.v, self.w, 7, (self.next_u, self.next_v));
        self.set_steps();
        self.shade_a = self.shade_a.wrapping_add(self.shade_stride);
        self.apply_shade::<L>();
    }

    fn step_pixel(&mut self) {
        self.cur_u = self.cur_u.wrapping_add(self.step_u);
        self.cur_v = self.cur_v.wrapping_add(self.step_v);
    }

    fn plot<L: MemLayout, const OPAQUE: bool>(&mut self, surface: &mut Pix2D, texels: &[i32]) {
        let rgb = L::texel(texels, self.cur_u, self.cur_v, self.shade_shift);
        if OPAQUE || rgb != 0 {
            Pix3DDraw::put_pixel(surface, self.off, rgb);
        }
        self.off += 1;
    }

    fn run_blocks<L: MemLayout, const OPAQUE: bool>(
        &mut self,
        surface: &mut Pix2D,
        map: &TextureMap<'_>,
        strides: i32,
    ) {
        for _ in 0..strides {
            for i in 0..8 {
                self.plot::<L, OPAQUE>(surface, map.texels);
                if i < 7 {
                    self.step_pixel();
                }
            }
            self.advance_block::<L>(map);
        }
    }

    fn run_tail<L: MemLayout, const OPAQUE: bool>(
        &mut self,
        surface: &mut Pix2D,
        texels: &[i32],
        tail: i32,
    ) {
        for _ in 0..tail {
            self.plot::<L, OPAQUE>(surface, texels);
            self.step_pixel();
        }
    }

    fn plot_fast<L: MemLayout>(&mut self, surface: &mut Pix2D, texels: &[i32], idx: &mut usize) {
        surface.pixels[*idx] = L::texel(texels, self.cur_u, self.cur_v, self.shade_shift);
        *idx += 1;
        self.off += 1;
    }

    fn run_blocks_fast<L: MemLayout>(
        &mut self,
        surface: &mut Pix2D,
        map: &TextureMap<'_>,
        strides: i32,
        idx: &mut usize,
    ) {
        for _ in 0..strides {
            for i in 0..8 {
                self.plot_fast::<L>(surface, map.texels, idx);
                if i < 7 {
                    self.step_pixel();
                }
            }
            self.advance_block::<L>(map);
        }
    }

    fn run_tail_fast<L: MemLayout>(
        &mut self,
        surface: &mut Pix2D,
        texels: &[i32],
        tail: i32,
        idx: &mut usize,
    ) {
        for _ in 0..tail {
            self.plot_fast::<L>(surface, texels, idx);
            self.step_pixel();
        }
    }
}

impl Pix3DDraw {
    /// TS `textureRaster`: a perspective-correct texture span of
    /// `surface.pixels` starting at `off`. The TS `curU`/`curV` parameters
    /// are dropped: they are always 0 and immediately recomputed here.
    ///
    /// Writes go through `put_pixel`, so an out-of-bounds offset (negative
    /// `off`, or past the buffer) is a silent no-op like a TS typed-array
    /// write; `hclip` still clamps spans to `[0, size_x]` when set.
    pub(super) fn texture_raster(
        &self,
        surface: &mut Pix2D,
        map: &TextureMap<'_>,
        span: TextureSpan,
    ) {
        let Some(shading) = self.shade_span(surface, &span) else {
            return;
        };
        match (self.low_mem, self.opaque) {
            (true, true) => self.raster_pixels::<LowMem, true>(surface, map, &span, &shading),
            (true, false) => self.raster_pixels::<LowMem, false>(surface, map, &span, &shading),
            (false, true) => self.raster_pixels::<HighMem, true>(surface, map, &span, &shading),
            (false, false) => self.raster_pixels::<HighMem, false>(surface, map, &span, &shading),
        }
    }

    fn raster_pixels<L: MemLayout, const OPAQUE: bool>(
        &self,
        surface: &mut Pix2D,
        map: &TextureMap<'_>,
        span: &TextureSpan,
        shading: &ShadeSpan,
    ) {
        let dx = shading.x_a - self.origin_x;
        let mut walker = Walker::new::<L>(map, span, shading, dx);
        if self.hclip
            && OPAQUE
            && Self::span_in_bounds(surface, walker.off, shading.strides * 8 + shading.tail)
        {
            let off = walker.off;
            let count = shading.strides * 8 + shading.tail;
            let mut start = off as usize;
            walker.run_blocks_fast::<L>(surface, map, shading.strides, &mut start);
            walker.run_tail_fast::<L>(surface, map.texels, shading.tail, &mut start);
            surface.mark_row(off, count);
            return;
        }
        walker.run_blocks::<L, OPAQUE>(surface, map, shading.strides);
        walker.run_tail::<L, OPAQUE>(surface, map.texels, shading.tail);
    }

    fn shade_span(&self, surface: &Pix2D, span: &TextureSpan) -> Option<ShadeSpan> {
        let (x_a, x_b) = (span.x_a, span.x_b);
        if x_a >= x_b {
            return None;
        }
        if self.hclip {
            return Self::clipped_shade_span(surface, span);
        }
        let (strides, shade_stride) = if x_b - x_a > 7 {
            let strides = (x_b - x_a) >> 3;
            let div = Pix3D::div_table()
                .get(strides as usize)
                .copied()
                .unwrap_or(0);
            (
                strides,
                ((span.shade_b - span.shade_a).wrapping_mul(div)) >> 6,
            )
        } else {
            (0, 0)
        };
        Some(ShadeSpan {
            x_a,
            shade_a: span.shade_a.wrapping_shl(9),
            shade_stride,
            strides,
            tail: (x_b - x_a) & 0x7,
        })
    }

    fn clipped_shade_span(surface: &Pix2D, span: &TextureSpan) -> Option<ShadeSpan> {
        let (mut x_a, x_b) = (span.x_a, span.x_b.min(surface.size_x));
        let mut shade_a = span.shade_a;
        let shade_stride = (span.shade_b - shade_a) / (span.x_b - x_a);
        if x_a < 0 {
            shade_a = shade_a.wrapping_sub(x_a.wrapping_mul(shade_stride));
            x_a = 0;
        }
        if x_a >= x_b {
            return None;
        }
        Some(ShadeSpan {
            x_a,
            shade_a: shade_a.wrapping_shl(9),
            shade_stride: shade_stride.wrapping_shl(12),
            strides: (x_b - x_a) >> 3,
            tail: (x_b - x_a) & 0x7,
        })
    }
}
