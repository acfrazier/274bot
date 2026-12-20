use super::super::pix2d::Pix2D;
use super::super::pix8::Pix8;
use super::tables::Pix3D;
use super::types::{ModelScratch, Pix3DDraw};
use crate::io::JagFile;
use std::sync::Mutex;

impl Pix3DDraw {
    /// Heap capacities retained by the CPU rasterizer, excluding a temporarily
    /// lent scene capture (the capture owner is counted separately).
    pub(crate) fn retained_storage_bytes(&self) -> usize {
        self.texture_storage_bytes()
            + self.active_texels_storage_bytes()
            + self.palette_storage_bytes()
            + self.pool_storage_bytes()
            + self.picked_storage_bytes()
            + self.model_scratch.retained_storage_bytes()
    }

    fn texture_storage_bytes(&self) -> usize {
        use crate::render::budget::vec_capacity_bytes as bytes;
        bytes(&self.scanline)
            + bytes(&self.textures)
            + self
                .textures
                .iter()
                .flatten()
                .map(|pix| bytes(&pix.data) + bytes(&pix.bpal))
                .sum::<usize>()
    }

    fn active_texels_storage_bytes(&self) -> usize {
        use crate::render::budget::vec_capacity_bytes as bytes;
        bytes(&self.active_texels)
            + self
                .active_texels
                .iter()
                .flatten()
                .map(bytes)
                .sum::<usize>()
    }

    fn palette_storage_bytes(&self) -> usize {
        use crate::render::budget::vec_capacity_bytes as bytes;
        bytes(&self.tex_pal) + self.tex_pal.iter().flatten().map(bytes).sum::<usize>()
    }

    fn pool_storage_bytes(&self) -> usize {
        use crate::render::budget::vec_capacity_bytes as bytes;
        self.texel_pool.as_ref().map_or(0, |pool| {
            bytes(pool) + pool.iter().map(bytes).sum::<usize>()
        })
    }

    fn picked_storage_bytes(&self) -> usize {
        crate::render::budget::vec_capacity_bytes(&self.picked_entity_typecode)
    }
}

impl ModelScratch {
    fn retained_storage_bytes(&self) -> usize {
        use crate::render::budget::vec_capacity_bytes as bytes;
        bytes(&self.vertex_screen_x)
            + bytes(&self.vertex_screen_y)
            + bytes(&self.vertex_screen_z)
            + bytes(&self.vertex_view_space_x)
            + bytes(&self.vertex_view_space_y)
            + bytes(&self.vertex_view_space_z)
            + bytes(&self.face_near_clipped)
            + bytes(&self.face_clipped_x)
            + bytes(&self.tmp_depth_face_count)
            + bytes(&self.tmp_depth_faces)
            + bytes(&self.tmp_priority_face_count)
            + bytes(&self.tmp_priority_faces)
            + bytes(&self.tmp_priority10_face_depth)
            + bytes(&self.tmp_priority11_face_depth)
            + bytes(&self.tmp_priority_depth_sum)
            + bytes(&self.clipped_x)
            + bytes(&self.clipped_y)
            + bytes(&self.clipped_colour)
    }
}

impl Pix3DDraw {
    pub fn set_render_clipping(&mut self, surface: &Pix2D) {
        self.set_clipping(surface.width, surface.height);
    }

    /// TS `setClipping(width, height)`: rebuild the row-offset `scanline`
    /// and the screen origin for a new 3D target size.
    pub fn set_clipping(&mut self, width: i32, height: i32) {
        self.scanline = (0..height).map(|y| width * y).collect();
        self.origin_x = width / 2;
        self.origin_y = height / 2;
    }

    /// TS `initPool(size)`: reserve `size` texel-pool slots whose 16384/65536
    /// backing rows materialize lazily on first CPU `get_texels` pop. GPU
    /// renderers never call `get_texels`, saving 5.24 MiB/bot RSS.
    pub fn init_pool(&mut self, size: i32) {
        if self.texel_pool.is_some() {
            return;
        }
        self.pool_size = size;
        self.texel_pool = Some(vec![Vec::new(); size as usize]);
        self.active_texels.fill(None);
    }

    /// Re-size the texel pool when the renderer adopts a mode selected for
    /// login. `init_pool` is one-shot by design, so this needs a fresh pool:
    /// the high-mem raster writes four 16384-texel blocks (65536 total) and a
    /// low-mem-sized row crashes with `index 16384` on the second block.
    pub fn reset_pool(&mut self, size: i32) {
        self.texel_pool = None;
        self.pool_size = 0;
        self.active_texels.fill(None);
        self.init_pool(size);
    }

    /// TS `unpackTextures`: depack textures 0..49 from the `textures` jag.
    /// In lowMem, 128×128 textures are halved first; otherwise they are
    /// trimmed back to their original size. Failed depacks are skipped.
    pub fn unpack_textures(&mut self, textures: &JagFile) {
        self.num_textures = 0;
        for id in 0..50 {
            if let Some(mut texture) = Pix8::depack(textures, &id.to_string(), 0) {
                if self.low_mem && texture.owi == 128 {
                    texture.halve_size();
                } else {
                    texture.trim();
                }
                self.textures[id] = Some(texture);
                self.num_textures += 1;
            }
        }
    }

    /// The texture-palette half of TS `initColourTable` (the colour table
    /// itself is the process-wide `Pix3D::init_colour_table`): gamma-correct
    /// every texture's `bpal` into `tex_pal` at the same `brightness`, then
    /// return every texture to the pool. The TS brightness jitter is dropped,
    /// matching `Pix3D`.
    pub fn init_texture_palettes(&mut self, brightness: f64) {
        for id in 0..50 {
            let Some(texture) = &self.textures[id] else {
                continue;
            };
            let mut pal = vec![0i32; texture.bpal.len()];
            for (slot, &c) in pal.iter_mut().zip(texture.bpal.iter()) {
                *slot = Pix3D::gamma_correct(c, brightness);
            }
            self.tex_pal[id] = Some(pal);
        }
        for id in 0..50 {
            self.push_texture(id);
        }
    }

    /// TS `getTextureAverage`: average of the gamma-corrected palette
    /// entries, re-gamma'd at 1.4, cached in `tex_average`. 0 for textures
    /// without a palette (and for missing ids, where TS returns undefined).
    pub fn get_texture_average(&mut self, id: i32) -> i32 {
        if id < 0 || id as usize >= self.tex_average.len() {
            return 0;
        }
        let id = id as usize;
        if self.tex_average[id] != 0 {
            return self.tex_average[id];
        }
        let Some(palette) = self.tex_pal[id].as_ref() else {
            return 0;
        };
        let rgb = Pix3D::average_texture_palette(palette.iter().copied(), palette.len());
        self.tex_average[id] = rgb;
        rgb
    }

    /// Force-compute every `getTextureAverage` into `tex_average`, for the
    /// sim's scene build (`finish_build` reads the overlay through the
    /// `Client` mirror the renderer copies to).
    pub fn refresh_texture_averages(&mut self) {
        for id in 0..50 {
            self.get_texture_average(id);
        }
    }

    /// Process-wide texture averages for `finish_build`, keyed by cache
    /// dir + lowmem (halving 128×128 textures changes the average).
    /// Unheaded slots never run `prepare_game`; they still need this
    /// before the first `map_build` or textured overlay rgb is 0.
    pub fn cached_averages(cache_dir: &str, low_mem: bool) -> [i32; 50] {
        type AvgCell = Mutex<Option<(String, bool, [i32; 50])>>;
        static CELL: AvgCell = Mutex::new(None);
        let mut guard = CELL.lock().expect("texture average cache lock poisoned");
        if let Some((dir, mem, avg)) = &*guard {
            if dir == cache_dir && *mem == low_mem {
                return *avg;
            }
        }
        let mut pix = Pix3DDraw {
            low_mem,
            ..Default::default()
        };
        if let Ok(bytes) = std::fs::read(format!("{cache_dir}/textures")) {
            pix.unpack_textures(&JagFile::new(bytes));
            pix.init_texture_palettes(0.8);
            pix.refresh_texture_averages();
        }
        let avg = pix.tex_average;
        *guard = Some((cache_dir.to_string(), low_mem, avg));
        avg
    }

    /// TS `pushTexture`: return `id`'s active texel row to the pool.
    pub fn push_texture(&mut self, id: i32) {
        if id < 0 || id as usize >= self.active_texels.len() {
            return;
        }
        let id = id as usize;
        if let Some(pool) = self.texel_pool.as_mut() {
            if let Some(row) = self.active_texels[id].take() {
                // TS writes `texelPool[poolSize++]` and ignores an out-of-bounds
                // write while still bumping `poolSize`; guard the slot the same
                // way (the invariant keeps poolSize within the pool anyway).
                if let Some(slot) = pool.get_mut(self.pool_size as usize) {
                    *slot = row;
                }
                self.pool_size += 1;
            }
        }
    }

    /// Record that a submitted GPU mesh references this texture. The CPU
    /// path gets the same stamp from `get_texels`; this does not allocate or
    /// materialize a CPU texel row the GPU will never sample.
    pub(crate) fn note_texture_used(&mut self, id: usize) {
        if id >= self.tex_cycle.len() {
            return;
        }
        self.tex_cycle[id] = self.cycle;
        self.cycle += 1;
    }

    pub(super) fn get_texels(&mut self, id: usize) -> Option<Vec<i32>> {
        if id >= 50 {
            return None;
        }
        self.note_texture_used(id);
        if self.active_texels[id].is_some() {
            self.opaque = !self.tex_trans[id];
            return self.active_texels[id].take();
        }
        let mut texels = self.take_texel_row()?;
        let (Some(texture), Some(palette)) =
            (self.textures[id].as_ref(), self.tex_pal[id].as_ref())
        else {
            self.active_texels[id] = Some(texels);
            return None;
        };
        if self.low_mem {
            Self::fill_low_mem_texels(id, texture, palette, &mut texels, &mut self.tex_trans);
        } else {
            Self::fill_high_mem_texels(id, texture, palette, &mut texels, &mut self.tex_trans);
        }
        self.opaque = !self.tex_trans[id];
        Some(texels)
    }

    fn take_texel_row(&mut self) -> Option<Vec<i32>> {
        if self.pool_size > 0 {
            if let Some(pool) = self.texel_pool.as_mut() {
                self.pool_size -= 1;
                let mut row = std::mem::take(&mut pool[self.pool_size as usize]);
                let row_len = if self.low_mem { 16384 } else { 65536 };
                if row.len() != row_len {
                    row.resize(row_len, 0);
                }
                return Some(row);
            }
        }
        self.evict_texel_row()
    }

    fn evict_texel_row(&mut self) -> Option<Vec<i32>> {
        let mut oldest = 0;
        let mut selected = -1;
        for t in 0..self.num_textures {
            if self.active_texels[t as usize].is_some()
                && (self.tex_cycle[t as usize] < oldest || selected == -1)
            {
                oldest = self.tex_cycle[t as usize];
                selected = t;
            }
        }
        if selected != -1 {
            return self.active_texels[selected as usize].take();
        }
        None
    }

    fn fill_low_mem_texels(
        id: usize,
        texture: &Pix8,
        palette: &[i32],
        texels: &mut [i32],
        tex_trans: &mut [bool; 50],
    ) {
        tex_trans[id] = false;
        for i in 0..4096 {
            let data = texture.data.get(i).copied().unwrap_or(0);
            let rgb = Self::palette_lookup(palette, data) & 0xf8f8ff;
            texels[i] = rgb;
            if rgb == 0 {
                tex_trans[id] = true;
            }
            texels[i + 4096] = (rgb - (rgb >> 3)) & 0xf8f8ff;
            texels[i + 8192] = (rgb - (rgb >> 2)) & 0xf8f8ff;
            texels[i + 12288] = (rgb - (rgb >> 2) - (rgb >> 3)) & 0xf8f8ff;
        }
    }

    fn fill_high_mem_texels(
        id: usize,
        texture: &Pix8,
        palette: &[i32],
        texels: &mut [i32],
        tex_trans: &mut [bool; 50],
    ) {
        Self::fill_high_mem_base(texture, palette, texels);
        tex_trans[id] = false;
        for i in 0..16384 {
            texels[i] &= 0xf8f8ff;
            let rgb = texels[i];
            if rgb == 0 {
                tex_trans[id] = true;
            }
            texels[i + 16384] = (rgb - (rgb >> 3)) & 0xf8f8ff;
            texels[i + 32768] = (rgb - (rgb >> 2)) & 0xf8f8ff;
            texels[i + 49152] = (rgb - (rgb >> 2) - (rgb >> 3)) & 0xf8f8ff;
        }
    }

    fn fill_high_mem_base(texture: &Pix8, palette: &[i32], texels: &mut [i32]) {
        if texture.wi == 64 {
            for y in 0..128 {
                for x in 0..128 {
                    let data = texture
                        .data
                        .get((x >> 1) + ((y >> 1) << 6))
                        .copied()
                        .unwrap_or(0);
                    texels[x + (y << 7)] = Self::palette_lookup(palette, data);
                }
            }
        } else {
            for (i, slot) in texels.iter_mut().enumerate().take(16384) {
                let data = texture.data.get(i).copied().unwrap_or(0);
                *slot = Self::palette_lookup(palette, data);
            }
        }
    }

    /// Palette lookup following TS typed-array semantics: an index outside
    /// the palette (negative `i8`, or past the end) is `undefined` → 0.
    pub(super) fn palette_lookup(palette: &[i32], data: i8) -> i32 {
        let idx = data as i32;
        if idx < 0 {
            0
        } else {
            palette.get(idx as usize).copied().unwrap_or(0)
        }
    }

    pub(super) fn span_in_bounds(surface: &Pix2D, off: i32, count: i32) -> bool {
        off >= 0
            && count >= 0
            && (off as usize)
                .checked_add(count as usize)
                .is_some_and(|end| end <= surface.pixels.len())
    }

    /// TS typed-array pixel read: an out-of-bounds offset (including a
    /// negative `off`) is `undefined` → 0, a silent no-op.
    #[inline]
    pub(super) fn pixel(surface: &Pix2D, off: i32) -> i32 {
        surface.pixels.get(off as usize).copied().unwrap_or(0)
    }

    /// TS typed-array pixel write: an out-of-bounds offset (including a
    /// negative `off`) is silently ignored, exactly like `dst[off] = rgb`.
    #[inline]
    pub(super) fn put_pixel(surface: &mut Pix2D, off: i32, rgb: i32) {
        if let Some(p) = surface.pixels.get_mut(off as usize) {
            *p = rgb;
            // GPU overlay coverage: TYPE_MODEL rasters through Pix3D, not
            // Pix2D fill/plot. Unmarked pixels are a 3D hole in the scene
            // window (the mysterious-cube random event).
            surface.mark_pixel(off);
        }
    }
}
