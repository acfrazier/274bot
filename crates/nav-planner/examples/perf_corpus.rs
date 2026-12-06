//! Find-only 289 navigation corpus for the release performance receipt.
//!
//! Pack decoding happens once before any timed case. Each case discloses its
//! first (cold-search) duration separately from warm repetitions. Search
//! scratch is reported as allocated entry capacities, not invented byte
//! precision for `HashMap` buckets.
//! This example only measures: it asserts nothing about route content. The
//! corpus's correctness invariants run in `nav-planner`'s unit tests
//! (`src/perf_corpus_tests.rs`).
//! `NAV_PERF_COUNTERS_ONLY=1` disables every clock read and reports only
//! deterministic outcomes, settled nodes and scratch capacities.

use api::snapshot::WorldTile;
use nav_planner::router::{
    find_blocking_zones, find_first_with, find_many_with, FindOptions, SearchCapacities,
    TargetCost, TargetError,
};
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use nav_planner::zones::{ZoneExempt, ZoneKey, ZoneTable};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[path = "router_timing/rich_state.rs"]
mod rich_state;
use rich_state::rich_state;
#[path = "router_timing/live_state.rs"]
mod live_state;
use live_state::live_state;

#[derive(Clone, Copy, Default)]
struct PeakScratch {
    distances: usize,
    predecessors: usize,
    settled: usize,
    heap: usize,
    reverse: usize,
    reverse_queue: usize,
    zone_mask_words: usize,
}

impl PeakScratch {
    fn observe(&mut self, value: SearchCapacities) {
        self.distances = self.distances.max(value.distances);
        self.predecessors = self.predecessors.max(value.predecessors);
        self.settled = self.settled.max(value.settled);
        self.heap = self.heap.max(value.heap);
        self.reverse = self.reverse.max(value.reverse);
        self.reverse_queue = self.reverse_queue.max(value.reverse_queue);
        self.zone_mask_words = self.zone_mask_words.max(value.zone_mask_words);
    }

    fn to_json(self) -> Value {
        json!({
            "unit": "allocated_entry_capacity",
            "distances": self.distances,
            "predecessors": self.predecessors,
            "settled": self.settled,
            "heap": self.heap,
            "reverse": self.reverse,
            "reverse_queue": self.reverse_queue,
            "zone_mask_words": self.zone_mask_words,
            "sum_entries": self.distances + self.predecessors + self.settled
                + self.heap + self.reverse + self.reverse_queue + self.zone_mask_words,
        })
    }
}

struct Observation {
    outcome: String,
    settled: usize,
    scratch: SearchCapacities,
}

fn tile(x: i32, z: i32, level: i32) -> WorldTile {
    WorldTile { x, z, level }
}

fn percentile(sorted: &[f64], percentile: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let index = ((sorted.len() as f64 * percentile).ceil() as usize).saturating_sub(1);
    Some(sorted[index])
}

fn counters_only() -> bool {
    std::env::var("NAV_PERF_COUNTERS_ONLY").as_deref() == Ok("1")
}

fn measure_case(name: &str, iterations: usize, mut run: impl FnMut() -> Observation) -> Value {
    let timed = !counters_only();
    let mut times_ms = Vec::with_capacity(if timed { iterations } else { 0 });
    let mut outcomes = Vec::with_capacity(iterations);
    let mut settled_peak = 0usize;
    let mut scratch = PeakScratch::default();
    for _ in 0..iterations {
        let started = timed.then(Instant::now);
        let observation = run();
        if let Some(started) = started {
            times_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        outcomes.push(observation.outcome);
        settled_peak = settled_peak.max(observation.settled);
        scratch.observe(observation.scratch);
    }
    let cold_ms = times_ms.first().copied();
    let mut warm_ms = times_ms.get(1..).unwrap_or(&[]).to_vec();
    warm_ms.sort_by(f64::total_cmp);
    json!({
        "name": name,
        "iterations": iterations,
        "cold_find_ms": cold_ms,
        "warm_find_ms": {
            "p50": percentile(&warm_ms, 0.50),
            "p95": percentile(&warm_ms, 0.95),
            "samples": warm_ms.len(),
        },
        "outcomes": outcomes,
        "peak_settled_nodes": settled_peak,
        "peak_scratch": scratch.to_json(),
    })
}

fn parse_args() -> Result<(PathBuf, usize), String> {
    let mut args = std::env::args().skip(1);
    let mut pack = None;
    let mut iterations = 11usize;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pack" => pack = Some(PathBuf::from(args.next().ok_or("--pack needs a path")?)),
            "--iterations" => {
                iterations = args
                    .next()
                    .ok_or("--iterations needs a value")?
                    .parse()
                    .map_err(|_| "invalid --iterations")?;
                if iterations < 2 {
                    return Err("--iterations must be at least 2".into());
                }
            }
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    Ok((pack.ok_or("--pack is required")?, iterations))
}

struct QuerySpec<'a> {
    world: &'a NavWorld,
    from: WorldTile,
    targets: &'a [WorldTile],
    opts: FindOptions,
    state: &'a WorldState,
}

fn many_result_case(iterations: usize, name: &str, spec: QuerySpec<'_>) -> Value {
    measure_case(name, iterations, || {
        let search = find_many_with(
            &spec.world.collision,
            &spec.world.graph,
            spec.from,
            spec.targets,
            spec.opts,
            spec.state,
        );
        Observation {
            outcome: format!("{:?}", search.results()[0]),
            settled: search.settled(),
            scratch: search.scratch_capacities(),
        }
    })
}

fn bank_case(
    world: &NavWorld,
    iterations: usize,
    name: &str,
    bank_targets: &[WorldTile],
    opts: FindOptions,
    state: &WorldState,
) -> Value {
    measure_case(name, iterations, || {
        let search = find_many_with(
            &world.collision,
            &world.graph,
            tile(3016, 9840, 0),
            bank_targets,
            opts,
            state,
        );
        let reached = count_reached(search.results());
        Observation {
            outcome: format!("reached:{reached}/{}", bank_targets.len()),
            settled: search.settled(),
            scratch: search.scratch_capacities(),
        }
    })
}

fn bank_zones_case(
    world: &NavWorld,
    iterations: usize,
    name: &str,
    bank_targets: &[WorldTile],
    state: &WorldState,
) -> Value {
    measure_case(name, iterations, || {
        let search = find_many_with(
            &world.collision,
            &world.graph,
            tile(3016, 9840, 0),
            bank_targets,
            FindOptions::default(),
            state,
        );
        let reached = count_reached(search.results());
        Observation {
            outcome: format!(
                "reached:{reached}/{} partitions:{}",
                bank_targets.len(),
                search.completion_partitions()
            ),
            settled: search.settled(),
            scratch: search.scratch_capacities(),
        }
    })
}

fn radius_case(
    world: &NavWorld,
    iterations: usize,
    name: &str,
    radius_targets: &[WorldTile],
    opts: FindOptions,
    state: &WorldState,
) -> Value {
    measure_case(name, iterations, || {
        let search = find_first_with(
            &world.collision,
            &world.graph,
            tile(2615, 3332, 0),
            radius_targets,
            opts,
            state,
        );
        Observation {
            outcome: format!("{:?}", search.route().map(|route| route.dest)),
            settled: search.settled(),
            scratch: search.scratch_capacities(),
        }
    })
}

fn refusal_witness_case(world: &NavWorld, iterations: usize, state: &WorldState) -> Value {
    measure_case("lumbridge_rellekka_refused_zones_l126", iterations, || {
        let from = tile(3222, 3218, 0);
        let to = tile(2664, 3664, 0);
        let search = find_first_with(
            &world.collision,
            &world.graph,
            from,
            &[to],
            FindOptions::default(),
            state,
        );
        // Correctness of the refusal and its witness is held by
        // `perf_corpus_tests` in the nav-planner test lane; this case
        // only records what the search reported.
        let refusal = search.route().err();
        let blocked = find_blocking_zones(
            nav_planner::router::SearchEnv {
                collision: &world.collision,
                graph: &world.graph,
                state,
                avoid: &[],
            },
            from,
            to,
            FindOptions::default(),
        );
        let names = blocked_zone_names(&blocked, world.graph.zones.as_ref());
        Observation {
            outcome: format!("{refusal:?} blocked:{names:?}"),
            settled: search.settled(),
            scratch: search.scratch_capacities(),
        }
    })
}

fn taverley_case(world: &NavWorld, iterations: usize, state: &WorldState) -> Value {
    measure_case("taverley_catherby_zones_l126", iterations, || {
        let target = [tile(2809, 3440, 0)];
        let search = find_many_with(
            &world.collision,
            &world.graph,
            tile(2895, 3450, 0),
            &target,
            FindOptions::default(),
            state,
        );
        // Route length is reported, not asserted: the monotone-in-
        // permissions invariant lives in `perf_corpus_tests`.
        let tiles = search.route(0).ok().map(route_tile_count);
        Observation {
            outcome: format!("{:?} tiles:{tiles:?}", search.results()[0]),
            settled: search.settled(),
            scratch: search.scratch_capacities(),
        }
    })
}

fn route_tile_count(route: nav_planner::router::Route) -> usize {
    route
        .legs
        .iter()
        .map(|leg| match leg {
            nav_planner::router::Leg::Walk { tiles } => tiles.len(),
            nav_planner::router::Leg::Transport { .. } => 1,
            nav_planner::router::Leg::Operate { .. } => 0,
        })
        .sum::<usize>()
}

fn count_reached(results: &[Result<TargetCost, TargetError>]) -> usize {
    results.iter().filter(|result| result.is_ok()).count()
}

fn blocked_zone_names(blocked: &Option<Vec<ZoneKey>>, zones: Option<&ZoneTable>) -> Vec<String> {
    let mut names: Vec<_> = match (blocked, zones) {
        (Some(keys), Some(table)) => keys.iter().map(|&key| table.name(key)).collect(),
        _ => Vec::new(),
    };
    names.sort_unstable();
    names
}

fn danger_cases(
    world: &NavWorld,
    iterations: usize,
    legacy: FindOptions,
    empty: &WorldState,
    low: &WorldState,
    live: &WorldState,
) -> Vec<Value> {
    let mut zone_cases = Vec::new();
    for (name, from, to, opts, state) in [
        (
            "danger_live_off",
            tile(2809, 3441, 0),
            tile(3103, 3163, 2),
            FindOptions::default(),
            live,
        ),
        (
            "danger_live_grant",
            tile(2809, 3441, 0),
            tile(3103, 3163, 2),
            legacy,
            live,
        ),
        (
            "falador_lumbridge_zones_l3",
            tile(2965, 3379, 0),
            tile(3222, 3218, 0),
            FindOptions::default(),
            low,
        ),
        (
            "deep_zone_goal_teles_off",
            tile(2895, 3450, 0),
            tile(2852, 3493, 0),
            FindOptions::default(),
            low,
        ),
        (
            "deep_zone_goal_teles_on",
            tile(2895, 3450, 0),
            tile(2852, 3493, 0),
            FindOptions {
                allow_teleports: true,
                ..FindOptions::default()
            },
            low,
        ),
        (
            "all_off_control",
            tile(3222, 3218, 0),
            tile(2965, 3379, 0),
            FindOptions::default(),
            empty,
        ),
    ] {
        zone_cases.push(measure_case(name, iterations, || {
            let search = find_first_with(&world.collision, &world.graph, from, &[to], opts, state);
            Observation {
                outcome: format!(
                    "{:?}",
                    search.route().map(|route| (route.dest, route.ticks))
                ),
                settled: search.settled(),
                scratch: search.scratch_capacities(),
            }
        }));
    }
    zone_cases
}

struct ZoneCorpus<'a> {
    world: &'a NavWorld,
    iterations: usize,
    rich: &'a WorldState,
    low: &'a WorldState,
    bank_targets: &'a [WorldTile],
    radius_targets: &'a [WorldTile],
    reachable_target: &'a [WorldTile],
}

fn zone_cases(corpus: ZoneCorpus<'_>) -> Vec<Value> {
    let mut cases = Vec::new();
    for level in [126, 3] {
        let mut state = rich_state();
        state.combat_level = Some(level);
        cases.push(many_result_case(
            corpus.iterations,
            &format!("reachable_lumbridge_falador_zones_l{level}"),
            QuerySpec {
                world: corpus.world,
                from: tile(3222, 3218, 0),
                targets: corpus.reachable_target,
                opts: FindOptions::default(),
                state: &state,
            },
        ));
    }
    cases.push(bank_zones_case(
        corpus.world,
        corpus.iterations,
        "bank_pick_all_stands_zones_l3",
        corpus.bank_targets,
        corpus.low,
    ));
    cases.push(radius_case(
        corpus.world,
        corpus.iterations,
        "radius_walk_candidates_zones_l3",
        corpus.radius_targets,
        FindOptions::default(),
        corpus.low,
    ));
    cases.push(refusal_witness_case(
        corpus.world,
        corpus.iterations,
        corpus.rich,
    ));
    cases.push(taverley_case(corpus.world, corpus.iterations, corpus.rich));
    cases
}

fn legacy_options() -> FindOptions {
    FindOptions {
        zones: ZoneExempt::all(),
        ..FindOptions::default()
    }
}

fn load_world(pack: &Path) -> Result<NavWorld, String> {
    NavWorld::load_pack(pack).map_err(|error| format!("load pack: {error:?}"))
}

fn bind_bank_facts(world: &mut NavWorld) -> Result<(), String> {
    let game_data = api::game_data::for_revision(client::io::ClientRevision::R289)
        .map_err(|error| format!("game data: {error}"))?;
    world
        .bind_named_bank_facts(&game_data)
        .map_err(|error| format!("bind named bank facts: {error:?}"))
}

fn bank_targets(world: &NavWorld) -> Result<Vec<WorldTile>, String> {
    let targets: Vec<_> = world
        .named_bank_facts()
        .ok_or("named bank facts unavailable after binding")?
        .banks()
        .iter()
        .filter(|bank| bank.routable)
        .map(|bank| bank.tile)
        .collect();
    if targets.is_empty() {
        return Err("289 corpus has no routable bank stands".into());
    }
    Ok(targets)
}

fn radius_targets(world: &NavWorld) -> Vec<WorldTile> {
    let center = tile(2553, 3406, 0);
    let mut targets = Vec::new();
    for x in center.x - 10..=center.x + 10 {
        for z in center.z - 10..=center.z + 10 {
            let candidate = tile(x, z, 0);
            if world.collision.standable(candidate) {
                targets.push(candidate);
            }
        }
    }
    targets
}

fn low_state(rich: &WorldState) -> WorldState {
    let mut low = rich.clone();
    low.combat_level = Some(3);
    low
}

fn print_receipt(pack: PathBuf, decode_ms: Option<f64>, cases: Vec<Value>) {
    println!(
        "{}",
        json!({
            "schema": "274bot-nav-perf-v2",
            "revision": 289,
            "pack": pack,
            "pack_decode_ms_excluded_from_find": decode_ms,
            "cold_warm_disclosure": "first search per case is cold; p50/p95 use subsequent searches on the same decoded world",
            "cases": cases,
        })
    );
}

struct FloorCorpus<'a> {
    world: &'a NavWorld,
    iterations: usize,
    empty: &'a WorldState,
    rich: &'a WorldState,
    legacy: FindOptions,
    bank_targets: &'a [WorldTile],
    radius_targets: &'a [WorldTile],
    reachable_target: &'a [WorldTile],
}

fn floor_cases(corpus: FloorCorpus<'_>) -> Vec<Value> {
    let reachable = many_result_case(
        corpus.iterations,
        "reachable_lumbridge_falador",
        QuerySpec {
            world: corpus.world,
            from: tile(3222, 3218, 0),
            targets: corpus.reachable_target,
            opts: corpus.legacy,
            state: corpus.empty,
        },
    );
    let bank_pick = bank_case(
        corpus.world,
        corpus.iterations,
        "bank_pick_all_stands",
        corpus.bank_targets,
        corpus.legacy,
        corpus.rich,
    );
    let radius = radius_case(
        corpus.world,
        corpus.iterations,
        "radius_walk_candidates",
        corpus.radius_targets,
        corpus.legacy,
        corpus.rich,
    );
    let teleport_target = [tile(2817, 3443, 0)];
    let teleport = many_result_case(
        corpus.iterations,
        "teleports_on_real_state",
        QuerySpec {
            world: corpus.world,
            from: tile(3222, 3218, 0),
            targets: &teleport_target,
            opts: FindOptions {
                allow_teleports: true,
                ..corpus.legacy
            },
            state: corpus.rich,
        },
    );
    let unreachable_target = [tile(2817, 3443, 0)];
    let unreachable = many_result_case(
        corpus.iterations,
        "unreachable_fail_closed",
        QuerySpec {
            world: corpus.world,
            from: tile(3222, 3218, 0),
            targets: &unreachable_target,
            opts: corpus.legacy,
            state: corpus.empty,
        },
    );
    vec![reachable, bank_pick, radius, teleport, unreachable]
}

fn main() -> Result<(), String> {
    let (pack, iterations) = parse_args()?;
    let decode_started = (!counters_only()).then(Instant::now);
    let mut world = load_world(&pack)?;
    let decode_ms = decode_started.map(|started| started.elapsed().as_secs_f64() * 1000.0);
    bind_bank_facts(&mut world)?;
    // The original FLOOR corpus predates zone policy. Keep those five
    // controls zone-free rather than using a danger grant as a bypass.
    let zones = world.graph.zones.take();
    let empty = WorldState::empty();
    let rich = rich_state();
    let legacy = legacy_options();
    let bank_targets = bank_targets(&world)?;
    let radius_targets = radius_targets(&world);
    let reachable_target = [tile(2965, 3379, 0)];
    let mut cases = floor_cases(FloorCorpus {
        world: &world,
        iterations,
        empty: &empty,
        rich: &rich,
        legacy,
        bank_targets: &bank_targets,
        radius_targets: &radius_targets,
        reachable_target: &reachable_target,
    });
    world.graph.zones = zones;
    let low = low_state(&rich);
    let mut zone_cases = zone_cases(ZoneCorpus {
        world: &world,
        iterations,
        rich: &rich,
        low: &low,
        bank_targets: &bank_targets,
        radius_targets: &radius_targets,
        reachable_target: &reachable_target,
    });
    zone_cases.extend(danger_cases(
        &world,
        iterations,
        legacy,
        &empty,
        &low,
        &live_state(),
    ));
    cases.extend(zone_cases);
    print_receipt(pack, decode_ms, cases);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::percentile;

    #[test]
    fn percentile_uses_nearest_rank() {
        let samples: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(percentile(&samples, 0.50), Some(5.0));
        assert_eq!(percentile(&samples, 0.95), Some(10.0));
        assert_eq!(percentile(&samples, 1.0), Some(10.0));
        assert_eq!(percentile(&[], 0.50), None);
    }
}
