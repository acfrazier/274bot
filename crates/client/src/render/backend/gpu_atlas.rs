//! The process-wide GPU assets (the "upload once" half of the GPU-chrome
//! campaign): the model-texture array the scene shader samples, and the
//! chrome sprite/font atlases the quad path draws from. All uploads happen
//! through the shared queue on first use; the only data movement is the
//! initial upload, never per frame.
//!
//! The model atlas is a `texture_2d_array` with one 128×128 layer per
//! texture id (50 layers — the client has at most 50 textures); the shader
//! samples layer `id` directly, clamped to the layer count, with no cell
//! maths. Texels are baked from the renderer's gamma-corrected texture
//! palette (`tex_pal`, brightness 0.8), 64×64 textures upscaled 2×2 exactly
//! like the CPU's high-mem `getTexels`. Alpha is set where the palette
//! entry is non-zero, matching the CPU's transparent-texel skip (palette
//! index 0).
//!
//! The chrome sprite atlas is a stack of shelf-packed `GpuAtlas` layers
//! (`LayerAtlas`). Each layer grows by doubling its height up to the
//! device's `max_texture_dimension_2d`; once every layer is at the cap a
//! new layer is appended (up to `MAX_SPRITE_LAYERS`), so the atlas can
//! never ask the device for an over-limit texture. The font atlas is a
//! single capped layer (glyphs are small). A sprite/glyph/map is uploaded
//! once per process, keyed by its data pointer — the caches below. The
//! caches are bounded LRUs: when a cache is full, the least-recently-used
//! region is evicted and returned to a free list for exact-size reuse, so
//! reallocated sources (a re-created `PixMap`, a dropped sprite, a new
//! renderer's fonts) stop growing the atlas. Reuse is gated by a frame
//! epoch: a region evicted during a frame is only reused from the next
//! frame on, so no recorded quad can sample an overwritten region.

#[cfg(feature = "render-test-hooks")]
mod layout;
mod model;
mod shelf;
#[cfg(test)]
mod tests;

#[cfg(feature = "render-test-hooks")]
pub use layout::RenderTestAtlasLayout;
pub use shelf::{GpuAtlas, LayerAtlas, Region, MAX_SPRITE_LAYERS};

use crate::graphics::{Pix3DDraw, Pix8};
use crate::render::budget::{BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource};
use model::MODEL_CELL;
#[cfg(test)]
use model::{downsample_rgba, rgba_mip_chain, MODEL_MIP_LEVELS};
use shelf::RegionCache;
use std::sync::Mutex;

const SPRITE_ATLAS: (u32, u32) = (1024, 1024);
const FONT_ATLAS: (u32, u32) = (512, 512);

const SPRITE_REGION_BOUND: usize = 4096;
const MAP_REGION_BOUND: usize = 128;
const GLYPH_REGION_BOUND: usize = 2048;
const STAGED_REGION_BOUND: usize = 16;

fn budget_error(budget: &ByteBudget) -> RenderLimit {
    RenderLimit::new(budget.resource(), usize::MAX, budget.maximum())
}

fn resource_overflow(resource: RenderResource, budget: Option<&ByteBudget>) -> RenderLimit {
    budget.map_or_else(|| RenderLimit::new(resource, usize::MAX, 0), budget_error)
}

fn rgba_texture_bytes(width: u32, height: u32, layers: u32, mip_levels: u32) -> Option<usize> {
    let mut width = width as usize;
    let mut height = height as usize;
    let layers = layers as usize;
    let mut total = 0usize;
    for _ in 0..mip_levels {
        total = total.checked_add(
            width
                .checked_mul(height)?
                .checked_mul(layers)?
                .checked_mul(4)?,
        )?;
        width = (width / 2).max(1);
        height = (height / 2).max(1);
    }
    Some(total)
}

struct ScratchBytes {
    bytes: Vec<u8>,
    _charge: Option<BudgetCharge>,
}

impl ScratchBytes {
    fn zeroed(len: usize, budget: Option<&ByteBudget>) -> Result<Self, RenderLimit> {
        let charge = budget.map(|budget| budget.reserve(len)).transpose()?;
        let mut bytes = Vec::new();
        if let Some(budget) = budget {
            bytes
                .try_reserve_exact(len)
                .map_err(|_| budget_error(budget))?;
        } else {
            bytes.reserve_exact(len);
        }
        bytes.resize(len, 0);
        Ok(Self {
            bytes,
            _charge: charge,
        })
    }
}

/// The shared, lazily-initialised GPU asset store (one per process). The
/// `GpuContext` owns the `Arc`; renderers clone it. `Mutex` because the
/// atlases grow on first use from any renderer's thread.
pub struct GpuAssets {
    _model_storage: crate::profiling::Allocation,
    _model_charge: Option<BudgetCharge>,
    context_cpu_budget: Option<ByteBudget>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    model_atlas: wgpu::Texture,
    /// The scene pipeline's bind group layout (texture + sampler).
    pub model_bind_group_layout: wgpu::BindGroupLayout,
    /// The scene pipeline's bind group, bound once per frame.
    pub model_bind_group: wgpu::BindGroup,
    model_regions: [bool; 50],
    sprite_atlas: LayerAtlas,
    font_atlas: GpuAtlas,
    font_free: Vec<(Region, u64)>,
    chrome_sampler: wgpu::Sampler,
    chrome_bind_group_layout: wgpu::BindGroupLayout,
    chrome_bind_group: wgpu::BindGroup,
    chrome_generations: (u64, u64),
    epoch: u64,
    sprite_regions: RegionCache<usize>,
    map_regions: RegionCache<usize>,
    glyph_regions: RegionCache<(usize, u32, u32)>,
    staged_regions: RegionCache<usize>,
}

impl GpuAssets {
    /// Build the asset store on the shared device/queue.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<GpuAssets, RenderLimit> {
        let context_cpu_budget = RenderBudget::current_resource(RenderResource::ContextCpu);
        let max = device.limits().max_texture_dimension_2d;
        let model = model::create_model_resources(device)?;
        let sprite_atlas = LayerAtlas::new(device, "r274 sprite atlas", SPRITE_ATLAS, max)?;
        let font_atlas = GpuAtlas::new(device, "r274 font atlas", FONT_ATLAS, max, 0)?;
        let chrome_sampler = create_chrome_sampler(device);
        let chrome_bind_group_layout = create_chrome_bind_group_layout(device);
        let chrome_bind_group = build_chrome_bind_group(
            device,
            &sprite_atlas,
            &font_atlas,
            &chrome_sampler,
            &chrome_bind_group_layout,
        );
        let mut assets = GpuAssets {
            _model_storage: model.storage,
            _model_charge: model.charge,
            context_cpu_budget,
            device: device.clone(),
            queue: queue.clone(),
            model_atlas: model.atlas,
            model_bind_group_layout: model.bind_group_layout,
            model_bind_group: model.bind_group,
            model_regions: [false; 50],
            sprite_atlas,
            font_atlas,
            font_free: Vec::new(),
            chrome_sampler,
            chrome_bind_group_layout,
            chrome_bind_group,
            chrome_generations: (0, 0),
            epoch: 0,
            sprite_regions: RegionCache::new(SPRITE_REGION_BOUND),
            map_regions: RegionCache::new(MAP_REGION_BOUND),
            glyph_regions: RegionCache::new(GLYPH_REGION_BOUND),
            staged_regions: RegionCache::new(STAGED_REGION_BOUND),
        };
        assets.refresh_chrome_bind_group();
        Ok(assets)
    }

    /// Independent capacity census for shared CPU metadata and logical GPU
    /// atlas storage. Budget counters are deliberately not used as the source.
    pub(crate) fn render_bytes(&self) -> (usize, usize) {
        let cpu = std::mem::size_of::<Self>()
            .saturating_add(
                self.font_free
                    .capacity()
                    .saturating_mul(std::mem::size_of::<(Region, u64)>()),
            )
            .saturating_add(self.sprite_atlas.retained_cpu_bytes())
            .saturating_add(self.sprite_regions.retained_bytes())
            .saturating_add(self.map_regions.retained_bytes())
            .saturating_add(self.glyph_regions.retained_bytes())
            .saturating_add(self.staged_regions.retained_bytes());
        let gpu = super::gpu::logical_texture_bytes(&self.model_atlas)
            .saturating_add(self.sprite_atlas.logical_gpu_bytes())
            .saturating_add(self.font_atlas.logical_gpu_bytes());
        (cpu, gpu)
    }

    /// Exact atlas dimensions, structural cache ceilings, and mip scratch
    /// maxima for the ignored full-content census. Does not create a device
    /// or traverse the process-owned assets.
    #[cfg(feature = "render-test-hooks")]
    pub fn render_test_content_layout() -> Option<RenderTestAtlasLayout> {
        layout::render_test_content_layout()
    }

    /// The chrome quad pipeline's bind group (sprite layers + font atlas +
    /// sampler), rebuilt when an atlas grows or a layer is appended.
    pub fn chrome_bind_group(&self) -> &wgpu::BindGroup {
        &self.chrome_bind_group
    }

    /// The chrome bind group layout (the quad pipeline references it).
    pub fn chrome_bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.chrome_bind_group_layout
    }

    /// The current frame epoch (a renderer's `frame_begin` bumps it before
    /// recording, so evictions tag regions and reuse waits for the next
    /// frame).
    pub fn bump_epoch(&mut self) -> u64 {
        self.epoch += 1;
        self.epoch
    }

    /// The current epoch (the renderer passes it into uploads).
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    fn rebuild_chrome_bind_group(&mut self) {
        self.chrome_bind_group = build_chrome_bind_group(
            &self.device,
            &self.sprite_atlas,
            &self.font_atlas,
            &self.chrome_sampler,
            &self.chrome_bind_group_layout,
        );
        self.chrome_generations = (self.sprite_atlas.generation(), self.font_atlas.generation());
    }

    fn refresh_chrome_bind_group(&mut self) {
        if (self.sprite_atlas.generation(), self.font_atlas.generation()) != self.chrome_generations
        {
            self.rebuild_chrome_bind_group();
        }
    }

    fn rgba_len(&self, width: u32, height: u32) -> Result<(usize, usize), RenderLimit> {
        let pixels = (width as usize).checked_mul(height as usize);
        let bytes = pixels.and_then(|pixels| pixels.checked_mul(4));
        match (pixels, bytes, self.context_cpu_budget.as_ref()) {
            (Some(pixels), Some(bytes), _) => Ok((pixels, bytes)),
            (_, _, Some(budget)) => Err(budget_error(budget)),
            _ => {
                let pixels = (width * height) as usize;
                Ok((pixels, (width * height * 4) as usize))
            }
        }
    }

    fn rgba_scratch(&self, bytes: usize) -> Result<ScratchBytes, RenderLimit> {
        ScratchBytes::zeroed(bytes, self.context_cpu_budget.as_ref())
    }

    /// The sprite-atlas region for a `Pix8` sprite, uploading it (palette →
    /// RGBA, index 0 transparent) on first use.
    pub fn sprite_region_pix8(
        &mut self,
        sprite: &Pix8,
        epoch: u64,
    ) -> Result<Option<Region>, RenderLimit> {
        let key = sprite.data.as_ptr() as usize;
        if let Some(region) = self.sprite_regions.get(key, epoch) {
            return Ok(Some(region));
        }
        let (w, h) = (sprite.wi as u32, sprite.hi as u32);
        let (pixel_count, rgba_len) = self.rgba_len(w, h)?;
        let mut rgba = self.rgba_scratch(rgba_len)?;
        for i in 0..pixel_count {
            let index = sprite.data.get(i).copied().unwrap_or(0);
            let offset = i * 4;
            if index == 0 {
                rgba.bytes[offset..offset + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else {
                let rgb = sprite.bpal.get(index as u8 as usize).copied().unwrap_or(0);
                rgba.bytes[offset..offset + 4].copy_from_slice(&[
                    ((rgb >> 16) & 0xff) as u8,
                    ((rgb >> 8) & 0xff) as u8,
                    (rgb & 0xff) as u8,
                    255,
                ]);
            }
        }
        self.upload_sprite(key, w, h, &rgba.bytes, epoch)
    }

    /// The sprite layer count (tests).
    pub fn sprite_layer_count(&self) -> usize {
        self.sprite_atlas.layer_count()
    }

    fn upload_sprite(
        &mut self,
        key: usize,
        w: u32,
        h: u32,
        rgba: &[u8],
        epoch: u64,
    ) -> Result<Option<Region>, RenderLimit> {
        let Some(region) = self
            .sprite_atlas
            .alloc(&self.device, &self.queue, w, h, epoch)?
        else {
            return Ok(None);
        };
        self.write_atlas(self.sprite_atlas.layer_texture(region.layer), region, rgba);
        self.refresh_chrome_bind_group();
        if let Some((freed, _)) = self.sprite_regions.insert(key, region, epoch) {
            self.sprite_atlas.free_region(freed, epoch);
        }
        Ok(Some(region))
    }

    fn write_atlas(&self, texture: &wgpu::Texture, region: Region, rgba: &[u8]) {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: region.x,
                    y: region.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(region.w * 4),
                rows_per_image: Some(region.h),
            },
            wgpu::Extent3d {
                width: region.w,
                height: region.h,
                depth_or_array_layers: 1,
            },
        );
    }

    fn refresh_model_texture(&mut self, pix: &Pix3DDraw, id: usize) -> Result<bool, RenderLimit> {
        if id >= self.model_regions.len() {
            return Ok(false);
        }
        let (Some(texture), Some(palette)) = (&pix.textures[id], &pix.tex_pal[id]) else {
            if crate::render_debug_enabled() {
                eprintln!(
                    "[gpu-atlas] texture {id} skipped (texture={} palette={})",
                    pix.textures[id].is_some(),
                    pix.tex_pal[id].is_some()
                );
            }
            return Ok(false);
        };
        let rgba_len = rgba_texture_bytes(MODEL_CELL, MODEL_CELL, 1, 1).ok_or_else(|| {
            resource_overflow(RenderResource::ContextCpu, self.context_cpu_budget.as_ref())
        })?;
        let mut rgba = self.rgba_scratch(rgba_len)?;
        model::rasterize_model_texture(texture, palette, &mut rgba.bytes);
        model::write_model_mips(
            &self.queue,
            &self.model_atlas,
            id as u32,
            &rgba.bytes,
            self.context_cpu_budget.as_ref(),
        )?;
        self.model_regions[id] = true;
        if crate::render_debug_enabled() {
            let opaque = rgba
                .bytes
                .iter()
                .skip(3)
                .step_by(4)
                .filter(|&&a| a != 0)
                .count();
            eprintln!(
                "[gpu-atlas] texture {id} uploaded wi={} hi={} opaque={}/{}",
                texture.wi,
                texture.hi,
                opaque,
                MODEL_CELL * MODEL_CELL
            );
        }
        Ok(true)
    }

    /// Upload any static model textures not yet in the array (once per
    /// process, keyed by texture id). Animated layers 17 and 24 are staged
    /// separately for every scene so one slot cannot leave its phase behind
    /// for another slot. A renderer without the `textures` jag (or a failed
    /// depack) leaves its id unset; the scene mesh then samples nothing for
    /// those faces.
    pub fn ensure_model_textures(&mut self, pix: &Pix3DDraw) -> Result<(), RenderLimit> {
        for id in 0..50 {
            if matches!(id, 17 | 24) {
                continue;
            }
            if !self.model_regions[id] {
                self.refresh_model_texture(pix, id)?;
            }
        }
        Ok(())
    }

    /// Force each sampled Java-animated layer to the calling slot's current
    /// Pix8 phase. The caller serializes these writes through its scene
    /// submission so another slot cannot replace them before sampling.
    pub(crate) fn stage_animated_model_textures(
        &mut self,
        pix: &Pix3DDraw,
        sampled: &[bool; 50],
    ) -> Result<(), RenderLimit> {
        for id in [17, 24] {
            if sampled[id] {
                self.refresh_model_texture(pix, id)?;
            }
        }
        Ok(())
    }
}

fn create_chrome_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("r274 chrome sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    })
}

fn chrome_texture_layout_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn create_chrome_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let mut entries: Vec<wgpu::BindGroupLayoutEntry> = (0..=MAX_SPRITE_LAYERS as u32)
        .map(chrome_texture_layout_entry)
        .collect();
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: MAX_SPRITE_LAYERS as u32 + 1,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    });
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("r274 chrome atlas layout"),
        entries: &entries,
    })
}

fn build_chrome_bind_group(
    device: &wgpu::Device,
    sprite_atlas: &LayerAtlas,
    font_atlas: &GpuAtlas,
    chrome_sampler: &wgpu::Sampler,
    layout: &wgpu::BindGroupLayout,
) -> wgpu::BindGroup {
    let views = sprite_atlas.views_padded();
    let mut entries: Vec<wgpu::BindGroupEntry> = views
        .iter()
        .enumerate()
        .map(|(i, view)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: wgpu::BindingResource::TextureView(view),
        })
        .collect();
    entries.push(wgpu::BindGroupEntry {
        binding: MAX_SPRITE_LAYERS as u32,
        resource: wgpu::BindingResource::TextureView(font_atlas.view()),
    });
    entries.push(wgpu::BindGroupEntry {
        binding: MAX_SPRITE_LAYERS as u32 + 1,
        resource: wgpu::BindingResource::Sampler(chrome_sampler),
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("r274 chrome atlas group"),
        layout,
        entries: &entries,
    })
}

/// The assets behind the shared `GpuContext` (a `Mutex` so any renderer
/// thread can grow them on first use).
pub type SharedAssets = Mutex<GpuAssets>;
