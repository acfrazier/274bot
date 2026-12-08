//! Real V8 load proof for the frozen rs2b0t catalog: every loadable card the
//! pinned catalog registers must link with zero `SyntaxError` / `Module not found`
//! failures, and the gathering cards whose `ToolAcquire.js` / `fishing_gear.js`
//! link once failed (Opus R1 finding #1), with the support cards that share
//! their import graph, must each reach `Ready::Ready`.
//!
//! The cards are the pinned frozen catalog (`ae56ccc9`); the run is gated on the
//! `RS2B0T` / `RS2B0T_FROZEN` asset like the import-graph allocation test, so it
//! skips cleanly when the catalog is absent. No game-data value is committed here:
//! the expected vendor / price facts are read live from `api::fishing_gear` by the
//! contract tests, and this proof only asserts that the module graph links and the
//! isolate settles Ready.

#![cfg(feature = "test-hooks")]

#[path = "common/catalogue_state.rs"]
mod catalogue_state;

use std::time::{Duration, Instant};

use script::{ScriptKind, ScriptSource};
use script_js::shim::remap_catalog_imports;
use script_js::{CacheMeta, JsCache, LoadIsolate, Ready};

const FROZEN_REVISION: &str = "ae56ccc95ba5681b12f1f66ec2adea14427fe497";
/// The cards that failed to link before the fishing/acquisition surface was
/// restored; these MUST reach Ready.
const MUST_BE_READY: &[&str] = &[
    "Miner",
    "Fisher",
    "Woodcutter",
    "AccountLeveler",
    "Thiever",
    "BankSorter",
];
/// Every loadable card of the pinned catalog must link: a failure whose message
/// names one of these is a link failure, never a legitimate runtime refusal.
const LINK_FAILURE_MARKERS: &[&str] = &["SyntaxError", "Module not found"];
const SETUP_DEADLINE: Duration = Duration::from_secs(60);

/// Poll the isolate's setup until it settles Ready or Failed, bounded by a deadline.
fn wait_ready(isolate: &LoadIsolate) -> Result<(), String> {
    let deadline = Instant::now() + SETUP_DEADLINE;
    loop {
        match isolate.poll_ready() {
            Ready::Ready => return Ok(()),
            Ready::Failed(error) => return Err(error),
            Ready::Pending if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Ready::Pending => return Err("isolate setup timed out".into()),
        }
    }
}

/// Cards that legitimately refuse at evaluation time under this harness:
/// `spawn_with_game_data` passes empty named-bank facts, and MuleCrafter's
/// instance initializer resolves the bank name `Falador East`, which those
/// empty facts do not name. Its module graph links; the refusal is data,
/// never a link failure. A card listed here that starts loading fails the
/// proof until it is removed from this list.
const EXPECTED_REFUSALS: &[&str] = &["MuleCrafter"];

/// A failure that names a link failure marker is a link failure; everything else
/// (an evaluation-time refusal) is not.
fn is_link_failure(error: &str) -> bool {
    LINK_FAILURE_MARKERS
        .iter()
        .any(|marker| error.contains(marker))
}

#[test]
fn every_loadable_frozen_catalog_card_links_and_the_gathering_cards_reach_ready() {
    let asset = if std::env::var_os("RS2B0T_FROZEN").is_some_and(|value| !value.is_empty()) {
        "RS2B0T_FROZEN"
    } else {
        "RS2B0T"
    };
    let Some(root) = api::test_support::local_asset_path(asset, "", "frozen ae56ccc95 catalog")
    else {
        return;
    };
    let revision = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("read frozen catalog revision");
    assert!(
        revision.status.success(),
        "{asset} must be a git checkout: {}",
        String::from_utf8_lossy(&revision.stderr)
    );
    assert_eq!(
        String::from_utf8(revision.stdout).unwrap().trim(),
        FROZEN_REVISION,
        "{asset} must be the pinned frozen catalog"
    );

    let scratch =
        std::env::temp_dir().join(format!("274bot-frozen-v8-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("create catalog load directory");
    let mut library = catalogue_state::library(scratch.join("js-cache"));
    library
        .register_rs2b0t(&root)
        .expect("register frozen catalog");
    let cache = JsCache::new(scratch.join("siblings"));
    let game =
        api::game_data::for_revision(client::io::ClientRevision::R289).expect("selected game data");

    let mut loadable: Vec<String> = library
        .cards()
        .iter()
        .filter(|card| card.source == ScriptSource::Catalog && card.unloadable.is_none())
        .map(|card| card.name.clone())
        .collect();
    loadable.sort_unstable();
    assert_eq!(loadable.len(), 67, "pinned catalog loadable card count");

    let mut failures = Vec::new();
    let mut link_failures = Vec::new();
    let mut reached_ready: Vec<String> = Vec::new();
    for name in &loadable {
        if let Err(error) = library.ensure_js(ScriptSource::Catalog, name) {
            let failure = format!("{name}: transpile {error}");
            failures.push(failure.clone());
            link_failures.push(failure);
            continue;
        }
        let Some(card) = library.get(ScriptSource::Catalog, name).cloned() else {
            failures.push(format!("{name}: missing after transpile"));
            continue;
        };
        let siblings = match script_js::resolve_sibling_modules(
            &card.path,
            &card.origin,
            &cache,
            CacheMeta {
                kind: ScriptKind::Compat,
                source: ScriptSource::Catalog,
                shape: Some(format!("{:?}", card.shape())),
            },
        ) {
            Ok(siblings) => siblings,
            Err(error) => {
                let failure = format!("{name}: siblings {error}");
                failures.push(failure.clone());
                if is_link_failure(&error) {
                    link_failures.push(failure);
                }
                continue;
            }
        };
        let siblings = siblings
            .into_iter()
            .map(|(url, source)| (url, remap_catalog_imports(&source)))
            .collect::<Vec<_>>();
        let source = remap_catalog_imports(&card.js);
        let isolate =
            match LoadIsolate::spawn_with_game_data(source, card.shape(), siblings, game.clone()) {
                Ok(isolate) => isolate,
                Err(error) => {
                    let failure = format!("{name}: spawn {error:?}");
                    failures.push(failure.clone());
                    if is_link_failure(&failure) {
                        link_failures.push(failure);
                    }
                    continue;
                }
            };
        if let Err(error) = wait_ready(&isolate) {
            let logs = isolate.join();
            let failure = format!("{name}: V8 load failed: {error}\nisolate log: {logs:#?}");
            failures.push(failure.clone());
            if is_link_failure(&error) {
                link_failures.push(failure);
            }
            continue;
        }
        reached_ready.push(name.clone());
        eprintln!("V8_LOAD_PROOF {name}: Ready (siblings loaded, zero SyntaxError)");
        isolate.join();
    }

    for name in MUST_BE_READY {
        assert!(
            reached_ready.iter().any(|ready| ready == name),
            "{name} must reach Ready, but the frozen catalog load reported: {failures:#?}"
        );
    }
    assert!(
        link_failures.is_empty(),
        "zero SyntaxError / Module not found link failures across all {n} loadable cards:\n{}",
        link_failures.join("\n"),
        n = loadable.len()
    );
    for name in &loadable {
        if reached_ready.iter().any(|ready| ready == name) {
            continue;
        }
        assert!(
            EXPECTED_REFUSALS.contains(&name.as_str()),
            "{name} did not reach Ready and is not a documented evaluation-time refusal; failures:\n{}",
            failures.join("\n")
        );
    }
    for name in EXPECTED_REFUSALS {
        assert!(
            !reached_ready.iter().any(|ready| ready == name),
            "{name} now loads; remove it from EXPECTED_REFUSALS"
        );
    }
    let _ = std::fs::remove_dir_all(&scratch);
}
