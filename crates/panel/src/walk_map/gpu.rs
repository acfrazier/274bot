//! GPU texture slots and the recycle pool for terrain and overlay images.

use nav_planner::map::identity::ImageIdentity;
use nav_planner::map::spatial::{TileKey, VisibleTiles, TEXTURE_CAP, TILE_PIXELS, TILE_RGBA_BYTES};

use super::visibility::vis_contains;
use crate::game_view::FrameGpu;
use dear_imgui_wgpu::ExternalTextureId;

pub(super) struct GpuTex {
    pub texture: wgpu::Texture,
    pub tex_id: ExternalTextureId,
}

pub(super) struct TerrainSlot {
    pub key: TileKey,
    pub identity: ImageIdentity,
    pub last_visible: Option<u64>,
    pub no_art: bool,
    pub gpu: Option<GpuTex>,
}

pub(super) struct OverlayGpu {
    pub texture: wgpu::Texture,
    pub tex_id: ExternalTextureId,
    pub w: u32,
    pub h: u32,
}

pub(super) fn flush_pending_unregister(
    pending: &mut Vec<ExternalTextureId>,
    gpu: &mut Option<&mut dyn FrameGpu>,
) {
    if let Some(gpu) = gpu.as_mut() {
        for texture in pending.drain(..) {
            gpu.unregister_texture(texture);
        }
    }
}

pub(super) fn unregister_or_queue(
    texture: ExternalTextureId,
    gpu: &mut Option<&mut dyn FrameGpu>,
    pending: &mut Vec<ExternalTextureId>,
) {
    if let Some(gpu) = gpu.as_mut() {
        gpu.unregister_texture(texture);
    } else {
        pending.push(texture);
    }
}

fn recycle_texture(
    texture: GpuTex,
    pool: &mut Vec<GpuTex>,
    pending: &mut Vec<ExternalTextureId>,
    gpu: &mut Option<&mut dyn FrameGpu>,
) {
    if pool.len() < TEXTURE_CAP {
        pool.push(texture);
    } else {
        unregister_or_queue(texture.tex_id, gpu, pending);
    }
}

fn context_matches(slot: &TerrainSlot, identity: ImageIdentity, context: Option<(u8, u8)>) -> bool {
    slot.identity == identity
        && context.is_some_and(|(plane, lod)| slot.key.plane == plane && slot.key.lod == lod)
}

pub(super) fn retain_context(
    slots: &mut Vec<TerrainSlot>,
    identity: ImageIdentity,
    context: Option<(u8, u8)>,
    pool: &mut Vec<GpuTex>,
    pending: &mut Vec<ExternalTextureId>,
    gpu: &mut Option<&mut dyn FrameGpu>,
) {
    slots.retain_mut(|slot| {
        if context_matches(slot, identity, context) {
            return true;
        }
        if let Some(texture) = slot.gpu.take() {
            recycle_texture(texture, pool, pending, gpu);
        }
        false
    });
}

pub(super) fn make_room_for_visible(
    slots: &mut Vec<TerrainSlot>,
    vis: VisibleTiles,
    pool: &mut Vec<GpuTex>,
    pending: &mut Vec<ExternalTextureId>,
    gpu: &mut Option<&mut dyn FrameGpu>,
) -> bool {
    if slots.len() < TEXTURE_CAP {
        return true;
    }
    let oldest = slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| !vis_contains(vis, slot.key))
        .min_by_key(|(_, slot)| slot.last_visible.unwrap_or(0))
        .map(|(index, _)| index);
    let Some(oldest) = oldest else {
        return false;
    };
    let mut evicted = slots.swap_remove(oldest);
    if let Some(texture) = evicted.gpu.take() {
        recycle_texture(texture, pool, pending, gpu);
    }
    true
}

pub(super) fn upload_tile(
    gpu: &mut dyn FrameGpu,
    pool: &mut Vec<GpuTex>,
    rgba: &[u8],
) -> Option<GpuTex> {
    if rgba.len() != TILE_RGBA_BYTES {
        return None;
    }
    let cached = if let Some(existing) = pool.pop() {
        existing
    } else {
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("274 walk map tile"),
            size: wgpu::Extent3d {
                width: TILE_PIXELS,
                height: TILE_PIXELS,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_id = gpu.register_texture(&view);
        GpuTex { texture, tex_id }
    };
    gpu.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &cached.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * TILE_PIXELS),
            rows_per_image: Some(TILE_PIXELS),
        },
        wgpu::Extent3d {
            width: TILE_PIXELS,
            height: TILE_PIXELS,
            depth_or_array_layers: 1,
        },
    );
    Some(cached)
}

pub(super) fn upload_overlay(
    gpu: &mut dyn FrameGpu,
    slot: &mut Option<OverlayGpu>,
    rgba: &[u8],
    w: u32,
    h: u32,
) {
    let reuse = slot.as_ref().is_some_and(|s| s.w == w && s.h == h);
    if !reuse {
        if let Some(old) = slot.take() {
            gpu.unregister_texture(old.tex_id);
        }
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("274 walk map overlay"),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_id = gpu.register_texture(&view);
        *slot = Some(OverlayGpu {
            texture,
            tex_id,
            w: w.max(1),
            h: h.max(1),
        });
    }
    let cached = slot.as_ref().expect("overlay texture");
    gpu.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &cached.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * cached.w),
            rows_per_image: Some(cached.h),
        },
        wgpu::Extent3d {
            width: cached.w,
            height: cached.h,
            depth_or_array_layers: 1,
        },
    );
}

pub(super) fn drop_slots(
    slots: &mut Vec<TerrainSlot>,
    gpu: &mut Option<&mut dyn FrameGpu>,
    pending: &mut Vec<ExternalTextureId>,
) {
    for slot in slots.drain(..) {
        if let Some(texture) = slot.gpu {
            unregister_or_queue(texture.tex_id, gpu, pending);
        }
    }
}

pub(super) fn drop_overlay(
    overlay: &mut Option<OverlayGpu>,
    gpu: &mut Option<&mut dyn FrameGpu>,
    pending: &mut Vec<ExternalTextureId>,
) {
    if let Some(old) = overlay.take() {
        unregister_or_queue(old.tex_id, gpu, pending);
    }
}

pub(super) fn drop_pool(
    pool: &mut Vec<GpuTex>,
    gpu: &mut Option<&mut dyn FrameGpu>,
    pending: &mut Vec<ExternalTextureId>,
) {
    for texture in pool.drain(..) {
        unregister_or_queue(texture.tex_id, gpu, pending);
    }
}
