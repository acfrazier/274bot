//! Title-screen torch flames, ported from Java's `renderFlames`.
//! Production 289 measures 11 frames but divides elapsed time by 10, so the
//! controller's `floor(11 * period / 10) = 40` fixed point is 37 ms
//! (`client.java` 4006-4026; also 274 `Client.java` 6530-6550).

use std::time::{Duration, Instant};

use crate::graphics::{Colour, Pix32, Pix8, PixMap};

const FLAME_WIDTH: i32 = 128;
const FLAME_HEIGHT: i32 = 256;
const TITLE_FLAME_PIXELS: usize = 33920;
const FLAME_FRAME_TIME: Duration = Duration::from_millis(37);
const CLIENT_LOOP_TIME: Duration = Duration::from_millis(20);
const MAX_FLAME_CATCH_UP: Duration = Duration::from_secs(1);

pub struct TitleFlames {
    runes: Vec<Pix8>,
    pub active: bool,
    flame_left: Option<Pix32>,
    flame_right: Option<Pix32>,
    flame_buffer1: Vec<i32>,
    flame_buffer0: Vec<i32>,
    flame_buffer3: Vec<i32>,
    flame_buffer2: Vec<i32>,
    flame_gradient: Vec<i32>,
    flame_gradient0: Vec<i32>,
    flame_gradient1: Vec<i32>,
    flame_gradient2: Vec<i32>,
    flame_line_offset: Vec<i32>,
    pub cycle: i32,
    pub cooling_cycle: i32,
    flame_gradient_cycle0: i32,
    flame_gradient_cycle1: i32,
    rng: u32,
    last_render_at: Option<Instant>,
    update_accumulator: Duration,
    phase_accumulator: Duration,
    phase_loop_cycle: i32,
}

impl TitleFlames {
    pub(crate) fn retained_storage_bytes(&self) -> usize {
        use crate::render::budget::vec_capacity_bytes as bytes;
        bytes(&self.runes)
            + self
                .runes
                .iter()
                .map(|pix| bytes(&pix.data) + bytes(&pix.bpal))
                .sum::<usize>()
            + self.flame_left.as_ref().map_or(0, |pix| bytes(&pix.data))
            + self.flame_right.as_ref().map_or(0, |pix| bytes(&pix.data))
            + bytes(&self.flame_buffer1)
            + bytes(&self.flame_buffer0)
            + bytes(&self.flame_buffer3)
            + bytes(&self.flame_buffer2)
            + bytes(&self.flame_gradient)
            + bytes(&self.flame_gradient0)
            + bytes(&self.flame_gradient1)
            + bytes(&self.flame_gradient2)
            + bytes(&self.flame_line_offset)
    }

    pub fn new(runes: Vec<Pix8>) -> Self {
        TitleFlames {
            runes,
            active: false,
            flame_left: None,
            flame_right: None,
            flame_buffer1: Vec::new(),
            flame_buffer0: Vec::new(),
            flame_buffer3: Vec::new(),
            flame_buffer2: Vec::new(),
            flame_gradient: Vec::new(),
            flame_gradient0: Vec::new(),
            flame_gradient1: Vec::new(),
            flame_gradient2: Vec::new(),
            flame_line_offset: vec![0; FLAME_HEIGHT as usize],
            cycle: 0,
            cooling_cycle: 0,
            flame_gradient_cycle0: 0,
            flame_gradient_cycle1: 0,
            rng: 0xC0FFEE,
            last_render_at: None,
            update_accumulator: Duration::ZERO,
            phase_accumulator: Duration::ZERO,
            phase_loop_cycle: 0,
        }
    }

    pub fn setup_fire(&mut self, title_left: &PixMap, title_right: &PixMap) {
        self.setup_flame_images(title_left, title_right);
        self.setup_gradients();
        self.flame_gradient = vec![0; 256];
        self.flame_buffer0 = vec![0; 32768];
        self.flame_buffer1 = vec![0; 32768];
        self.generate_flame_cooling_map(None);
        self.flame_buffer3 = vec![0; 32768];
        self.flame_buffer2 = vec![0; 32768];
    }

    fn setup_flame_images(&mut self, title_left: &PixMap, title_right: &PixMap) {
        let mut flame_left = Pix32::new(FLAME_WIDTH, 265);
        let mut flame_right = Pix32::new(FLAME_WIDTH, 265);
        let n = TITLE_FLAME_PIXELS
            .min(title_left.pixels.len())
            .min(flame_left.data.len());
        flame_left.data[..n].copy_from_slice(&title_left.pixels[..n]);
        let n = TITLE_FLAME_PIXELS
            .min(title_right.pixels.len())
            .min(flame_right.data.len());
        flame_right.data[..n].copy_from_slice(&title_right.pixels[..n]);
        self.flame_left = Some(flame_left);
        self.flame_right = Some(flame_right);
    }

    fn setup_gradients(&mut self) {
        self.flame_gradient0 = build_gradient(&[
            (262144, 0),
            (1024, Colour::RED),
            (4, Colour::YELLOW),
            (0, Colour::WHITE),
        ]);
        self.flame_gradient1 = build_gradient(&[
            (1024, 0),
            (4, Colour::GREEN),
            (262144, Colour::CYAN),
            (0, Colour::WHITE),
        ]);
        self.flame_gradient2 = build_gradient(&[
            (4, 0),
            (262144, Colour::BLUE),
            (1024, Colour::MAGENTA),
            (0, Colour::WHITE),
        ]);
    }

    pub fn start(&mut self) {
        self.last_render_at = None;
        self.update_accumulator = Duration::ZERO;
        self.phase_accumulator = Duration::ZERO;
        self.active = true;
    }

    pub fn close(&mut self) {
        self.active = false;
        self.last_render_at = None;
        self.update_accumulator = Duration::ZERO;
        self.phase_accumulator = Duration::ZERO;
        self.flame_left = None;
        self.flame_right = None;
        self.flame_gradient.clear();
        self.flame_gradient0.clear();
        self.flame_gradient1.clear();
        self.flame_gradient2.clear();
        self.flame_buffer0.clear();
        self.flame_buffer1.clear();
        self.flame_buffer3.clear();
        self.flame_buffer2.clear();
    }

    pub fn render_flames(
        &mut self,
        title_left: &mut PixMap,
        title_right: &mut PixMap,
        loop_cycle: i32,
    ) {
        self.render_flames_at(title_left, title_right, loop_cycle, Instant::now());
    }

    fn render_flames_at(
        &mut self,
        title_left: &mut PixMap,
        title_right: &mut PixMap,
        loop_cycle: i32,
        now: Instant,
    ) {
        if !self.active {
            return;
        }

        let Some(last_render_at) = self.last_render_at.replace(now) else {
            self.phase_loop_cycle = loop_cycle;
            self.advance_flame_frame();
            self.draw_flames(title_left, title_right);
            return;
        };

        self.update_accumulator = self
            .update_accumulator
            .saturating_add(now.saturating_duration_since(last_render_at))
            .min(MAX_FLAME_CATCH_UP);

        let mut advanced = false;
        while self.update_accumulator >= FLAME_FRAME_TIME {
            self.update_accumulator -= FLAME_FRAME_TIME;
            self.phase_accumulator += FLAME_FRAME_TIME;
            while self.phase_accumulator >= CLIENT_LOOP_TIME {
                self.phase_accumulator -= CLIENT_LOOP_TIME;
                self.phase_loop_cycle = self.phase_loop_cycle.wrapping_add(1);
            }
            self.advance_flame_frame();
            advanced = true;
        }

        if advanced {
            self.draw_flames(title_left, title_right);
        }
    }

    fn advance_flame_frame(&mut self) {
        self.cycle = self.cycle.wrapping_add(1);
        self.update_flames(self.phase_loop_cycle);
        self.update_flames(self.phase_loop_cycle);
    }

    fn rand(&mut self, max: i32) -> i32 {
        self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
        ((self.rng >> 16) as i32).rem_euclid(max)
    }

    fn update_flames(&mut self, loop_cycle: i32) {
        if self.flame_buffer3.is_empty()
            || self.flame_buffer2.is_empty()
            || self.flame_buffer0.is_empty()
        {
            return;
        }

        self.add_flame_sparks();
        self.blur_flame_buffer();
        self.update_cooling();
        self.apply_cooling();
        self.update_flame_line(loop_cycle);
        self.update_gradient_cycles();
    }

    fn add_flame_sparks(&mut self) {
        for x in 10..117 {
            let rand = self.rand(100);
            if rand < 50 {
                let i = (x + ((FLAME_HEIGHT - 2) << 7)) as usize;
                if i < self.flame_buffer3.len() {
                    self.flame_buffer3[i] = 255;
                }
            }
        }

        for _ in 0..100 {
            let x = self.rand(124) + 2;
            let y = self.rand(128) + 128;
            let index = (x + (y << 7)) as usize;
            if index < self.flame_buffer3.len() {
                self.flame_buffer3[index] = 192;
            }
        }
    }

    fn blur_flame_buffer(&mut self) {
        for y in 1..FLAME_HEIGHT - 1 {
            for x in 1..127 {
                let index = (x + (y << 7)) as usize;
                self.flame_buffer2[index] = (self.flame_buffer3[index - 1]
                    + self.flame_buffer3[index + 1]
                    + self.flame_buffer3[index - 128]
                    + self.flame_buffer3[index + 128])
                    / 4;
            }
        }
    }

    fn update_cooling(&mut self) {
        self.cooling_cycle += 128;
        if self.cooling_cycle > self.flame_buffer0.len() as i32 {
            self.cooling_cycle -= self.flame_buffer0.len() as i32;
            let rune = if self.runes.is_empty() {
                None
            } else {
                let i = self.rand(self.runes.len() as i32) as usize;
                Some(self.runes[i].clone())
            };
            self.generate_flame_cooling_map(rune.as_ref());
        }
    }

    fn apply_cooling(&mut self) {
        let mask = (self.flame_buffer0.len() - 1) as i32;
        for y in 1..FLAME_HEIGHT - 1 {
            for x in 1..127 {
                let index = (x + (y << 7)) as usize;
                let mut intensity = self.flame_buffer2[index + 128]
                    - (self.flame_buffer0[((index as i32 + self.cooling_cycle) & mask) as usize]
                        / 5);
                if intensity < 0 {
                    intensity = 0;
                }
                self.flame_buffer3[index] = intensity;
            }
        }
    }

    fn update_flame_line(&mut self, loop_cycle: i32) {
        self.flame_line_offset.copy_within(1.., 0);
        let last = FLAME_HEIGHT as usize - 1;
        self.flame_line_offset[last] = ((loop_cycle as f64 / 14.0).sin() * 16.0
            + (loop_cycle as f64 / 15.0).sin() * 14.0
            + (loop_cycle as f64 / 16.0).sin() * 12.0)
            as i32;
    }

    fn update_gradient_cycles(&mut self) {
        if self.flame_gradient_cycle0 > 0 {
            self.flame_gradient_cycle0 -= 4;
        }
        if self.flame_gradient_cycle1 > 0 {
            self.flame_gradient_cycle1 -= 4;
        }
        if self.flame_gradient_cycle0 == 0 && self.flame_gradient_cycle1 == 0 {
            let rand = self.rand(2000);
            if rand == 0 {
                self.flame_gradient_cycle0 = 1024;
            } else if rand == 1 {
                self.flame_gradient_cycle1 = 1024;
            }
        }
    }

    fn generate_flame_cooling_map(&mut self, image: Option<&Pix8>) {
        if self.flame_buffer0.is_empty() || self.flame_buffer1.is_empty() {
            return;
        }
        self.flame_buffer0.fill(0);
        self.randomize_cooling_map();
        self.blur_cooling_map();
        if let Some(image) = image {
            self.apply_rune_mask(image);
        }
    }

    fn randomize_cooling_map(&mut self) {
        for _ in 0..5000 {
            let rand = self.rand(FLAME_WIDTH * FLAME_HEIGHT) as usize;
            if rand < self.flame_buffer0.len() {
                self.flame_buffer0[rand] = self.rand(256);
            }
        }
    }

    fn blur_cooling_map(&mut self) {
        for _ in 0..20 {
            for y in 1..FLAME_HEIGHT - 1 {
                for x in 1..127 {
                    let index = (x + (y << 7)) as usize;
                    self.flame_buffer1[index] = (self.flame_buffer0[index - 1]
                        + self.flame_buffer0[index + 1]
                        + self.flame_buffer0[index - 128]
                        + self.flame_buffer0[index + 128])
                        / 4;
                }
            }
            std::mem::swap(&mut self.flame_buffer0, &mut self.flame_buffer1);
        }
    }

    fn apply_rune_mask(&mut self, image: &Pix8) {
        let mut off = 0usize;
        for y in 0..image.hi {
            for x in 0..image.wi {
                let pix = image.data.get(off).copied().unwrap_or(0);
                off += 1;
                if pix != 0 {
                    let x0 = x + image.xof + 16;
                    let y0 = y + image.yof + 16;
                    let index = (x0 + (y0 << 7)) as usize;
                    if index < self.flame_buffer0.len() {
                        self.flame_buffer0[index] = 0;
                    }
                }
            }
        }
    }
    fn draw_flames(&mut self, title_left: &mut PixMap, title_right: &mut PixMap) {
        if self.flame_gradient.is_empty()
            || self.flame_gradient0.is_empty()
            || self.flame_left.is_none()
            || self.flame_right.is_none()
            || self.flame_buffer3.is_empty()
        {
            return;
        }
        if self.flame_gradient_cycle0 > 0 {
            let cycle = self.flame_gradient_cycle0;
            let target = self.flame_gradient1.clone();
            self.do_blend(cycle, &target);
        } else if self.flame_gradient_cycle1 > 0 {
            let cycle = self.flame_gradient_cycle1;
            let target = self.flame_gradient2.clone();
            self.do_blend(cycle, &target);
        } else {
            self.flame_gradient.copy_from_slice(&self.flame_gradient0);
        }

        if let Some(base) = self.flame_left.as_ref() {
            Self::draw_single_flame(
                title_left,
                base,
                0,
                &self.flame_gradient,
                &self.flame_buffer3,
                &self.flame_line_offset,
            );
        }
        if let Some(base) = self.flame_right.as_ref() {
            Self::draw_single_flame(
                title_right,
                base,
                1,
                &self.flame_gradient,
                &self.flame_buffer3,
                &self.flame_line_offset,
            );
        }
    }

    fn draw_single_flame(
        title: &mut PixMap,
        base: &Pix32,
        side: i32,
        flame_gradient: &[i32],
        flame_buffer3: &[i32],
        flame_line_offset: &[i32],
    ) {
        let n = TITLE_FLAME_PIXELS
            .min(base.data.len())
            .min(title.pixels.len());
        title.pixels[..n].copy_from_slice(&base.data[..n]);

        let mut src_offset = 0i32;
        let mut dst_offset = if side == 0 { 1152 } else { 1176 };

        for y in 1..FLAME_HEIGHT - 1 {
            let offset = (flame_line_offset[y as usize] * (FLAME_HEIGHT - y)) / FLAME_HEIGHT;
            if side == 0 {
                let mut step = offset + 22;
                if step < 0 {
                    step = 0;
                }
                src_offset += step;
                for _x in step..FLAME_WIDTH {
                    dst_offset = Self::blend_pixel(
                        title,
                        src_offset,
                        dst_offset,
                        flame_gradient,
                        flame_buffer3,
                    );
                    src_offset += 1;
                }
                dst_offset += step;
            } else {
                let step = 103 - offset;
                dst_offset += offset;
                for _x in 0..step {
                    dst_offset = Self::blend_pixel(
                        title,
                        src_offset,
                        dst_offset,
                        flame_gradient,
                        flame_buffer3,
                    );
                    src_offset += 1;
                }
                src_offset += FLAME_WIDTH - step;
                dst_offset += FLAME_WIDTH - step - offset;
            }
        }
    }

    fn do_blend(&mut self, cycle: i32, target: &[i32]) {
        for (slot, (&g0, &t)) in self
            .flame_gradient
            .iter_mut()
            .zip(self.flame_gradient0.iter().zip(target.iter()))
            .take(256)
        {
            *slot = if cycle > 768 {
                Self::merge(g0, t, 1024 - cycle)
            } else if cycle > 256 {
                t
            } else {
                Self::merge(t, g0, 256 - cycle)
            };
        }
    }

    fn merge(src: i32, dst: i32, alpha: i32) -> i32 {
        let inv_alpha = 256 - alpha;
        ((((src & 0xff00ff)
            .wrapping_mul(inv_alpha)
            .wrapping_add((dst & 0xff00ff).wrapping_mul(alpha)))
            & 0xff00_ff00u32 as i32)
            + (((src & 0xff00).wrapping_mul(inv_alpha) + (dst & 0xff00).wrapping_mul(alpha))
                & 0xff0000))
            >> 8
    }

    fn blend_pixel(
        title: &mut PixMap,
        src_offset: i32,
        dst_offset: i32,
        flame_gradient: &[i32],
        flame_buffer3: &[i32],
    ) -> i32 {
        let src = src_offset as usize;
        let dst = dst_offset as usize;
        if src >= flame_buffer3.len() || dst >= title.pixels.len() {
            return dst_offset + 1;
        }
        let mut value = flame_buffer3[src];
        if value == 0 {
            return dst_offset + 1;
        }
        let alpha = value;
        let inv_alpha = 256 - value;
        value = flame_gradient.get(value as usize).copied().unwrap_or(0);
        let background = title.pixels[dst];
        title.pixels[dst] = ((((value & 0xff00ff)
            .wrapping_mul(alpha)
            .wrapping_add((background & 0xff00ff).wrapping_mul(inv_alpha)))
            & 0xff00_ff00u32 as i32)
            + (((value & 0xff00).wrapping_mul(alpha)
                + (background & 0xff00).wrapping_mul(inv_alpha))
                & 0xff0000))
            >> 8;
        dst_offset + 1
    }
}

fn build_gradient(steps: &[(i32, i32)]) -> Vec<i32> {
    let mut gradient = vec![0i32; 256];
    for (index, slot) in gradient.iter_mut().enumerate().take(64) {
        *slot = index as i32 * steps[0].0;
    }
    for index in 0..64 {
        gradient[index + 64] = index as i32 * steps[1].0 + steps[1].1;
    }
    for index in 0..64 {
        gradient[index + 128] = index as i32 * steps[2].0 + steps[2].1;
    }
    for index in 0..64 {
        gradient[index + 192] = steps[3].1;
    }
    gradient
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started_flames() -> (TitleFlames, PixMap, PixMap) {
        let mut left = PixMap::new(FLAME_WIDTH, 265);
        let mut right = PixMap::new(FLAME_WIDTH, 265);
        left.pixels.fill(0x332211);
        right.pixels.fill(0x112233);
        let mut flames = TitleFlames::new(Vec::new());
        flames.setup_fire(&left, &right);
        flames.start();
        (flames, left, right)
    }

    #[test]
    fn flame_clock_advances_at_java_37_ms_independent_of_paint_cadence() {
        let (mut flames, mut left, mut right) = started_flames();
        let start = Instant::now();

        flames.render_flames_at(&mut left, &mut right, 0, start);
        assert_eq!(
            flames.cycle, 1,
            "the first visible flame frame renders immediately"
        );

        flames.render_flames_at(&mut left, &mut right, 1, start + Duration::from_millis(36));
        assert_eq!(flames.cycle, 1, "36 ms is shorter than one flame frame");

        flames.render_flames_at(&mut left, &mut right, 2, start + Duration::from_millis(37));
        assert_eq!(flames.cycle, 2, "production 289 advances at 37 ms");

        flames.render_flames_at(&mut left, &mut right, 3, start + Duration::from_millis(111));
        assert_eq!(
            flames.cycle, 4,
            "a sparse paint catches up two more 37 ms flame frames"
        );
    }

    #[test]
    fn flame_clock_drops_catch_up_older_than_one_second() {
        let (mut flames, mut left, mut right) = started_flames();
        let start = Instant::now();
        flames.render_flames_at(&mut left, &mut right, 0, start);

        flames.render_flames_at(
            &mut left,
            &mut right,
            1,
            start + Duration::from_secs(5 * 60),
        );

        assert_eq!(
            flames.cycle,
            1 + (MAX_FLAME_CATCH_UP.as_millis() / FLAME_FRAME_TIME.as_millis()) as i32,
            "missed flame intervals are dropped instead of replaying minutes of work"
        );
    }
}
