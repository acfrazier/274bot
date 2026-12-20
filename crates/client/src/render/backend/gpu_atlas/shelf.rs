use crate::render::budget::{BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource};
use std::collections::{HashMap, VecDeque};

/// The maximum number of sprite atlas layers the chrome bind group binds.
/// Each layer can be `max_texture_dimension_2d` tall, so the sprites that
/// matter for one frame (bounded by the caches below) never reach this.
pub const MAX_SPRITE_LAYERS: usize = 8;

/// A rectangular region of an atlas layer. `layer` selects which sprite
/// atlas layer the region lives in (0 for the font atlas).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub layer: u32,
}

fn create_atlas_texture(device: &wgpu::Device, label: &str, size: (u32, u32)) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn copy_atlas_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    src: &wgpu::Texture,
    dst: &wgpu::Texture,
    size: (u32, u32),
) {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("r274 atlas grow"),
    });
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: src,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: dst,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
}

/// A growable shelf-packed atlas texture. `alloc` places a `w×h` sprite on
/// the current shelf, starting a new shelf (or growing the texture — the
/// old content is copied at the same offsets, so existing region rects
/// stay valid) when it does not fit. Growth stops at `max` (the device's
/// `max_texture_dimension_2d`); `alloc` returns `None` once the layer
/// cannot hold the region, and the multi-layer `LayerAtlas` spills to a
/// fresh layer. Region rects stay valid across a grow; only the bind
/// group (the texture object) must be rebuilt, which `GpuAssets` does when
/// `generation` changes.
pub struct GpuAtlas {
    storage: crate::profiling::Allocation,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    pub(super) size: (u32, u32),
    max: u32,
    layer: u32,
    x: u32,
    y: u32,
    shelf_h: u32,
    generation: u64,
    gpu_budget: Option<ByteBudget>,
    gpu_charge: Option<BudgetCharge>,
}

impl GpuAtlas {
    pub fn new(
        device: &wgpu::Device,
        label: &str,
        size: (u32, u32),
        max: u32,
        layer: u32,
    ) -> Result<GpuAtlas, RenderLimit> {
        let gpu_budget = RenderBudget::current_resource(RenderResource::ContextGpu);
        let bytes = super::rgba_texture_bytes(size.0, size.1, 1, 1).ok_or_else(|| {
            super::resource_overflow(RenderResource::ContextGpu, gpu_budget.as_ref())
        })?;
        let gpu_charge = gpu_budget
            .as_ref()
            .map(|budget| budget.reserve(bytes))
            .transpose()?;
        let texture = create_atlas_texture(device, label, size);
        let view = texture.create_view(&Default::default());
        Ok(GpuAtlas {
            storage: crate::profiling::Allocation::new(
                0,
                crate::profiling::texture_bytes(&texture),
            ),
            texture,
            view,
            size,
            max,
            layer,
            x: 0,
            y: 0,
            shelf_h: 0,
            generation: 0,
            gpu_budget,
            gpu_charge,
        })
    }

    /// The texture view the chrome bind group binds.
    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// How many times the atlas has grown (the bind group must be rebuilt
    /// when this changes — the texture object changed).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Allocate a `w×h` region, growing the texture (copying the old
    /// content at the same offsets) when the shelf cannot hold it. Returns
    /// `None` once the layer is at its size cap and cannot fit the region.
    pub fn alloc(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        w: u32,
        h: u32,
    ) -> Result<Option<Region>, RenderLimit> {
        if let Some(current) = RenderBudget::current_resource(RenderResource::ContextGpu) {
            if !self
                .gpu_budget
                .as_ref()
                .is_some_and(|budget| budget.same_budget(&current))
            {
                return Err(super::budget_error(&current));
            }
        }
        if w > self.size.0 || h > self.max {
            return Ok(None);
        }
        if self.x + w > self.size.0 {
            self.x = 0;
            self.y += self.shelf_h;
            self.shelf_h = 0;
        }
        while self.y + h > self.size.1 {
            if !self.grow(device, queue)? {
                return Ok(None);
            }
        }
        let region = Region {
            x: self.x,
            y: self.y,
            w,
            h,
            layer: self.layer,
        };
        self.x += w;
        self.shelf_h = self.shelf_h.max(h);
        Ok(Some(region))
    }

    fn reserve_growth_charge(
        &self,
        new_size: (u32, u32),
    ) -> Result<Option<BudgetCharge>, RenderLimit> {
        let new_bytes =
            super::rgba_texture_bytes(new_size.0, new_size.1, 1, 1).ok_or_else(|| {
                super::resource_overflow(RenderResource::ContextGpu, self.gpu_budget.as_ref())
            })?;
        match &self.gpu_budget {
            Some(budget) => {
                if RenderBudget::current_resource(RenderResource::ContextGpu)
                    .is_some_and(|current| !current.same_budget(budget))
                {
                    return Err(super::budget_error(budget));
                }
                if self.gpu_charge.is_none() {
                    return Err(super::budget_error(budget));
                }
                Ok(Some(budget.reserve(new_bytes)?))
            }
            None => {
                if let Some(current) = RenderBudget::current_resource(RenderResource::ContextGpu) {
                    return Err(super::budget_error(&current));
                }
                Ok(None)
            }
        }
    }

    fn grow(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<bool, RenderLimit> {
        let (old_w, old_h) = self.size;
        let new_h = (old_h * 2).min(self.max);
        if new_h == old_h {
            return Ok(false);
        }
        let new_size = (old_w, new_h);
        let growth_charge = self.reserve_growth_charge(new_size)?;
        let new_texture = create_atlas_texture(device, "r274 chrome atlas (grown)", new_size);
        copy_atlas_texture(device, queue, &self.texture, &new_texture, self.size);
        let storage =
            crate::profiling::Allocation::new(0, crate::profiling::texture_bytes(&new_texture));
        self.texture = new_texture;
        self.storage = storage;
        self.gpu_charge = growth_charge;
        self.view = self.texture.create_view(&Default::default());
        self.size = new_size;
        self.generation += 1;
        Ok(true)
    }

    pub(super) fn logical_gpu_bytes(&self) -> usize {
        crate::render::backend::gpu::logical_texture_bytes(&self.texture)
    }
}

pub(super) struct FreeRegion {
    region: Region,
    freed_epoch: u64,
}

/// The multi-layer sprite atlas. `alloc` reuses an exact-size evicted
/// region (from a previous epoch) before growing/spilling; a layer grows
/// to the device cap, then a fresh layer is appended.
pub struct LayerAtlas {
    layers: Vec<GpuAtlas>,
    free: Vec<FreeRegion>,
    max: u32,
}

impl LayerAtlas {
    pub fn new(
        device: &wgpu::Device,
        label: &str,
        size: (u32, u32),
        max: u32,
    ) -> Result<LayerAtlas, RenderLimit> {
        let layers = vec![GpuAtlas::new(device, label, size, max, 0)?];
        Ok(LayerAtlas {
            layers,
            free: Vec::new(),
            max,
        })
    }

    /// Allocate a `w×h` region on some layer: exact-size evicted regions
    /// (freed before `epoch`) are reused first, then the existing layers
    /// in order, then a fresh layer (up to `MAX_SPRITE_LAYERS`).
    /// `None` when every layer is full and no region can be reused.
    pub fn alloc(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        w: u32,
        h: u32,
        epoch: u64,
    ) -> Result<Option<Region>, RenderLimit> {
        if let Some(i) = self
            .free
            .iter()
            .position(|f| f.freed_epoch < epoch && f.region.w == w && f.region.h == h)
        {
            let free = self.free.remove(i);
            return Ok(Some(free.region));
        }
        for i in 0..self.layers.len() {
            if let Some(region) = self.layers[i].alloc(device, queue, w, h)? {
                return Ok(Some(region));
            }
        }
        if self.layers.len() < MAX_SPRITE_LAYERS {
            let layer = self.layers.len() as u32;
            let initial = (self.layers[0].size.0, self.max.min(1024));
            let mut fresh =
                GpuAtlas::new(device, "r274 sprite atlas layer", initial, self.max, layer)?;
            if let Some(region) = fresh.alloc(device, queue, w, h)? {
                self.layers.push(fresh);
                return Ok(Some(region));
            }
        }
        Ok(None)
    }

    /// Return an evicted region to the free list (reusable from the next
    /// epoch on).
    pub fn free_region(&mut self, region: Region, epoch: u64) {
        self.free.push(FreeRegion {
            region,
            freed_epoch: epoch,
        });
    }

    /// The number of layers (a grow/appends change the bind group).
    pub fn generation(&self) -> u64 {
        self.layers.iter().map(GpuAtlas::generation).sum::<u64>() * 7919 + self.layers.len() as u64
    }

    /// The current size of one layer (the quad flush resolves region UVs
    /// against it — layers may have grown).
    pub fn layer_size(&self, layer: u32) -> (u32, u32) {
        self.layers
            .get(layer as usize)
            .map(|l| l.size)
            .unwrap_or((1, 1))
    }

    /// The texture views, one per layer, padded to `MAX_SPRITE_LAYERS`
    /// with the last real layer's view (unused bindings sample nothing —
    /// no region references a non-existent layer).
    pub fn views_padded(&self) -> Vec<&wgpu::TextureView> {
        let last = self
            .layers
            .last()
            .map(GpuAtlas::view)
            .expect("the sprite atlas keeps its first layer for its lifetime");
        (0..MAX_SPRITE_LAYERS)
            .map(|i| self.layers.get(i).map_or(last, GpuAtlas::view))
            .collect()
    }

    /// The layer texture for a region (queue writes).
    pub fn layer_texture(&self, layer: u32) -> &wgpu::Texture {
        self.layers
            .get(layer as usize)
            .map(|l| &l.texture)
            .expect("regions reference an existing layer")
    }

    /// The current size of every layer (the quad flush).
    pub fn layer_sizes(&self) -> Vec<(u32, u32)> {
        self.layers.iter().map(|l| l.size).collect()
    }

    /// The layer count (tests).
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    pub(super) fn retained_cpu_bytes(&self) -> usize {
        self.layers
            .capacity()
            .saturating_mul(std::mem::size_of::<GpuAtlas>())
            .saturating_add(
                self.free
                    .capacity()
                    .saturating_mul(std::mem::size_of::<FreeRegion>()),
            )
    }

    pub(super) fn logical_gpu_bytes(&self) -> usize {
        self.layers
            .iter()
            .map(GpuAtlas::logical_gpu_bytes)
            .fold(0usize, usize::saturating_add)
    }
}

pub(super) struct RegionCache<K: Copy + Eq + std::hash::Hash> {
    bound: usize,
    pub(super) map: HashMap<K, CachedRegion>,
    order: VecDeque<K>,
}

pub(super) struct CachedRegion {
    region: Region,
    last_epoch: u64,
}

impl<K: Copy + Eq + std::hash::Hash> RegionCache<K> {
    pub(super) fn new(bound: usize) -> RegionCache<K> {
        RegionCache {
            bound,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub(super) fn get(&mut self, key: K, epoch: u64) -> Option<Region> {
        let entry = self.map.get_mut(&key)?;
        entry.last_epoch = epoch;
        if let Some(k) = self
            .order
            .iter()
            .position(|&k| k == key)
            .and_then(|pos| self.order.remove(pos))
        {
            self.order.push_back(k);
        }
        Some(entry.region)
    }

    fn evict_lru(&mut self) -> Option<Region> {
        if let Some(key) = self.order.pop_front() {
            if let Some(entry) = self.map.remove(&key) {
                return Some(entry.region);
            }
        }
        let fallback_key = self
            .map
            .iter()
            .min_by_key(|(_, entry)| entry.last_epoch)
            .map(|(key, _)| *key)?;
        self.map.remove(&fallback_key).map(|entry| entry.region)
    }

    pub(super) fn insert(&mut self, key: K, region: Region, epoch: u64) -> Option<(Region, u64)> {
        let evicted = if self.map.contains_key(&key) || self.map.len() < self.bound {
            None
        } else {
            self.evict_lru().map(|region| (region, epoch))
        };
        self.map.insert(
            key,
            CachedRegion {
                region,
                last_epoch: epoch,
            },
        );
        self.order.push_back(key);
        evicted
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let table_bytes = if self.map.capacity() == 0 {
            0
        } else {
            let buckets = self
                .map
                .capacity()
                .saturating_mul(8)
                .div_ceil(7)
                .max(4)
                .checked_next_power_of_two()
                .unwrap_or(usize::MAX);
            buckets
                .saturating_mul(std::mem::size_of::<(K, CachedRegion)>())
                .saturating_add(buckets)
                .saturating_add(16)
        };
        table_bytes.saturating_add(
            self.order
                .capacity()
                .saturating_mul(std::mem::size_of::<K>()),
        )
    }
}
