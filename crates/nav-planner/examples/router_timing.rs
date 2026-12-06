//! Local router gate: `cargo run --locked --release -p nav-planner --example router_timing`.
//! Reads BOT_NAV_PACK; hosted CI without it emits an explicit asset skip.
//! Each frozen case has one warmup, then three batches of eleven searches.
//! Nearest-rank p95 of eleven samples is the batch maximum; gating the median
//! of three batch p95 values drops one isolated slow batch. The overall
//! single-search maximum is reported separately and is not directly gated.
//! Decoding, fixture preparation and route validation are outside the clock.
//! The default band is worker-specific, not the release W4 interleaved A/B gate.

#[path = "router_timing/timing.rs"]
mod timing;

#[path = "router_timing/rich_state.rs"]
mod rich_state;

use nav_planner::transport::EdgeFacts;

use api::snapshot::WorldTile;
use nav_planner::router::{
    find_blocking_zones, find_first_with, find_many_with, find_with, FindOptions, Leg, Route,
    RouteError, RoutesToTargets, TargetError,
};
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use nav_planner::zones::ZoneExempt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Instant;

const BATCHES: usize = 3;
const ITERATIONS: usize = 11;
// Three quiet release runs on an Apple M4 Max, 2026-11-29: maximum and
// spread (max - min) of each case's median-of-batches p95, without padding.
// W4 MARGINAL accepts only an excess strictly smaller than that spread.
const CALIBRATED_BANDS: [timing::Band; 7] = [
    timing::Band {
        baseline_max_ms: 37.33275, // reachable_lumbridge_falador
        baseline_spread_ms: 0.7837079999999972,
    },
    timing::Band {
        baseline_max_ms: 340.07575, // bank_pick_all_stands
        baseline_spread_ms: 9.457042000000058,
    },
    timing::Band {
        baseline_max_ms: 6.514708, // radius_walk_candidates
        baseline_spread_ms: 0.48237499999999933,
    },
    timing::Band {
        baseline_max_ms: 41.6465, // teleports_on_real_state
        baseline_spread_ms: 3.1419169999999994,
    },
    timing::Band {
        baseline_max_ms: 90.28520800000001, // unreachable_fail_closed
        baseline_spread_ms: 2.862333000000021,
    },
    timing::Band {
        baseline_max_ms: 65.151167, // taverley_catherby_zones_l126
        baseline_spread_ms: 1.6362920000000045,
    },
    timing::Band {
        baseline_max_ms: 217.921875, // lumbridge_rellekka_refused_zones_l126
        baseline_spread_ms: 13.150291999999979,
    },
];
const REFERENCE_PACK_SHA256: &str =
    "2445d7b560fd9d4983e07f11bc9bfac70c543acc0162405759de5d9e04b3865c";

#[derive(Clone, Copy)]
enum Kind {
    Many,
    First,
    Unreachable,
}

struct Case<'a> {
    name: &'static str,
    from: WorldTile,
    targets: Vec<WorldTile>,
    options: FindOptions,
    state: &'a WorldState,
    kind: Kind,
}

#[derive(Debug, PartialEq)]
struct Outcome {
    reached: usize,
    refused: usize,
    ticks: f64,
    settled: usize,
}

fn tile(x: i32, z: i32, level: i32) -> WorldTile {
    WorldTile { x, z, level }
}

fn validate_route(route: &Route, from: WorldTile, to: WorldTile) -> Result<(), String> {
    if route.dest != to || !route.ticks.is_finite() || route.ticks < 0.0 {
        return Err("invalid route destination or cost".into());
    }
    let mut previous = from;
    for leg in &route.legs {
        match leg {
            Leg::Walk { tiles } => {
                if tiles.first() != Some(&previous) {
                    return Err("walk leg does not continue the route".into());
                }
                for &arrival in tiles.iter().skip(1) {
                    if (arrival.x - previous.x).abs() > 1
                        || (arrival.z - previous.z).abs() > 1
                        || arrival.level != previous.level
                    {
                        return Err("walk leg contains a non-adjacent step".into());
                    }
                    previous = arrival;
                }
            }
            Leg::Transport { edge } => previous = edge.to,
            Leg::Operate { .. } => {}
        }
    }
    if previous != to {
        return Err("route legs do not reach the destination".into());
    }
    Ok(())
}

fn run_case(world: &NavWorld, case: &Case<'_>) -> Result<(f64, Outcome), String> {
    match case.kind {
        Kind::First => first_case(world, case),
        Kind::Many | Kind::Unreachable => many_case(world, case),
    }
}

fn first_case(world: &NavWorld, case: &Case<'_>) -> Result<(f64, Outcome), String> {
    let started = Instant::now();
    let search = find_first_with(
        &world.collision,
        &world.graph,
        case.from,
        &case.targets,
        case.options,
        case.state,
    );
    let elapsed = started.elapsed();
    let route = search.route().map_err(|error| format!("{error:?}"))?;
    if !case.targets.contains(&route.dest) {
        return Err("first search reached a non-target".into());
    }
    validate_route(route, case.from, route.dest)?;
    let outcome = Outcome {
        reached: 1,
        refused: 0,
        ticks: route.ticks,
        settled: search.settled(),
    };
    Ok((elapsed.as_secs_f64() * 1000.0, outcome))
}

fn many_case(world: &NavWorld, case: &Case<'_>) -> Result<(f64, Outcome), String> {
    let started = Instant::now();
    let search = find_many_with(
        &world.collision,
        &world.graph,
        case.from,
        &case.targets,
        case.options,
        case.state,
    );
    let elapsed = started.elapsed();
    if !search.complete() || search.results().len() != case.targets.len() {
        return Err("incomplete many-target search".into());
    }
    let mut outcome = Outcome {
        reached: 0,
        refused: 0,
        ticks: 0.0,
        settled: 0,
    };
    settle_many_results(&search, case, &mut outcome)?;
    if matches!(case.kind, Kind::Unreachable) {
        if outcome.reached != 0 || outcome.refused != case.targets.len() {
            return Err("unreachable goal was not refused with NoPath".into());
        }
    } else if outcome.reached == 0 {
        return Err("no representative target is reachable".into());
    }
    Ok((elapsed.as_secs_f64() * 1000.0, outcome))
}

fn settle_many_results(
    search: &RoutesToTargets<'_>,
    case: &Case<'_>,
    outcome: &mut Outcome,
) -> Result<(), String> {
    for (index, result) in search.results().iter().enumerate() {
        match result {
            Ok(cost) => {
                let route = search.route(index).map_err(|error| format!("{error:?}"))?;
                validate_route(&route, case.from, case.targets[index])?;
                if cost.ticks != route.ticks {
                    return Err("route cost differs from settled cost".into());
                }
                outcome.reached += 1;
                outcome.ticks += cost.ticks;
            }
            Err(TargetError::NoPath) => outcome.refused += 1,
            Err(error) => return Err(format!("unexpected search refusal: {error:?}")),
        }
    }
    outcome.settled = search.settled();
    Ok(())
}

fn corpus<'a>(
    world: &NavWorld,
    empty: &'a WorldState,
    rich: &'a WorldState,
) -> Result<Vec<Case<'a>>, String> {
    let free = FindOptions {
        zones: ZoneExempt::all(),
        ..FindOptions::default()
    };
    let banks = corpus_banks(world)?;
    if world.graph.zones.is_none() {
        return Err("corpus requires bank stands and zone facts".into());
    }
    let radius = corpus_radius(world)?;
    let from = tile(3222, 3218, 0);
    let blocked = find_blocked_goal(world, from)?;
    let single = |name, from, to, options, state, kind| Case {
        name,
        from,
        targets: vec![to],
        options,
        state,
        kind,
    };
    Ok(vec![
        single(
            "reachable_lumbridge_falador",
            from,
            tile(2965, 3379, 0),
            free,
            empty,
            Kind::Many,
        ),
        Case {
            name: "bank_pick_all_stands",
            from: tile(3016, 9840, 0),
            targets: banks,
            options: free,
            state: rich,
            kind: Kind::Many,
        },
        Case {
            name: "radius_walk_candidates",
            from: tile(2615, 3332, 0),
            targets: radius,
            options: free,
            state: rich,
            kind: Kind::First,
        },
        single(
            "teleports_on_real_state",
            from,
            tile(2817, 3443, 0),
            FindOptions {
                allow_teleports: true,
                ..free
            },
            rich,
            Kind::Many,
        ),
        single(
            "unreachable_fail_closed",
            from,
            blocked,
            free,
            empty,
            Kind::Unreachable,
        ),
        single(
            "taverley_catherby_zones_l126",
            tile(2895, 3450, 0),
            tile(2809, 3440, 0),
            FindOptions::default(),
            rich,
            Kind::Many,
        ),
        single(
            "lumbridge_rellekka_refused_zones_l126",
            from,
            tile(2664, 3664, 0),
            FindOptions::default(),
            rich,
            Kind::Unreachable,
        ),
    ])
}

fn corpus_banks(world: &NavWorld) -> Result<Vec<WorldTile>, String> {
    let banks: Vec<_> = world
        .named_bank_facts()
        .ok_or("named bank facts are not bound")?
        .banks()
        .iter()
        .filter(|bank| bank.routable)
        .map(|bank| bank.tile)
        .collect();
    if banks.is_empty() {
        return Err("corpus requires bank stands and zone facts".into());
    }
    Ok(banks)
}

fn corpus_radius(world: &NavWorld) -> Result<Vec<WorldTile>, String> {
    let mut radius = Vec::new();
    for x in 2543..=2563 {
        for z in 3396..=3416 {
            let candidate = tile(x, z, 0);
            if world.collision.standable(candidate) {
                radius.push(candidate);
            }
        }
    }
    if radius.is_empty() {
        return Err("corpus radius has no standable targets".into());
    }
    Ok(radius)
}

fn find_blocked_goal(world: &NavWorld, from: WorldTile) -> Result<WorldTile, String> {
    for dx in 0..100 {
        for dz in 0..100 {
            let candidate = tile(from.x + dx, from.z + dz, 0);
            if world.collision.standable(candidate) {
                continue;
            }
            let reachable = world
                .graph
                .edges()
                .chain(world.graph.teleports())
                .any(|edge| edge.to() == candidate);
            if !reachable {
                return Ok(candidate);
            }
        }
    }
    Err("no pack-proven unreachable goal near the corpus origin".into())
}

fn validate_oracles(world: &NavWorld, cases: &[Case<'_>]) -> Result<(), String> {
    // Bank many-target costs must agree with independent single-target searches.
    let bank = &cases[1];
    let many = find_many_with(
        &world.collision,
        &world.graph,
        bank.from,
        &bank.targets,
        bank.options,
        bank.state,
    );
    for (result, &target) in many.results().iter().zip(&bank.targets) {
        let single = find_with(
            &world.collision,
            &world.graph,
            bank.from,
            target,
            bank.options,
            bank.state,
        );
        match (result, single) {
            (Ok(cost), Ok(route)) if cost.ticks == route.ticks => {}
            (Err(TargetError::NoPath), Err(RouteError::NoPath)) => {}
            _ => return Err("bank many-target and single-target costs disagree".into()),
        }
    }
    let refusal = &cases[6];
    let blockers = find_blocking_zones(
        nav_planner::router::SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: refusal.state,
            avoid: &[],
        },
        refusal.from,
        refusal.targets[0],
        refusal.options,
    )
    .filter(|keys| !keys.is_empty())
    .ok_or("zone refusal lacks a blocking witness")?;
    let lifted = find_with(
        &world.collision,
        &world.graph,
        refusal.from,
        refusal.targets[0],
        FindOptions {
            zones: ZoneExempt::named(&blockers).map_err(|error| error.to_string())?,
            ..refusal.options
        },
        refusal.state,
    )
    .map_err(|error| format!("zone witness did not lift refusal: {error:?}"))?;
    validate_route(&lifted, refusal.from, refusal.targets[0])
}

fn pack_identity(path: &Path) -> Result<Value, String> {
    let mut file = File::open(path).map_err(|error| format!("open pack: {error}"))?;
    let bytes = file.metadata().map_err(|error| error.to_string())?.len();
    let mut digest = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(json!({"path": path, "sha256": format!("{:x}", digest.finalize()), "bytes": bytes}))
}

fn run(receipt: &mut Value) -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let ceiling = parse_ceiling(&mut args)?;
    receipt["ceiling_source"] = json!(if ceiling.is_some() {
        "override"
    } else {
        "calibrated"
    });
    receipt["max_p95_override_ms"] = json!(ceiling);
    let Some(path) = pack_path(receipt)? else {
        return Ok(());
    };
    receipt["pack"] = pack_identity(&path)?;
    if receipt["pack"]["sha256"].as_str() != Some(REFERENCE_PACK_SHA256) {
        return Err("pack differs from the reference used to calibrate this timing band".into());
    }
    if cfg!(debug_assertions) {
        return Err("router timing requires --release for a comparable band".into());
    }
    let world = NavWorld::load_pack(&path).map_err(|error| format!("load pack: {error}"))?;
    let data = api::game_data::for_revision(client::io::ClientRevision::R289)
        .map_err(|error| error.to_string())?;
    world.bind_named_bank_facts(&data).map_err(str::to_owned)?;
    let empty = WorldState::empty();
    let rich = rich_state::rich_state();
    let cases = corpus(&world, &empty, &rich)?;
    validate_oracles(&world, &cases)?;
    receipt["route_count"] = json!(cases.len());
    let (summaries, verdict) = measure_all(&world, &cases, ceiling)?;
    record_aggregate_totals(receipt, &summaries);
    receipt["cases"] = json!(summaries);
    receipt["verdict"] = json!(verdict);
    if verdict == timing::Verdict::Fail {
        return Err("router timing ceiling exceeded".into());
    }
    Ok(())
}

fn measure_all(
    world: &NavWorld,
    cases: &[Case<'_>],
    ceiling: Option<f64>,
) -> Result<(Vec<Value>, timing::Verdict), String> {
    let mut summaries = Vec::with_capacity(cases.len());
    let mut verdict = timing::Verdict::Pass;
    for (case, calibrated) in cases.iter().zip(CALIBRATED_BANDS) {
        let (summary, case_verdict) = measure_band(world, case, calibrated, ceiling)?;
        verdict = verdict.max(case_verdict);
        summaries.push(summary);
    }
    Ok((summaries, verdict))
}

fn record_aggregate_totals(receipt: &mut Value, summaries: &[Value]) {
    receipt["median_ms"] = json!(summaries
        .iter()
        .filter_map(|case| case["timing"]["median_ms"].as_f64())
        .fold(0.0, f64::max));
    receipt["p95_ms"] = json!(summaries
        .iter()
        .filter_map(|case| case["timing"]["p95_ms"].as_f64())
        .fold(0.0, f64::max));
    receipt["max_ms"] = json!(summaries
        .iter()
        .filter_map(|case| case["timing"]["max_ms"].as_f64())
        .fold(0.0, f64::max));
}

fn parse_ceiling(args: &mut impl Iterator<Item = String>) -> Result<Option<f64>, String> {
    let mut ceiling = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-p95-ms" => {
                ceiling = Some(timing::parse_ceiling(
                    &args.next().ok_or("--max-p95-ms needs a value")?,
                )?)
            }
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    Ok(ceiling)
}

fn pack_path(receipt: &mut Value) -> Result<Option<std::path::PathBuf>, String> {
    // A configured pack must never become a hosted skip, even if it is missing.
    match std::env::var_os("BOT_NAV_PACK") {
        Some(path) => {
            if path.is_empty() {
                return Err("BOT_NAV_PACK is configured but empty".into());
            }
            Ok(Some(std::path::PathBuf::from(path)))
        }
        None => {
            if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
                return Err("BOT_NAV_PACK is unset; configure a local revision-289 pack".into());
            }
            eprintln!("Skipping router timing pack: BOT_NAV_PACK is unset (GITHUB_ACTIONS=true)");
            receipt["verdict"] = json!("skip");
            receipt["reason"] = json!("BOT_NAV_PACK is unset; no hosted local asset");
            Ok(None)
        }
    }
}

fn measure_band(
    world: &NavWorld,
    case: &Case<'_>,
    calibrated: timing::Band,
    ceiling: Option<f64>,
) -> Result<(Value, timing::Verdict), String> {
    let (_, expected) = run_case(world, case).map_err(|error| format!("{}: {error}", case.name))?;
    let mut batches = Vec::with_capacity(BATCHES);
    for _ in 0..BATCHES {
        let mut samples = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let (ms, outcome) =
                run_case(world, case).map_err(|error| format!("{}: {error}", case.name))?;
            if outcome != expected {
                return Err(format!("{}: route outcome changed after warmup", case.name));
            }
            samples.push(ms);
        }
        batches.push(samples);
    }
    let summary = timing::summarize(&batches);
    let band = ceiling.map_or(calibrated, timing::Band::strict);
    let case_verdict = band.verdict(summary.p95_ms);
    let row = json!({"name": case.name, "target_count": case.targets.len(), "reached": expected.reached,
        "refused": expected.refused, "settled": expected.settled, "timing": summary,
        "baseline_max_ms": calibrated.baseline_max_ms, "baseline_spread_ms": calibrated.baseline_spread_ms,
        "max_p95_ms": band.baseline_max_ms, "spread_ms": band.baseline_spread_ms,
        "verdict": case_verdict, "samples_ms": batches});
    Ok((row, case_verdict))
}

fn main() -> std::process::ExitCode {
    let mut receipt = json!({"schema": "274bot-router-timing-v1", "revision": 289,
        "verdict": "fail", "pack": null, "route_count": 0, "median_ms": null, "p95_ms": null, "max_ms": null,
        "ceiling_source": "calibrated", "max_p95_override_ms": null,
        "warmup_searches_per_case": 1, "batches": BATCHES, "searches_per_batch": ITERATIONS,
        "aggregation": "per-case median of 3 batch medians/p95; nearest-rank p95 of 11 is batch maximum; one isolated slow batch is dropped; top-level worst case; overall max is not directly gated"});
    let result = run(&mut receipt);
    if let Err(error) = &result {
        receipt["reason"] = json!(error);
        eprintln!("router timing: {error}");
    }
    println!("{receipt}");
    if result.is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
