use super::model::{MODEL_CELL, MODEL_LAYERS, MODEL_MIP_LEVELS};
use super::shelf::{CachedRegion, FreeRegion, GpuAtlas, LruNode, Region, MAX_SPRITE_LAYERS};
use super::{
    rgba_texture_bytes, GpuAssets, FONT_ATLAS, GLYPH_REGION_BOUND, MAP_REGION_BOUND, SPRITE_ATLAS,
    SPRITE_REGION_BOUND, STAGED_REGION_BOUND,
};

/// Source-defined GPU atlas limits and element layouts for the ignored
/// full-content census.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTestAtlasLayout {
    pub max_texture_dimension_2d: u32,
    pub max_storage_buffer_binding_size: u64,
    pub sprite_layer_count: usize,
    pub model_gpu_bytes: usize,
    pub sprite_layer_gpu_bytes: usize,
    pub font_gpu_bytes: usize,
    pub sprite_old_layer_gpu_bytes: usize,
    pub font_old_texture_gpu_bytes: usize,
    pub context_gpu_replacement_peak_bytes: usize,
    pub model_mip_peak_scratch_bytes: usize,
    pub gpu_assets_bytes: usize,
    pub gpu_atlas_bytes: usize,
    pub free_region_bytes: usize,
    pub sprite_free_region_capacity: usize,
    pub font_free_region_capacity: usize,
    pub sprite_atlas_cpu_bytes: usize,
    pub font_free_bytes: usize,
    pub region_cache_bytes: usize,
    pub sprite_region_bound: usize,
    pub map_region_bound: usize,
    pub glyph_region_bound: usize,
    pub staged_region_bound: usize,
}

struct GpuLayoutBytes {
    model_gpu_bytes: usize,
    sprite_layer_gpu_bytes: usize,
    font_gpu_bytes: usize,
    sprite_old_layer_gpu_bytes: usize,
    font_old_texture_gpu_bytes: usize,
    context_gpu_replacement_peak_bytes: usize,
}

struct CpuLayoutBytes {
    sprite_free_region_capacity: usize,
    font_free_region_capacity: usize,
    sprite_atlas_cpu_bytes: usize,
    font_free_bytes: usize,
    region_cache_bytes: usize,
}

fn prior_growth_height(initial: u32, max: u32) -> u32 {
    if initial >= max {
        return 0;
    }
    let mut height = initial;
    loop {
        let next = height.saturating_mul(2).min(max);
        if next == height {
            return 0;
        }
        if next == max {
            return height;
        }
        height = next;
    }
}

fn model_mip_peak_scratch_bytes() -> Option<usize> {
    const COPY_ALIGNMENT: u32 = 256;
    let lod0_bytes = rgba_texture_bytes(MODEL_CELL, MODEL_CELL, 1, 1)?;
    let mut previous_bytes = 0usize;
    let mut width = MODEL_CELL;
    let mut peak = 0usize;
    loop {
        let row_bytes = width.checked_mul(4)?;
        let padded_row_bytes = row_bytes.div_ceil(COPY_ALIGNMENT) * COPY_ALIGNMENT;
        let padded_bytes = if padded_row_bytes == row_bytes {
            0
        } else {
            (padded_row_bytes as usize).checked_mul(width as usize)?
        };
        let next_bytes = if width > 1 {
            let next_width = (width / 2) as usize;
            next_width.checked_mul(next_width)?.checked_mul(4)?
        } else {
            0
        };
        peak = peak.max(
            lod0_bytes
                .checked_add(previous_bytes)?
                .checked_add(padded_bytes)?
                .checked_add(next_bytes)?,
        );
        if width == 1 {
            break;
        }
        previous_bytes = next_bytes;
        width /= 2;
    }
    Some(peak)
}

fn region_cache_capacity_bytes<K>(bound: usize) -> Option<usize> {
    let buckets = bound
        .checked_mul(8)?
        .div_ceil(7)
        .max(4)
        .checked_next_power_of_two()?;
    let table = buckets
        .checked_mul(std::mem::size_of::<(K, CachedRegion)>())?
        .checked_add(buckets)?
        .checked_add(16)?;
    let slot_capacity = bound.checked_next_power_of_two()?;
    let slots = slot_capacity.checked_mul(std::mem::size_of::<Option<LruNode<K>>>())?;
    let free = slot_capacity.checked_mul(std::mem::size_of::<usize>())?;
    table.checked_add(slots)?.checked_add(free)
}

fn compute_gpu_layout(max_dim: u32) -> Option<GpuLayoutBytes> {
    let sprite_layer_gpu_bytes = rgba_texture_bytes(SPRITE_ATLAS.0, max_dim, 1, 1)?;
    let font_gpu_bytes = rgba_texture_bytes(FONT_ATLAS.0, max_dim, 1, 1)?;
    let model_gpu_bytes =
        rgba_texture_bytes(MODEL_CELL, MODEL_CELL, MODEL_LAYERS, MODEL_MIP_LEVELS)?;
    let sprite_old_layer_gpu_bytes = rgba_texture_bytes(
        SPRITE_ATLAS.0,
        prior_growth_height(SPRITE_ATLAS.1, max_dim),
        1,
        1,
    )?;
    let font_old_texture_gpu_bytes = rgba_texture_bytes(
        FONT_ATLAS.0,
        prior_growth_height(FONT_ATLAS.1, max_dim),
        1,
        1,
    )?;
    let sprite_final_bytes = sprite_layer_gpu_bytes.checked_mul(MAX_SPRITE_LAYERS)?;
    let sprite_peak = sprite_final_bytes
        .checked_add(sprite_old_layer_gpu_bytes)?
        .checked_add(font_gpu_bytes)?;
    let font_peak =
        sprite_final_bytes.checked_add(font_gpu_bytes.checked_add(font_old_texture_gpu_bytes)?)?;
    let context_gpu_replacement_peak_bytes =
        model_gpu_bytes.checked_add(sprite_peak.max(font_peak))?;
    Some(GpuLayoutBytes {
        model_gpu_bytes,
        sprite_layer_gpu_bytes,
        font_gpu_bytes,
        sprite_old_layer_gpu_bytes,
        font_old_texture_gpu_bytes,
        context_gpu_replacement_peak_bytes,
    })
}

fn compute_cpu_layout(max_dim: u32) -> Option<CpuLayoutBytes> {
    let sprite_free_region_capacity = (SPRITE_ATLAS.0 as usize)
        .checked_mul(max_dim as usize)?
        .checked_mul(MAX_SPRITE_LAYERS)?;
    let font_free_region_capacity = (FONT_ATLAS.0 as usize).checked_mul(max_dim as usize)?;
    let sprite_atlas_cpu_bytes = MAX_SPRITE_LAYERS
        .checked_mul(std::mem::size_of::<GpuAtlas>())?
        .checked_add(sprite_free_region_capacity.checked_mul(std::mem::size_of::<FreeRegion>())?)?;
    let font_free_bytes =
        font_free_region_capacity.checked_mul(std::mem::size_of::<(Region, u64)>())?;
    let region_cache_bytes = region_cache_capacity_bytes::<usize>(SPRITE_REGION_BOUND)?
        .checked_add(region_cache_capacity_bytes::<usize>(MAP_REGION_BOUND)?)?
        .checked_add(region_cache_capacity_bytes::<(usize, u32, u32)>(
            GLYPH_REGION_BOUND,
        )?)?
        .checked_add(region_cache_capacity_bytes::<usize>(STAGED_REGION_BOUND)?)?;
    Some(CpuLayoutBytes {
        sprite_free_region_capacity,
        font_free_region_capacity,
        sprite_atlas_cpu_bytes,
        font_free_bytes,
        region_cache_bytes,
    })
}

pub(super) fn render_test_content_layout() -> Option<RenderTestAtlasLayout> {
    let limits = wgpu::Limits::default();
    let max_dim = limits.max_texture_dimension_2d;
    let gpu = compute_gpu_layout(max_dim)?;
    let cpu = compute_cpu_layout(max_dim)?;
    Some(RenderTestAtlasLayout {
        max_texture_dimension_2d: max_dim,
        max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size,
        sprite_layer_count: MAX_SPRITE_LAYERS,
        model_gpu_bytes: gpu.model_gpu_bytes,
        sprite_layer_gpu_bytes: gpu.sprite_layer_gpu_bytes,
        font_gpu_bytes: gpu.font_gpu_bytes,
        sprite_old_layer_gpu_bytes: gpu.sprite_old_layer_gpu_bytes,
        font_old_texture_gpu_bytes: gpu.font_old_texture_gpu_bytes,
        context_gpu_replacement_peak_bytes: gpu.context_gpu_replacement_peak_bytes,
        model_mip_peak_scratch_bytes: model_mip_peak_scratch_bytes()?,
        gpu_assets_bytes: std::mem::size_of::<GpuAssets>(),
        gpu_atlas_bytes: std::mem::size_of::<GpuAtlas>(),
        free_region_bytes: std::mem::size_of::<FreeRegion>(),
        sprite_free_region_capacity: cpu.sprite_free_region_capacity,
        font_free_region_capacity: cpu.font_free_region_capacity,
        sprite_atlas_cpu_bytes: cpu.sprite_atlas_cpu_bytes,
        font_free_bytes: cpu.font_free_bytes,
        region_cache_bytes: cpu.region_cache_bytes,
        sprite_region_bound: SPRITE_REGION_BOUND,
        map_region_bound: MAP_REGION_BOUND,
        glyph_region_bound: GLYPH_REGION_BOUND,
        staged_region_bound: STAGED_REGION_BOUND,
    })
}
