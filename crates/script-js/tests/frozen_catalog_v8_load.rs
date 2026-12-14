//! Real V8 load proof for the frozen rs2b0t catalog: every loadable card the
//! pinned catalog registers must link with zero `SyntaxError` / `Module not found`
//! failures, and the gathering cards whose `ToolAcquire.js` / `fishing_gear.js`
//! link once failed (Opus R1 finding #1), with the support cards that share
//! their import graph, must each reach `Ready::Ready`.
//!
//! The cards are the pinned frozen catalog (`a34b2a1c`); the run is gated on the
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
use script_js::{
    validation_batch_prefix_len, CacheMeta, CardValidation, JsCache, LoadIsolate, PreparedCard,
    Ready,
};

const FROZEN_REVISION: &str = "a34b2a1cfd9a4f0365c20ea701499c3e8230cc5e";
/// The cards that failed to link before the fishing/acquisition surface was
/// restored (plus newly added TickWoodcutter); these MUST reach Ready.
const MUST_BE_READY: &[&str] = &[
    "Miner",
    "Fisher",
    "Woodcutter",
    "TickWoodcutter",
    "Thiever",
    "BankSorter",
    "GemCutter",
    "MuleCrafter",
    "MuleDepot",
    "JiveRC",
];
/// Catalog cards the picker dims because they import modules the host does not
/// serve: quest `defs/`, the market ledger and the quest/market planners the
/// native Quester, Gatherer and MarketMaker replace. A change here is a catalog
/// policy decision, never a silent load regression.
const EXPECTED_DIMMED: &[&str] = &[
    "AIOQuester",
    "AccountLeveler",
    "ArravSupplier",
    "Barcrawl",
    "JiveMarketDumper",
    "MarketMaker",
    "RoguesPurse",
    "ShadesOfMortton",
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

/// Selected-account bank facts for the whole local bank catalog. MuleCrafter and
/// MuleDepot resolve a bank by name in their instance initializers, so a load with
/// no named banks refuses at evaluation time instead of exercising the module graph.
fn catalog_bank_facts() -> std::sync::Arc<api::named_banks::NamedBankFacts> {
    let banks = api::named_banks::bank_catalog()
        .expect("local bank catalog")
        .iter()
        .map(|definition| api::named_banks::NamedBank {
            name: definition.name,
            tile: definition.tile,
            definition: Some(definition),
            routable: true,
        })
        .collect();
    std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(banks))
}

/// A failure that names a link failure marker is a link failure; everything else
/// (an evaluation-time refusal) is not.
fn is_link_failure(error: &str) -> bool {
    LINK_FAILURE_MARKERS
        .iter()
        .any(|marker| error.contains(marker))
}

/// The pinned frozen catalog, registered once per test.
struct Frozen {
    library: script_js::JsLibrary,
    cache: JsCache,
    game: std::sync::Arc<api::game_data::SelectedGameData>,
    loadable: Vec<String>,
    scratch: std::path::PathBuf,
}

impl Frozen {
    /// Register the pinned catalog, or `None` when the asset is absent.
    fn open(label: &str) -> Option<Self> {
        let asset = if std::env::var_os("RS2B0T_FROZEN").is_some_and(|value| !value.is_empty()) {
            "RS2B0T_FROZEN"
        } else {
            "RS2B0T"
        };
        let root = api::test_support::local_asset_path(asset, "", "frozen a34b2a1cf catalog")?;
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
            String::from_utf8(revision.stdout)
                .expect("revision is UTF-8")
                .trim(),
            FROZEN_REVISION,
            "{asset} must be the pinned frozen catalog"
        );

        let scratch =
            std::env::temp_dir().join(format!("274bot-frozen-v8-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("create catalog load directory");
        let mut library = catalogue_state::library(scratch.join("js-cache"));
        library
            .register_rs2b0t(&root)
            .expect("register frozen catalog");
        let cache = JsCache::new(scratch.join("siblings"));
        let game = api::game_data::for_revision(client::io::ClientRevision::R289)
            .expect("selected game data");

        let mut dimmed: Vec<String> = library
            .cards()
            .iter()
            .filter(|card| card.source == ScriptSource::Catalog && card.unloadable.is_some())
            .map(|card| card.name.clone())
            .collect();
        dimmed.sort_unstable();
        assert_eq!(
            dimmed, EXPECTED_DIMMED,
            "catalog cards dimmed by an import the host does not serve"
        );
        let mut loadable: Vec<String> = library
            .cards()
            .iter()
            .filter(|card| card.source == ScriptSource::Catalog && card.unloadable.is_none())
            .map(|card| card.name.clone())
            .collect();
        loadable.sort_unstable();
        assert_eq!(loadable.len(), 68, "pinned catalog loadable card count");
        Some(Self {
            library,
            cache,
            game,
            loadable,
            scratch,
        })
    }

    /// The card's resolved sibling modules, as a catalog refresh reads them.
    fn siblings(&self, card: &script_js::JsCard) -> Result<Vec<(String, String)>, String> {
        script_js::resolve_sibling_modules(
            &card.path,
            &card.origin,
            &self.cache,
            CacheMeta {
                kind: ScriptKind::Compat,
                source: ScriptSource::Catalog,
                shape: Some(format!("{:?}", card.shape())),
            },
        )
    }
}

#[test]
fn every_loadable_frozen_catalog_card_links_and_the_gathering_cards_reach_ready() {
    let Some(mut frozen) = Frozen::open("load") else {
        return;
    };
    let loadable = frozen.loadable.clone();
    let game = frozen.game.clone();
    let mut failures = Vec::new();
    let mut link_failures = Vec::new();
    let mut reached_ready: Vec<String> = Vec::new();
    for name in &loadable {
        if let Err(error) = frozen.library.ensure_js(ScriptSource::Catalog, name) {
            let failure = format!("{name}: transpile {error}");
            failures.push(failure.clone());
            link_failures.push(failure);
            continue;
        }
        let Some(card) = frozen.library.get(ScriptSource::Catalog, name).cloned() else {
            failures.push(format!("{name}: missing after transpile"));
            continue;
        };
        let siblings = match frozen.siblings(&card) {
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
        let isolate = match LoadIsolate::spawn_with_content(
            source,
            card.shape(),
            siblings,
            Some(game.clone()),
            catalog_bank_facts(),
        ) {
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
    assert!(
        failures.is_empty(),
        "every loadable catalog card must reach Ready, but the load reported: {failures:#?}"
    );
    let _ = std::fs::remove_dir_all(&frozen.scratch);
}

/// This process's resident set in KiB, as `ps` reports it.
fn resident_kib() -> u64 {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("read resident set size");
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("ps prints the resident set size")
}

/// The same 68 cards through the catalog refresh's validation coordinator, in the
/// batches the reload pipeline cuts: every card must come back `Validated`, in order.
/// `VALIDATION_OUTCOMES_OUT` writes one `name<TAB>outcome` row per card so two builds
/// can be diffed; the wall clock goes to stderr.
#[test]
fn every_loadable_frozen_catalog_card_validates_in_refresh_batches() {
    let Some(mut frozen) = Frozen::open("validate") else {
        return;
    };
    let mut pending = std::collections::VecDeque::new();
    for name in frozen.loadable.clone() {
        frozen
            .library
            .ensure_js(ScriptSource::Catalog, &name)
            .unwrap_or_else(|error| panic!("{name}: transpile {error}"));
        let card = frozen
            .library
            .get(ScriptSource::Catalog, &name)
            .cloned()
            .unwrap_or_else(|| panic!("{name}: missing after transpile"));
        let siblings = frozen
            .siblings(&card)
            .unwrap_or_else(|error| panic!("{name}: siblings {error}"));
        pending.push_back(PreparedCard {
            fingerprint: card.sha256.clone(),
            card,
            siblings,
        });
    }

    let rss_before = resident_kib();
    let started = Instant::now();
    let mut outcomes: Vec<(String, String)> = Vec::new();
    let mut batches = 0;
    while !pending.is_empty() {
        let cards: Vec<PreparedCard> = pending.make_contiguous().to_vec();
        let take = validation_batch_prefix_len(&cards).expect("a catalog card fits a batch");
        let batch: Vec<PreparedCard> = pending.drain(..take).collect();
        let sent = batch.len();
        let receipt =
            LoadIsolate::validate_prepared_batch(batch, frozen.game.clone(), catalog_bank_facts())
                .expect("queue the validation batch");
        let deadline = Instant::now() + SETUP_DEADLINE * 4;
        let rows = loop {
            match receipt.try_recv() {
                Ok(rows) => break rows,
                Err(std::sync::mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("validation batch {batches} did not answer: {error:?}"),
            }
        };
        assert_eq!(rows.len(), sent, "one result per card, in order");
        batches += 1;
        for (card, verdict) in rows {
            let verdict = match verdict {
                CardValidation::Validated => "Validated".to_string(),
                CardValidation::NotChecked => "NotChecked".to_string(),
                CardValidation::Failed(error) => format!("Failed({error})"),
            };
            outcomes.push((card.card.name.clone(), verdict));
        }
    }
    let wall = started.elapsed();
    eprintln!(
        "VALIDATION_WALL_MS={:.1} cards={} batches={batches} rss_kib_before={rss_before} rss_kib_after={}",
        wall.as_secs_f64() * 1000.0,
        outcomes.len(),
        resident_kib()
    );
    if let Some(path) = std::env::var_os("VALIDATION_OUTCOMES_OUT") {
        let text: String = outcomes
            .iter()
            .map(|(name, verdict)| format!("{name}\t{verdict}\n"))
            .collect();
        std::fs::write(path, text).expect("write validation outcomes");
    }

    let not_validated: Vec<_> = outcomes
        .iter()
        .filter(|(_, verdict)| verdict != "Validated")
        .collect();
    assert!(
        not_validated.is_empty(),
        "every loadable catalog card must validate: {not_validated:#?}"
    );
    assert_eq!(outcomes.len(), 68);
    let _ = std::fs::remove_dir_all(&frozen.scratch);
}
