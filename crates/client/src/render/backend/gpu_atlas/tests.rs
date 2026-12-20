use super::*;

#[test]
fn downsample_rgba_averages_a_2x2_checker() {
    let src = [
        255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255, 0, 0, 255, 255,
    ];
    let mip = downsample_rgba(&src, 2);
    assert_eq!(mip, [127, 0, 127, 255]);
}

#[test]
fn rgba_mip_chain_from_128_has_eight_levels() {
    let lod0 = vec![255u8; (MODEL_CELL * MODEL_CELL * 4) as usize];
    let chain = rgba_mip_chain(&lod0, MODEL_CELL);
    assert_eq!(chain.len(), MODEL_MIP_LEVELS as usize);
    let widths: Vec<u32> = chain.iter().map(|(w, _)| *w).collect();
    assert_eq!(widths, vec![128, 64, 32, 16, 8, 4, 2, 1]);
    assert_eq!(chain[7].1.len(), 4);
    assert_eq!(&chain[7].1, &[255, 255, 255, 255]);
}

#[test]
fn model_atlas_texture_reports_eight_mips() {
    let Some((device, queue)) = test_device() else {
        eprintln!("GPU unavailable (no adapter or SKIP_GPU=1); skipping");
        return;
    };
    let assets = GpuAssets::new(&device, &queue).unwrap();
    assert_eq!(
        assets.model_atlas.mip_level_count(),
        MODEL_MIP_LEVELS,
        "RuneLite TextureManager allocates 8 mip levels on the 128px array"
    );
}

fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    if std::env::var("SKIP_GPU").ok().as_deref() == Some("1") {
        return None;
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    pollster::block_on(adapter.request_device(&Default::default())).ok()
}

#[test]
fn atlas_growth_stops_at_the_cap() {
    let Some((device, queue)) = test_device() else {
        eprintln!("GPU unavailable (no adapter or SKIP_GPU=1); skipping");
        return;
    };
    let mut atlas = GpuAtlas::new(&device, "test", (8, 8), 16, 0).unwrap();
    let mut count = 0;
    while atlas.alloc(&device, &queue, 4, 4).unwrap().is_some() {
        count += 1;
    }
    assert_eq!(count, 8);
    assert_eq!(
        atlas.size,
        (8, 16),
        "the layer must stop at the cap, never grow past it"
    );
}

#[test]
fn layer_atlas_spills_without_overflow() {
    let Some((device, queue)) = test_device() else {
        eprintln!("GPU unavailable (no adapter or SKIP_GPU=1); skipping");
        return;
    };
    let mut atlas = LayerAtlas::new(&device, "test", (8, 8), 16).unwrap();
    let mut count = 0;
    while atlas.alloc(&device, &queue, 4, 4, 1).unwrap().is_some() {
        count += 1;
    }
    assert_eq!(count, 8 * MAX_SPRITE_LAYERS);
    assert_eq!(atlas.layer_count(), MAX_SPRITE_LAYERS);
}

#[test]
fn evicted_regions_are_reused_from_the_next_epoch() {
    let Some((device, queue)) = test_device() else {
        eprintln!("GPU unavailable (no adapter or SKIP_GPU=1); skipping");
        return;
    };
    let mut atlas = LayerAtlas::new(&device, "test", (8, 8), 16).unwrap();
    let first = atlas.alloc(&device, &queue, 4, 4, 1).unwrap().unwrap();
    assert_eq!(atlas.layer_count(), 1);
    atlas.free_region(first, 1);
    let second = atlas.alloc(&device, &queue, 4, 4, 1).unwrap().unwrap();
    assert_ne!(
        second, first,
        "a region freed this frame is not reused this frame"
    );
    assert_eq!(atlas.layer_count(), 1);
    atlas.free_region(second, 1);
    let third = atlas.alloc(&device, &queue, 4, 4, 2).unwrap().unwrap();
    assert!(
        third == first || third == second,
        "an exact-size region freed last frame is reused (got {third:?})"
    );
    assert_eq!(atlas.layer_count(), 1);
}

#[test]
fn region_cache_evicts_the_lru_entry() {
    let r = |n: u32| Region {
        x: n,
        y: 0,
        w: 1,
        h: 1,
        layer: 0,
    };
    let mut cache = RegionCache::<u32>::new(3);
    assert_eq!(cache.insert(1, r(1), 1), None);
    assert_eq!(cache.insert(2, r(2), 1), None);
    assert_eq!(cache.insert(3, r(3), 1), None);
    cache.get(2, 1);
    let (freed, _) = cache.insert(4, r(4), 1).unwrap();
    assert_eq!(freed, r(1), "the least-recently-used region is returned");
    assert_eq!(cache.map.len(), 3);
    assert!(
        cache.get(1, 2).is_none(),
        "the evicted key must miss (it re-uploads)"
    );
    assert!(cache.get(2, 2).is_some());
    cache.insert(5, r(5), 1);
    assert_eq!(cache.map.len(), 3);
}

#[test]
fn stale_sprite_sources_stop_growing_the_atlas() {
    let Some((device, queue)) = test_device() else {
        eprintln!("GPU unavailable (no adapter or SKIP_GPU=1); skipping");
        return;
    };
    let mut assets = GpuAssets::new(&device, &queue).unwrap();
    let mut sprites = Vec::new();
    for _batch in 0..3 {
        let epoch = assets.bump_epoch();
        for _ in 0..15000 {
            let mut sprite = Pix8::new(16, 16, vec![0, 0xffffff]);
            sprite.data[0] = 1;
            sprites.push(sprite);
            let sprite = sprites.last().unwrap();
            assert!(
                assets.sprite_region_pix8(sprite, epoch).unwrap().is_some(),
                "a sprite upload must not fail while layers have room"
            );
        }
    }
    assert!(assets.sprite_regions.map.len() <= 4096);
    assert_eq!(
        assets.sprite_layer_count(),
        1,
        "evicted regions must be reclaimed, not leaked into more layers"
    );
}
