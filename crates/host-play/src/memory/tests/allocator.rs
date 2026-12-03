use super::*;

const GLIBC_MALLOC_INFO_TWO_ARENAS: &str = r#"
<malloc version="1">
<heap nr="0">
<sizes>
</sizes>
<total type="fast" count="2" size="32"/>
<total type="rest" count="1" size="68"/>
<system type="current" size="256"/>
<system type="max" size="256"/>
<aspace type="total" size="4096"/>
<aspace type="mprotect" size="256"/>
</heap>
<heap nr="1">
<sizes>
</sizes>
<total type="fast" count="3" size="48"/>
<total type="rest" count="1" size="80"/>
<system type="current" size="512"/>
<system type="max" size="512"/>
<aspace type="total" size="8192"/>
<aspace type="mprotect" size="512"/>
</heap>
<total type="fast" count="5" size="80"/>
<total type="rest" count="2" size="148"/>
<total type="mmap" count="7" size="700"/>
<system type="current" size="768"/>
<system type="max" size="768"/>
<aspace type="total" size="12288"/>
<aspace type="mprotect" size="768"/>
</malloc>
"#;

#[test]
fn glibc_malloc_info_sums_every_arena_and_keeps_mmap_separate() {
    let stats = parse_glibc_malloc_info(GLIBC_MALLOC_INFO_TWO_ARENAS).expect("valid malloc_info");
    assert_eq!(
        stats,
        GlibcAllocatorStats {
            arena_count: 2,
            arena_in_use_bytes: 540,
            arena_free_bytes: 228,
            fastbin_free_bytes: Some(80),
            arena_system_bytes: 768,
            arena_aspace_total_bytes: 12_288,
            arena_aspace_mprotect_bytes: 768,
            mmap_bytes: 700,
            mmap_regions: 7,
        }
    );

    let receipt = stats.to_json();
    assert_eq!(receipt["source"], GLIBC_ALLOCATOR_SOURCE);
    assert!(receipt["coverage"]
        .as_str()
        .expect("coverage text")
        .contains("All glibc arenas"));
    assert_eq!(receipt["glibc_arena_in_use_bytes"], 540);
    assert_eq!(receipt["glibc_arena_free_bytes"], 228);
    assert_eq!(receipt["glibc_fastbin_free_bytes"], 80);
    assert_eq!(receipt["glibc_arena_system_bytes"], 768);
    assert_eq!(receipt["glibc_arena_aspace_total_bytes"], 12_288);
    assert_eq!(receipt["glibc_mmap_bytes"], 700);
    assert_eq!(receipt["glibc_mmap_regions"], 7);
    assert!(receipt.get("rss_bytes").is_none());
    assert!(receipt.get("rust_allocated_bytes").is_none());
    assert!(receipt.get("total_bytes").is_none());
}

#[test]
fn glibc_malloc_info_accepts_the_complete_no_fastbins_schema() {
    let mut xml = String::with_capacity(GLIBC_MALLOC_INFO_TWO_ARENAS.len());
    for line in GLIBC_MALLOC_INFO_TWO_ARENAS
        .lines()
        .filter(|line| !line.contains("<total type=\"fast\""))
    {
        xml.push_str(line);
        xml.push('\n');
    }
    let stats = parse_glibc_malloc_info(&xml).expect("complete no-fastbins malloc_info");
    assert_eq!(stats.arena_count, 2);
    assert_eq!(stats.arena_free_bytes, 148);
    assert_eq!(stats.fastbin_free_bytes, None);
    assert_eq!(stats.arena_in_use_bytes, 620);
    assert_eq!(stats.mmap_bytes, 700);
    assert_eq!(stats.mmap_regions, 7);
    assert!(stats.to_json()["glibc_fastbin_free_bytes"].is_null());
}

#[test]
fn glibc_malloc_info_rejects_missing_or_inconsistent_totals() {
    let missing_mmap =
        GLIBC_MALLOC_INFO_TWO_ARENAS.replace("<total type=\"mmap\" count=\"7\" size=\"700\"/>", "");
    assert!(parse_glibc_malloc_info(&missing_mmap).is_none());

    let missing_root_fast =
        GLIBC_MALLOC_INFO_TWO_ARENAS.replace("<total type=\"fast\" count=\"5\" size=\"80\"/>", "");
    assert!(parse_glibc_malloc_info(&missing_root_fast).is_none());

    let missing_heap_fast = GLIBC_MALLOC_INFO_TWO_ARENAS.replacen(
        "<total type=\"fast\"",
        "<total type=\"unexpected-fast\"",
        1,
    );
    assert!(parse_glibc_malloc_info(&missing_heap_fast).is_none());

    let free_exceeds_system = GLIBC_MALLOC_INFO_TWO_ARENAS.replace(
        "<system type=\"current\" size=\"768\"/>",
        "<system type=\"current\" size=\"100\"/>",
    );
    assert!(parse_glibc_malloc_info(&free_exceeds_system).is_none());
}

#[test]
fn macos_allocator_serialization_labels_zone_scope() {
    let receipt = MacosAllocatorStats {
        in_use_bytes: 123,
        allocated_bytes: 456,
    }
    .to_json();
    assert_eq!(receipt["source"], MACOS_ALLOCATOR_SOURCE);
    assert!(receipt["coverage"]
        .as_str()
        .expect("coverage text")
        .contains("all registered malloc zones"));
    assert_eq!(receipt["malloc_zone_in_use_bytes"], 123);
    assert_eq!(receipt["malloc_zone_allocated_bytes"], 456);
    assert!(receipt.get("glibc_mmap_bytes").is_none());
}

#[test]
fn macos_allocator_sampler_calls_native_sampler() {
    #[cfg(target_os = "macos")]
    {
        let sample = macos_native_allocator_sample().expect("macOS allocator sample");
        assert_eq!(sample["source"], MACOS_ALLOCATOR_SOURCE);
        assert!(sample["malloc_zone_in_use_bytes"].as_u64().is_some());
        assert!(sample["malloc_zone_allocated_bytes"].as_u64().is_some());
    }
    #[cfg(not(target_os = "macos"))]
    eprintln!("SKIP: the macOS allocator sampler requires macOS");
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn glibc_sampler_observes_a_retained_native_allocation() {
    const REQUEST_BYTES: usize = 1024 * 1024;
    // SAFETY: malloc returns storage suitable for arbitrary byte writes;
    // it is freed exactly once after the sample.
    let allocation = unsafe { libc::malloc(REQUEST_BYTES) };
    assert!(!allocation.is_null(), "native allocation failed");
    // SAFETY: the retained block is REQUEST_BYTES long.
    unsafe { std::ptr::write_bytes(allocation.cast::<u8>(), 0xa5, REQUEST_BYTES) };

    let receipt = native_allocator_sample().expect("glibc allocator sample");
    assert_eq!(receipt["source"], GLIBC_ALLOCATOR_SOURCE);
    let arena_in_use = receipt["glibc_arena_in_use_bytes"]
        .as_u64()
        .expect("arena-in-use value");
    let mmap_bytes = receipt["glibc_mmap_bytes"].as_u64().expect("mmap value");
    assert!(
        arena_in_use + mmap_bytes >= REQUEST_BYTES as u64,
        "retained allocation should be represented in arena or mmap bytes"
    );
    assert!(receipt["glibc_arena_count"].as_u64().unwrap() > 0);
    assert!(
        receipt["glibc_arena_system_bytes"].as_u64().unwrap()
            >= receipt["glibc_arena_free_bytes"].as_u64().unwrap()
    );

    // SAFETY: allocation is the live pointer returned by malloc above.
    unsafe { libc::free(allocation) };
}

#[test]
fn sample_json_has_sibling_metric_fields_not_one_sum() {
    let sample = Sample {
        frontend: "unit".into(),
        n: 1,
        workload: Workload::Idle,
        elapsed_s: 1.5,
        phase: "observe".into(),
        ready: 1,
        active: 0,
        resident_bytes: Some(100),
        peak_resident_bytes: Some(200),
        rust_allocations: Some(3),
        rust_allocated_bytes: Some(40),
        rust_live_bytes: Some(30),
        snapshot_inflight_bytes: Some(10),
        snapshot_inflight_capacity: Some(20),
        v8_used_bytes: Some(50),
        v8_total_bytes: Some(60),
        gpu_tracked_bytes: Some(70),
        native_allocator: Some(
            GlibcAllocatorStats {
                arena_count: 2,
                arena_in_use_bytes: 540,
                arena_free_bytes: 228,
                fastbin_free_bytes: Some(80),
                arena_system_bytes: 768,
                arena_aspace_total_bytes: 12_288,
                arena_aspace_mprotect_bytes: 768,
                mmap_bytes: 700,
                mmap_regions: 7,
            }
            .to_json(),
        ),
    };
    let v = sample.to_json();
    let obj = v.as_object().expect("object");
    for key in [
        "frontend",
        "n",
        "workload",
        "elapsed_s",
        "phase",
        "ready",
        "active",
        "resident_bytes",
        "peak_resident_bytes",
        "rust_allocations",
        "rust_allocated_bytes",
        "rust_live_bytes",
        "snapshot_inflight_bytes",
        "snapshot_inflight_capacity",
        "v8_used_bytes",
        "v8_total_bytes",
        "gpu_tracked_bytes",
        "native_allocator",
    ] {
        assert!(obj.contains_key(key), "missing sibling field {key}");
    }
    assert_eq!(obj["native_allocator"]["glibc_arena_in_use_bytes"], 540);
    // Not one summed byte count: the distinct metric keys stay separate.
    assert!(obj.get("total_bytes").is_none());
    assert!(obj.get("bytes").is_none());
    assert_ne!(
        obj.get("resident_bytes").and_then(|x| x.as_u64()),
        obj.get("peak_resident_bytes").and_then(|x| x.as_u64())
    );
    assert_ne!(
        obj.get("rust_live_bytes").and_then(|x| x.as_u64()),
        obj.get("resident_bytes").and_then(|x| x.as_u64())
    );
}

#[test]
fn sample_json_nulls_missing_components_not_zero() {
    let sample = Sample {
        frontend: "unit".into(),
        n: 1,
        workload: Workload::Active,
        elapsed_s: 0.0,
        phase: "seed".into(),
        ready: 0,
        active: 0,
        resident_bytes: None,
        peak_resident_bytes: None,
        rust_allocations: None,
        rust_allocated_bytes: None,
        rust_live_bytes: None,
        snapshot_inflight_bytes: None,
        snapshot_inflight_capacity: None,
        v8_used_bytes: None,
        v8_total_bytes: None,
        gpu_tracked_bytes: None,
        native_allocator: None,
    };
    let v = sample.to_json();
    let obj = v.as_object().expect("object");
    for key in [
        "resident_bytes",
        "peak_resident_bytes",
        "rust_allocations",
        "rust_allocated_bytes",
        "rust_live_bytes",
        "snapshot_inflight_bytes",
        "snapshot_inflight_capacity",
        "v8_used_bytes",
        "v8_total_bytes",
        "gpu_tracked_bytes",
        "native_allocator",
    ] {
        assert!(obj.get(key).unwrap().is_null(), "{key} should be null");
    }
}
