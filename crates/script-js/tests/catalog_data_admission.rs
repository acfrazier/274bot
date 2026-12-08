//! Curated rs2b0t data tables resolve from a `--catalog` tree and fail closed
//! when the tree lacks them. `data/woodcuttingLocations` and
//! `api/bank/bankQuestJunk` are no longer embedded shims, so a card that imports
//! one needs its source in the catalog snapshot: with the files present the card
//! prepares, transpiles and executes; with them absent the loader refuses with
//! `Module not found` instead of inventing a module.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use script::{ScriptKind, ScriptSource};
use script_js::{
    first_unloadable_for_card, resolve_sibling_modules, CacheMeta, JsCache, LoadIsolate, LoadShape,
    Ready,
};

/// The card under test: two curated data tables merged with object spread.
const CARD: &str = r#"
import { WOODCUTTING_LOCATIONS } from '../../data/woodcuttingLocations.js';
import { QUEST_JUNK } from '../../api/bank/bankQuestJunk.js';
export default class T extends LoopingBot {
    loop() {
        const merged = { ...WOODCUTTING_LOCATIONS, ...QUEST_JUNK };
        globalThis.__probe = Object.keys(merged).length;
    }
}
"#;

fn scratch_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("274bot-catalog-data-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch directory");
    dir
}

fn write_fixture_file(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("fixture file has a parent"))
        .expect("create fixture parent");
    std::fs::write(path, text).expect("write fixture file");
}

fn cache_meta() -> CacheMeta {
    CacheMeta {
        kind: ScriptKind::Compat,
        source: ScriptSource::Catalog,
        shape: Some("CompatClass".into()),
    }
}

/// Poll an isolate's startup to a terminal state under a bounded deadline.
fn settle(iso: &LoadIsolate, what: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match iso.poll_ready() {
            Ready::Ready => return Ok(()),
            Ready::Failed(error) => return Err(error),
            Ready::Pending if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Ready::Pending => panic!("isolate setup timed out {what}"),
        }
    }
}

#[test]
fn curated_data_tables_prepare_and_execute_from_the_catalog() {
    let root = scratch_dir("with");
    // The card sits two levels under rs2b0t's `src/bot/`, so `../../data/…` and
    // `../../api/bank/…` reach the catalog's `src/bot` tree.
    let card_rel = "src/bot/scripts/DataCard/DataCard.ts";
    write_fixture_file(&root, card_rel, CARD);
    write_fixture_file(
        &root,
        "src/bot/data/woodcuttingLocations.ts",
        "export const WOODCUTTING_LOCATIONS = { oaks: 1, maples: 2 };\n",
    );
    write_fixture_file(
        &root,
        "src/bot/api/bank/bankQuestJunk.ts",
        "export const QUEST_JUNK = { junk: 2 };\n",
    );
    let card_path = root.join(card_rel);

    // The card's rs2b0t curated imports are supported specifiers, so it registers
    // as loadable rather than being refused up front.
    assert_eq!(
        first_unloadable_for_card(CARD, &card_path),
        None,
        "a card importing curated data tables must not be unloadable"
    );

    let cache = JsCache::new(root.join("cache"));
    let siblings =
        resolve_sibling_modules(&card_path, CARD, &cache, cache_meta()).expect("resolve siblings");
    let urls: Vec<&str> = siblings.iter().map(|(url, _)| url.as_str()).collect();
    assert!(
        urls.contains(&"/rs2b0t/bot/data/woodcuttingLocations.js"),
        "woodcuttingLocations resolves from the catalog: {urls:?}"
    );
    assert!(
        urls.contains(&"/rs2b0t/bot/api/bank/bankQuestJunk.js"),
        "bankQuestJunk resolves from the catalog: {urls:?}"
    );

    let iso = LoadIsolate::spawn(CARD.into(), LoadShape::CompatClass, siblings)
        .expect("spawn catalog-data isolate");
    settle(&iso, "importing curated data tables").expect("isolate settles");
    assert_eq!(iso.probe("1").expect("probe"), serde_json::json!(1));
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("globalThis.__probe").expect("probe"),
        serde_json::json!(3),
        "both curated tables merged through object spread"
    );
    iso.join();
}

#[test]
fn missing_curated_data_fails_closed_module_not_found() {
    let root = scratch_dir("without");
    let card_rel = "src/bot/scripts/DataCard/DataCard.ts";
    write_fixture_file(&root, card_rel, CARD);
    // Deliberately no rs2b0t `src/bot/data/woodcuttingLocations.*` or
    // `src/bot/api/bank/bankQuestJunk.*`: the catalog lacks the tables.
    let card_path = root.join(card_rel);

    let cache = JsCache::new(root.join("cache"));
    let siblings =
        resolve_sibling_modules(&card_path, CARD, &cache, cache_meta()).expect("resolve siblings");
    assert!(
        !siblings
            .iter()
            .any(|(url, _)| url.contains("woodcuttingLocations") || url.contains("bankQuestJunk")),
        "absent curated tables stay out of the sibling graph: {siblings:?}"
    );

    let iso = LoadIsolate::spawn(CARD.into(), LoadShape::CompatClass, siblings)
        .expect("spawn isolate for absent curated data");
    let error = match settle(&iso, "importing absent curated data") {
        Ok(()) => {
            iso.join();
            panic!("importing absent curated data must fail closed");
        }
        Err(error) => error,
    };
    iso.join();
    assert!(
        error.contains("Module not found"),
        "absent curated data fails closed with Module not found: {error}"
    );
    assert!(
        error.contains("woodcuttingLocations"),
        "the failure names the missing table: {error}"
    );
}
