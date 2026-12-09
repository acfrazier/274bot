//! Tests of [`super`].

use std::time::Duration;

use super::super::test_meshes::{cube, grid};
use super::*;

fn when() -> Instant {
    Instant::now()
}

#[test]
fn a_thousand_scenes_of_churn_stay_under_the_byte_cap() {
    let template = grid(18);
    let one = template.heap_bytes();
    assert!(one > 10_000, "the mesh is a real size: {one} bytes");
    let mut cache = WireCache::default();
    let now = when();
    let mut peak = 0;
    for scene in 0..1000_i32 {
        // Each scene wants twelve models, a rolling window of the id space,
        // so most of every scene is new.
        cache.begin_frame();
        for slot in 0..12 {
            let id = scene * 7 + slot;
            cache.insert(&[id], template.clone(), now);
        }
        peak = peak.max(cache.bytes());
        assert!(
            cache.bytes() <= WIRE_CACHE_BYTES,
            "scene {scene}: {} bytes over the cap",
            cache.bytes()
        );
    }
    assert!(
        peak > WIRE_CACHE_BYTES / 2,
        "the churn did fill the cache: {peak}"
    );
    assert!(cache.holds(&[999 * 7 + 11]), "the newest wireframe is kept");
    assert!(!cache.holds(&[0]), "the oldest was evicted");
    assert!(cache.len() < 12_000, "evictions happened: {}", cache.len());
}

#[test]
fn the_least_recently_used_wireframe_goes_first() {
    let one = cube(1.0).heap_bytes();
    // Room for eight, so a wireframe is well under the one-share size limit.
    let cap = 8 * (one + SLOT_OVERHEAD + 4) + 10;
    let mut cache = WireCache::with_cap(cap);
    let now = when();
    for id in 1..=8 {
        assert!(cache.insert(&[id], cube(1.0), now).is_some(), "{id} fits");
    }
    cache.get(&[1], now, |_| panic!("1 is cached"));
    cache.insert(&[9], cube(1.0), now);
    assert!(cache.holds(&[1]), "1 was used last");
    assert!(!cache.holds(&[2]), "2 was the least recently used");
    assert!((3..=9).all(|id| cache.holds(&[id])));
    assert!(cache.bytes() <= cap);
}

#[test]
fn a_frame_builds_at_most_its_allowance_and_the_rest_wait_for_the_next() {
    let mut cache = WireCache::default();
    let now = when();
    let mut built = 0;
    for id in 0..5 {
        let wire = cache.get(&[id], now, |_| {
            built += 1;
            Some(cube(1.0))
        });
        assert_eq!(
            wire.is_some(),
            id < i32::from(LOADS_PER_FRAME),
            "model {id}"
        );
    }
    assert_eq!(built, usize::from(LOADS_PER_FRAME));
    cache.begin_frame();
    assert!(
        cache.get(&[2], now, |_| Some(cube(1.0))).is_some(),
        "the next frame builds more"
    );
}

#[test]
fn a_model_that_is_not_available_is_not_asked_for_again_until_the_retry_time() {
    let mut cache = WireCache::default();
    let now = when();
    let mut asked = 0;
    for frame in 0..3 {
        cache.begin_frame();
        let wire = cache.get(&[9], now + Duration::from_millis(frame), |_| {
            asked += 1;
            None
        });
        assert!(wire.is_none());
    }
    assert_eq!(asked, 1, "remembered as missing");
    cache.begin_frame();
    let later = now + RETRY + Duration::from_millis(1);
    let wire = cache.get(&[9], later, |_| Some(cube(1.0)));
    assert!(wire.is_some(), "the model arrived and the retry found it");
}

#[test]
fn a_wireframe_over_the_size_limit_is_refused_instead_of_flushing_the_cache() {
    let mut cache = WireCache::with_cap(20_000);
    let now = when();
    cache.insert(&[1], cube(1.0), now);
    assert!(
        cache.insert(&[2], grid(30), now).is_none(),
        "too big to keep"
    );
    assert!(cache.holds(&[1]), "the small one stays");
    assert!(cache.bytes() <= 20_000);
}
