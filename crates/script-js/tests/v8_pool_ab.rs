//! A fleet of bots on standalone isolates against the same fleet on one
//! shared isolate: the memory and cold-start A/B behind `SharedV8Pool`.
//!
//! Own binary (`harness = false`): every arm runs in a fresh child process of
//! this binary, so its resident-set growth and its first-bot cost are its
//! own, and V8 starts through the production `bootstrap_v8_platform` on the
//! child's main thread. The parent runs the arms, prints one table per fleet
//! and asserts the one property the pool exists for: the shared isolate
//! holds less V8 heap for the same fleet.
//!
//! Each bot is a real catalog card from the operator's rs2b0t checkout
//! (`RS2B0T` / `RS2B0T_FROZEN`), prepared once and started through the same
//! wiring in both arms: `LoadIsolate::spawn_test_card` (one thread and one
//! isolate per bot, as gameplay runs today) and `SharedV8Pool::load_test_card`
//! (one context per bot on one isolate). The run skips cleanly without the
//! catalog.
//!
//! Every figure is read twice: as loaded, and after a full collection, which
//! also flushes the compiled code no bot ran since. A running fleet sits
//! between the two.
//!
//! Environment:
//! - `V8_POOL_AB_FLEETS`: comma-separated fleets; default `mixed`.
//!   `one` (1 Miner), `same` (10 Miners), `mixed` (10 bots over the four
//!   gathering cards), `distinct` (10 different cards), `dense` (50 bots
//!   over the four gathering cards). With `one` and `same` together the
//!   parent also prints what one more bot costs.
//! - `V8_POOL_AB_RUNS`: child processes per arm, reported by median;
//!   default 1.
//! - `V8_POOL_AB_OUT`: a file that receives every run as JSON.

#[path = "common/catalogue_state.rs"]
mod catalogue_state;

use script::{ScriptKind, ScriptSource};
use script_js::shim::remap_catalog_imports;
use script_js::{
    CacheMeta, HeapUsage, JsCache, JsLibrary, LoadIsolate, Ready, SharedV8Pool, TestCard,
    V8ContextSlot,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The heap cap of one gameplay isolate (`MAX_HEAP`, `runtime/isolate.rs`).
/// The shared isolate gets the fleet's sum, so both arms have one budget.
const HEAP_PER_BOT: usize = 64 * 1024 * 1024;
const SETUP_DEADLINE: Duration = Duration::from_secs(60);
const CHILD: &str = "V8_POOL_AB_CHILD";
const RESULT: &str = "AB_RESULT ";
/// The cards the frozen catalog load proof requires to reach Ready.
const GATHERERS: [&str; 4] = ["Miner", "Fisher", "Thiever", "Woodcutter"];
/// Ten bots over the gathering cards.
const MIXED: [&str; 10] = [
    "Miner",
    "Miner",
    "Miner",
    "Fisher",
    "Fisher",
    "Fisher",
    "Thiever",
    "Thiever",
    "Woodcutter",
    "Woodcutter",
];
const ARMS: [&str; 3] = ["standalone", "standalone-parallel", "shared"];
const STANDALONE: usize = 0;
const SHARED: usize = 2;
const MIB: f64 = 1024.0 * 1024.0;

fn main() {
    match std::env::var(CHILD) {
        Ok(spec) => child(&spec),
        Err(_) => parent(),
    }
}

fn catalog_root() -> Option<PathBuf> {
    let asset = if std::env::var_os("RS2B0T_FROZEN").is_some_and(|value| !value.is_empty()) {
        "RS2B0T_FROZEN"
    } else {
        "RS2B0T"
    };
    api::test_support::local_asset_path(asset, "", "rs2b0t catalog for the V8 pool A/B")
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// Every run of one fleet: `ARMS` by index, then the runs of that arm.
type FleetRuns = Vec<Vec<Value>>;

fn parent() {
    if catalog_root().is_none() {
        println!("v8_pool_ab: skipped (no rs2b0t catalog)");
        return;
    }
    let runs: usize = env_or("V8_POOL_AB_RUNS", "1")
        .parse()
        .expect("V8_POOL_AB_RUNS is a count");
    let fleets: Vec<(String, FleetRuns)> = env_or("V8_POOL_AB_FLEETS", "mixed")
        .split(',')
        .map(|fleet| {
            let arms: FleetRuns = ARMS
                .iter()
                .map(|arm| (0..runs).map(|_| run_child(arm, fleet)).collect())
                .collect();
            print_fleet(fleet, &arms);
            assert_shared_holds_less(fleet, &arms);
            (fleet.to_string(), arms)
        })
        .collect();
    let runs_of = |name: &str| {
        fleets
            .iter()
            .find(|(fleet, _)| fleet == name)
            .map(|(_, arms)| arms)
    };
    if let (Some(one), Some(same)) = (runs_of("one"), runs_of("same")) {
        print_one_more_bot(one, same);
    }
    if let Some(out) = std::env::var_os("V8_POOL_AB_OUT") {
        let all: Vec<&Value> = fleets
            .iter()
            .flat_map(|(_, arms)| arms.iter().flatten())
            .collect();
        let text = serde_json::to_string_pretty(&all).expect("the runs serialize");
        std::fs::write(&out, text).expect("write V8_POOL_AB_OUT");
    }
    println!("\nPASS v8 pool A/B: the shared isolate holds less V8 heap for the same fleet");
}

/// Run one arm of one fleet in a fresh process and read its result row.
fn run_child(arm: &str, fleet: &str) -> Value {
    let exe = std::env::current_exe().expect("this test binary's path");
    let output = Command::new(exe)
        .env(CHILD, format!("{arm}:{fleet}"))
        .output()
        .expect("start the A/B child process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let row = stdout
        .lines()
        .find_map(|line| line.strip_prefix(RESULT))
        .unwrap_or_else(|| {
            panic!(
                "the {arm}:{fleet} child printed no result (status {}):\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
        });
    serde_json::from_str(row).expect("the child's result row is JSON")
}

/// The median of one numeric field over an arm's runs. An arm that does not
/// measure the field (a start time of bots started together) reads NaN.
fn median(runs: &[Value], pointer: &str) -> f64 {
    let mut values: Vec<f64> = runs
        .iter()
        .map(|run| {
            run.pointer(pointer)
                .unwrap_or_else(|| panic!("result rows carry {pointer}"))
                .as_f64()
                .unwrap_or(f64::NAN)
        })
        .collect();
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// One memory row: its label, the field it reads, and the divisor to MiB.
const MEMORY_ROWS: [(&str, &str, f64); 10] = [
    ("RSS growth, loaded", "/rss_loaded_kb", 1024.0),
    ("RSS growth, after full GC", "/rss_collected_kb", 1024.0),
    ("V8 used_heap_size, loaded", "/loaded/used_heap_size", MIB),
    (
        "V8 used_heap_size, after full GC",
        "/collected/used_heap_size",
        MIB,
    ),
    ("V8 total_heap_size, loaded", "/loaded/total_heap_size", MIB),
    (
        "V8 total_heap_size, after full GC",
        "/collected/total_heap_size",
        MIB,
    ),
    (
        "V8 total_physical_size, loaded",
        "/loaded/total_physical_size",
        MIB,
    ),
    (
        "V8 total_physical_size, after full GC",
        "/collected/total_physical_size",
        MIB,
    ),
    ("V8 malloced_memory, loaded", "/loaded/malloced_memory", MIB),
    (
        "V8 malloced_memory, after full GC",
        "/collected/malloced_memory",
        MIB,
    ),
];
const START_ROWS: [(&str, &str); 5] = [
    (
        "V8 native contexts, after full GC",
        "/collected/native_contexts",
    ),
    ("cold start, first bot (ms)", "/start/first_ms"),
    (
        "cold start, median of the later bots (ms)",
        "/start/rest_median_ms",
    ),
    ("cold start, sum over the fleet (ms)", "/start/sum_ms"),
    (
        "cold start, wall clock for the fleet (ms)",
        "/start/wall_ms",
    ),
];

fn print_fleet(fleet: &str, arms: &FleetRuns) {
    let first = &arms[STANDALONE][0];
    let bots = first["cards"].as_array().map_or(0, Vec::len);
    println!(
        "\n### fleet `{fleet}`: {bots} bot(s) {}, median of {} run(s)\n",
        first["cards"],
        arms[STANDALONE].len()
    );
    println!(
        "| metric | {bots} standalone isolate(s) | {bots} standalone, started together \
         | 1 shared isolate x {bots} context(s) | shared / standalone |"
    );
    println!("|---|---:|---:|---:|---:|");
    let rows = MEMORY_ROWS
        .iter()
        .map(|(label, pointer, unit)| (format!("{label} (MiB)"), *pointer, *unit))
        .chain(
            START_ROWS
                .iter()
                .map(|(label, pointer)| (label.to_string(), *pointer, 1.0)),
        );
    for (label, pointer, unit) in rows {
        let [standalone, together, shared] =
            [0, 1, 2].map(|arm| median(&arms[arm], pointer) / unit);
        println!(
            "| {label} | {standalone:.2} | {together:.2} | {shared:.2} | {:.2}x |",
            shared / standalone
        );
    }
}

/// What each bot after the first adds, from the one-Miner and the
/// many-Miner fleets: `(many - one) / (bots - 1)`.
fn print_one_more_bot(one: &FleetRuns, same: &FleetRuns) {
    let more = same[STANDALONE][0]["cards"].as_array().map_or(0, Vec::len) - 1;
    println!("\n### one more Miner bot: (fleet `same` - fleet `one`) / {more}\n");
    println!("| metric | standalone isolate | shared-isolate context | shared / standalone |");
    println!("|---|---:|---:|---:|");
    for (label, pointer, unit) in MEMORY_ROWS {
        let [standalone, shared] = [STANDALONE, SHARED].map(|arm| {
            (median(&same[arm], pointer) - median(&one[arm], pointer)) / unit / more as f64
        });
        println!(
            "| {label} (MiB per bot) | {standalone:.3} | {shared:.3} | {:.2}x |",
            shared / standalone
        );
    }
}

fn assert_shared_holds_less(fleet: &str, arms: &FleetRuns) {
    if arms[STANDALONE][0]["cards"].as_array().map_or(0, Vec::len) < 2 {
        return;
    }
    for pointer in [
        "/collected/used_heap_size",
        "/collected/total_physical_size",
    ] {
        let alone = median(&arms[STANDALONE], pointer);
        let pooled = median(&arms[SHARED], pointer);
        assert!(
            pooled < alone,
            "fleet {fleet}: the shared isolate holds {pooled} B of {pointer}, \
             the standalone isolates {alone} B"
        );
    }
}

/// The fleet's cards by name. `distinct` continues the gatherers with the
/// next loadable catalog cards in name order.
fn fleet_names(fleet: &str, library: &JsLibrary) -> Vec<String> {
    let names: Vec<&str> = match fleet {
        "one" => vec![GATHERERS[0]],
        "same" => vec![GATHERERS[0]; MIXED.len()],
        "mixed" => MIXED.to_vec(),
        "dense" => MIXED.repeat(5),
        "distinct" => {
            let mut loadable: Vec<&str> = library
                .cards()
                .iter()
                .filter(|card| card.source == ScriptSource::Catalog && card.unloadable.is_none())
                .map(|card| card.name.as_str())
                .filter(|name| !GATHERERS.contains(name))
                .collect();
            loadable.sort_unstable();
            GATHERERS
                .into_iter()
                .chain(loadable)
                .take(MIXED.len())
                .collect()
        }
        other => panic!("unknown fleet `{other}`"),
    };
    names.into_iter().map(str::to_string).collect()
}

/// Selected-account bank facts for the whole local bank catalog: some
/// catalog cards resolve a bank by name while their module evaluates.
fn bank_facts() -> Arc<api::named_banks::NamedBankFacts> {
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
    Arc::new(api::named_banks::NamedBankFacts::from_banks(banks))
}

/// The selected content every bot of a fleet runs against.
struct Content {
    game: Arc<api::game_data::SelectedGameData>,
    banks: Arc<api::named_banks::NamedBankFacts>,
}

/// Prepare one catalog card as a slot prepares it once for all of its runs.
fn prepare_card(
    library: &mut JsLibrary,
    cache: &JsCache,
    content: &Content,
    name: &str,
) -> TestCard {
    library
        .ensure_js(ScriptSource::Catalog, name)
        .unwrap_or_else(|error| panic!("{name}: transpile {error}"));
    let card = library
        .get(ScriptSource::Catalog, name)
        .cloned()
        .unwrap_or_else(|| panic!("{name}: not a catalog card"));
    let meta = CacheMeta {
        kind: ScriptKind::Compat,
        source: ScriptSource::Catalog,
        shape: Some(format!("{:?}", card.shape())),
    };
    let siblings = script_js::resolve_sibling_modules(&card.path, &card.origin, cache, meta)
        .unwrap_or_else(|error| panic!("{name}: siblings {error}"))
        .into_iter()
        .map(|(url, source)| (url, remap_catalog_imports(&source)))
        .collect();
    TestCard::prepare(
        &remap_catalog_imports(&card.js),
        card.shape(),
        siblings,
        Some(content.game.clone()),
        content.banks.clone(),
    )
    .unwrap_or_else(|error| panic!("{name}: prepare {error}"))
}

fn prepare_fleet(root: &Path, scratch: &Path, fleet: &str) -> (Vec<String>, Vec<TestCard>) {
    let mut library = catalogue_state::library(scratch.join("js-cache"));
    library
        .register_rs2b0t(root)
        .expect("register the rs2b0t catalog");
    let cache = JsCache::new(scratch.join("siblings"));
    let content = Content {
        game: api::game_data::for_revision(client::io::ClientRevision::R289)
            .expect("selected game data"),
        banks: bank_facts(),
    };
    let names = fleet_names(fleet, &library);
    let mut prepared: Vec<(&String, TestCard)> = Vec::new();
    let cards = names
        .iter()
        .map(|name| {
            if let Some((_, card)) = prepared.iter().find(|(known, _)| *known == name) {
                return card.clone();
            }
            let card = prepare_card(&mut library, &cache, &content, name);
            prepared.push((name, card.clone()));
            card
        })
        .collect();
    (names, cards)
}

/// This process's resident set in KiB, as `ps` reports it on Unix.
#[cfg(unix)]
fn rss_kb() -> u64 {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("run ps");
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("ps prints the resident set in KiB")
}

#[cfg(not(unix))]
fn rss_kb() -> u64 {
    0
}

fn wait_ready(isolate: &LoadIsolate) {
    let deadline = Instant::now() + SETUP_DEADLINE;
    loop {
        match isolate.poll_ready() {
            Ready::Ready => return,
            Ready::Failed(error) => panic!("isolate setup failed: {error}"),
            Ready::Pending if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_micros(50));
            }
            Ready::Pending => panic!("isolate setup timed out"),
        }
    }
}

/// A started fleet, kept alive while it is measured.
enum Fleet {
    Standalone(Vec<LoadIsolate>),
    Shared {
        pool: SharedV8Pool,
        _slots: Vec<V8ContextSlot>,
    },
}

impl Fleet {
    /// V8's account of the whole fleet, after a full collection when
    /// `collect` is set: the sum over its isolates.
    fn heap(&self, collect: bool) -> HeapUsage {
        match self {
            Self::Shared { pool, .. } if collect => pool.collect(),
            Self::Shared { pool, .. } => pool.heap(),
            Self::Standalone(isolates) => isolates
                .iter()
                .map(|isolate| {
                    isolate
                        .heap_usage_for_test(collect)
                        .expect("the isolate thread answers")
                })
                .reduce(|sum, heap| HeapUsage {
                    used_heap_size: sum.used_heap_size + heap.used_heap_size,
                    total_heap_size: sum.total_heap_size + heap.total_heap_size,
                    total_physical_size: sum.total_physical_size + heap.total_physical_size,
                    malloced_memory: sum.malloced_memory + heap.malloced_memory,
                    external_memory: sum.external_memory + heap.external_memory,
                    native_contexts: sum.native_contexts + heap.native_contexts,
                })
                .expect("the fleet has isolates"),
        }
    }
}

fn millis(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// Start every bot on an isolate thread of its own, one after the other or
/// (`together`) all at once. Returns the fleet and each bot's own start time,
/// where it has one.
fn start_standalone(cards: &[TestCard], together: bool) -> (Fleet, Vec<f64>) {
    let mut isolates = Vec::with_capacity(cards.len());
    let mut starts = Vec::new();
    for card in cards {
        let started = Instant::now();
        let isolate = LoadIsolate::spawn_test_card(card).expect("spawn the isolate thread");
        if !together {
            wait_ready(&isolate);
            starts.push(millis(started));
        }
        isolates.push(isolate);
    }
    isolates.iter().for_each(wait_ready);
    (Fleet::Standalone(isolates), starts)
}

/// Start every bot in a context of one isolate on this thread. The first
/// bot's start time includes creating the isolate.
fn start_shared(cards: &[TestCard]) -> (Fleet, Vec<f64>) {
    let mut started = Instant::now();
    let pool = SharedV8Pool::new(Some(HEAP_PER_BOT * cards.len())).expect("create the pool");
    let mut starts = Vec::with_capacity(cards.len());
    let slots = cards
        .iter()
        .map(|card| {
            let slot = pool.load_test_card(card).expect("load the card");
            starts.push(millis(started));
            started = Instant::now();
            slot
        })
        .collect();
    let fleet = Fleet::Shared {
        pool,
        _slots: slots,
    };
    (fleet, starts)
}

fn heap_json(heap: HeapUsage) -> Value {
    json!({
        "used_heap_size": heap.used_heap_size,
        "total_heap_size": heap.total_heap_size,
        "total_physical_size": heap.total_physical_size,
        "malloced_memory": heap.malloced_memory,
        "external_memory": heap.external_memory,
        "native_contexts": heap.native_contexts,
    })
}

/// The start times of one run. Bots started together have no time of their
/// own, only the fleet's wall clock.
fn start_json(starts: &[f64], wall_ms: f64) -> Value {
    let mut rest: Vec<f64> = starts.iter().skip(1).copied().collect();
    rest.sort_by(f64::total_cmp);
    json!({
        "per_bot_ms": starts,
        "first_ms": starts.first(),
        "rest_median_ms": rest.get(rest.len() / 2),
        "sum_ms": (!starts.is_empty()).then(|| starts.iter().sum::<f64>()),
        "wall_ms": wall_ms,
    })
}

fn child(spec: &str) {
    let (arm, fleet) = spec.split_once(':').expect("the child spec is arm:fleet");
    script_js::bootstrap_v8_platform().expect("bootstrap V8 on the child's main thread");
    let root = catalog_root().expect("the parent found the catalog");
    let scratch = std::env::temp_dir().join(format!("274bot-v8-pool-ab-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("create the catalog scratch directory");
    let (names, cards) = prepare_fleet(&root, &scratch, fleet);

    let base_kb = rss_kb();
    let started = Instant::now();
    let (running, starts) = match arm {
        "standalone" => start_standalone(&cards, false),
        "standalone-parallel" => start_standalone(&cards, true),
        "shared" => start_shared(&cards),
        other => panic!("unknown arm `{other}`"),
    };
    let wall_ms = millis(started);
    let loaded = running.heap(false);
    let loaded_kb = rss_kb().saturating_sub(base_kb);
    let collected = running.heap(true);
    let collected_kb = rss_kb().saturating_sub(base_kb);
    let row = json!({
        "arm": arm,
        "fleet": fleet,
        "cards": names,
        "rss_base_kb": base_kb,
        "rss_loaded_kb": loaded_kb,
        "rss_collected_kb": collected_kb,
        "loaded": heap_json(loaded),
        "collected": heap_json(collected),
        "start": start_json(&starts, wall_ms),
    });
    println!("{RESULT}{row}");
    drop(running);
    let _ = std::fs::remove_dir_all(&scratch);
}
