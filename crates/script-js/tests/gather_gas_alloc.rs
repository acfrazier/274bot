//! Own test binary (it installs a counting global allocator). `GAS_ROCK_IDS` is a plain `Set` built at module
//! evaluation: a thousand `has` calls cost no Rust allocation, so nothing rebuilds the ids or crosses into Rust per
//! call. The controls and the measured tick differ only in how many `has` calls the tick makes.
use api::test_support::CountingAllocator;
use client::io::ClientRevision;
use script_js::{LoadIsolate, LoadShape};

#[path = "common/local_api_asset.rs"]
mod local_api_asset;
#[path = "common/local_game_data.rs"]
mod local_game_data;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const SRC: &str = r#"
import { GAS_ROCK_IDS } from '../../data/miningRocks.js';
export default class T extends LoopingBot {
    loop() {
        let hits = 0;
        for (let i = 0; i < globalThis.__n; i++) {
            if (GAS_ROCK_IDS.has(2119 + (i % 30))) hits++;
        }
        globalThis.__probe = hits;
    }
}
"#;

/// Events one tick costs end to end: dispatch, script and the probe barrier that proves it finished.
fn tick_events(iso: &LoadIsolate, tick: u64, checks: u32) -> (usize, serde_json::Value) {
    iso.probe(&format!("globalThis.__n = {checks}"))
        .expect("set allocation-check iteration count");
    let before = CountingAllocator::all_events();
    iso.on_game_tick(tick);
    let hits = iso
        .probe("globalThis.__probe")
        .expect("read allocation-check result");
    (CountingAllocator::all_events() - before, hits)
}

#[test]
fn repeated_membership_checks_allocate_nothing_after_the_first_touch() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let iso = LoadIsolate::spawn_with_game_data(SRC.into(), LoadShape::CompatClass, vec![], data)
        .unwrap();
    assert_eq!(iso.probe("1").unwrap(), serde_json::json!(1));

    let (_, hits) = tick_events(&iso, 1, 1);
    assert_eq!(hits, serde_json::json!(1));
    let mut tick = 2;
    for _ in 0..5 {
        tick_events(&iso, tick, 1000);
        tick += 1;
    }

    let expected_hits = 33 * 21 + 10;
    let mut control = usize::MAX;
    let mut measured = usize::MAX;
    for _ in 0..5 {
        control = control.min(tick_events(&iso, tick, 0).0);
        tick += 1;
        let (events, hits) = tick_events(&iso, tick, 1000);
        tick += 1;
        assert_eq!(hits, serde_json::json!(expected_hits));
        measured = measured.min(events);
    }
    iso.join();
    eprintln!("allocation events per tick: 0 checks = {control}, 1000 checks = {measured}");
    assert!(
        measured <= control + 32,
        "1000 has calls added {} allocation events over the empty tick ({control})",
        measured - control.min(measured)
    );
}
