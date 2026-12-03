use super::*;
use api::{named_banks::BankPreferences, WorldTile};
use nav_planner::{
    movement::step_ok,
    router::{find_first_with, Leg},
    transport::{EdgeFacts, TransportKind},
    world_state::WorldState,
};
use std::time::Instant;

const RESET: WorldTile = tile(2712, 3707);

const fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn fixture_state() -> WorldState {
    WorldState {
        combat_level: Some(36),
        map_members: true,
        inventory_ready: true,
        equipment_ready: true,
        stats: (7..21).map(|skill| (skill, 99)).collect(),
        quests: [
            "Prince Ali Rescue",
            "Rune Mysteries",
            "Lost City",
            "Shilo Village",
            "Tree Gnome Village",
            "The Grand Tree",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        ..WorldState::empty()
    }
}

fn input(pos: WorldTile, poison: PoisonState) -> RiskInput {
    let mut input = RiskInput::default();
    input.pos = pos;
    input.hp = 99;
    input.hp_max = 99;
    input.prayer = 43;
    input.prayer_base = 43;
    input.defence = 1;
    input.combat = Some(36);
    input.poison = poison;
    input.tick = 100;
    input.set_map_members(true);
    input.set_missing_facts(false);
    input.set_unattributed(false);
    input.set_input_locked(false);
    input.set_overflow(false);
    input
}

#[test]
#[ignore = "manual WF admission timing on the active revision-289 pack"]
fn s2b_admission_route_and_publication_microbenchmarks() {
    let path = api::test_support::local_asset_path("BOT_NAV_PACK", "", "revision 289 nav pack")
        .expect("set BOT_NAV_PACK to the revision-289 reference pack");
    let world = NavWorld::load_pack(&path).expect("load revision-289 nav pack");
    let (combat, _) = condition_tables(&world).expect("selected combat tables");
    world
        .bind_named_bank_facts(combat.selected())
        .expect("bind named banks");
    let decision = crate::DangerLevel::Never.decide(Default::default(), Default::default(), true);
    let options = FindOptions {
        zones: decision.zones(),
        ..FindOptions::default()
    };
    let state = fixture_state();
    let banks = world
        .named_bank_facts()
        .expect("named bank facts")
        .banks()
        .iter()
        .filter(|bank| {
            bank.routable
                && bank.eligible(
                    |skill| Some(if [0, 2, 3].contains(&skill) { 40 } else { 1 }),
                    |_| false,
                    BankPreferences::default(),
                )
        })
        .map(|bank| bank.tile)
        .collect::<Vec<_>>();
    assert!(!banks.is_empty(), "Q1 must retain its eligible-bank roster");
    let armed_route = find_first_with(
        &world.collision,
        &world.graph,
        RESET,
        &banks,
        options,
        &state,
    )
    .into_route()
    .expect("Q1 bank First route");
    // Exercise a full poison period on each side of a real, bounded hop.
    // Unlike a slashable web, a ladder has no unbounded repeat clock.
    let step_off = |from: WorldTile| {
        [(1, 0), (0, 1), (-1, 0), (0, -1)]
            .into_iter()
            .find_map(|(dx, dz)| {
                let to = WorldTile {
                    x: from.x + dx,
                    z: from.z + dz,
                    ..from
                };
                (step_ok(&world.collision, from, (dx, dz))
                    && step_ok(&world.collision, to, (-dx, -dz)))
                .then_some(to)
            })
    };
    let (hop, takeoff, phase_start, after) = world
        .graph
        .edges()
        .find_map(|edge| {
            let takeoff = edge.takeoff().unwrap_or_else(|| edge.at());
            if edge.kind() != TransportKind::Ladder
                || edge.player_delta().is_some()
                || !world.graph.rows_at(takeoff).any(|row| row == edge.row())
            {
                return None;
            }
            Some((edge, takeoff, step_off(takeoff)?, step_off(edge.to())?))
        })
        .expect("the active pack has a bounded ladder with walkable approaches");
    let before: Vec<_> = [phase_start, takeoff]
        .into_iter()
        .cycle()
        .take(62)
        .collect();
    let landed: Vec<_> = [hop.to(), after].into_iter().cycle().take(61).collect();
    let phase_route = Route {
        ticks: (before.len() + landed.len() - 2) as f64 * 0.5 + f64::from(hop.ticks()),
        legs: vec![
            Leg::Walk { tiles: before },
            Leg::Transport {
                edge: Box::new(hop.to_owned()),
            },
            Leg::Walk { tiles: landed },
        ],
        dest: hop.to(),
    };

    let armed = input(RESET, PoisonState::Clear);
    let mut refreshed = armed;
    refreshed.hp -= 1;
    refreshed.tick += 1;
    let mut overflow = armed;
    overflow.set_overflow(true);
    let worst_phase = input(
        phase_start,
        PoisonState::Poisoned {
            per_tick: 5,
            last_mark: 99,
            hit_since_mark: true,
        },
    );
    let capture = |input| Admission::from_decision(decision, WalkAllow::default(), input, 1, false);
    let original = assess(&armed_route, &world, &capture(armed));
    assert!(
        original.plan.complete && !original.plan.crossings.is_empty(),
        "Q1 needs a crossing"
    );
    assert!(!fresh(&original, refreshed));

    for (name, route, input) in [
        ("armed", &armed_route, armed),
        ("refreshed", &armed_route, refreshed),
        ("worst-phase", &phase_route, worst_phase),
        ("overflow", &armed_route, overflow),
    ] {
        let admission = capture(input);
        let assess_and_compare = || {
            let part1 = assess(route, &world, &admission);
            fire_candidate(route, &world, &part1)
        };
        for _ in 0..5 {
            std::hint::black_box(assess_and_compare());
        }
        let mut candidate = None;
        let memory = allocation_counter::measure(|| candidate = Some(assess_and_compare()));
        let candidate = candidate.unwrap();
        if name == "overflow" {
            assert_eq!(candidate.verdict, Verdict::Unknown(UnknownWhy::Overflow));
        } else {
            assert!(candidate.bounds.is_some(), "{name}: {candidate:?}");
        }
        let mut samples = [0; 41];
        for elapsed in &mut samples {
            let start = Instant::now();
            std::hint::black_box(assess_and_compare());
            *elapsed = start.elapsed().as_nanos();
        }
        samples.sort_unstable();
        println!(
            "s2b {name}: visits={} worker_budget={} scratch_peak_bytes={} allocations={} alloc_bytes={} allocation_peak_bytes={} n={} p50_ns={} p95_ns={} verdict={:?}",
            candidate.visits,
            risk::FIRE_WORK_BUDGET,
            candidate.scratch_peak_bytes,
            memory.count_total,
            memory.bytes_total,
            memory.bytes_max,
            samples.len(),
            samples[samples.len() / 2],
            samples[(samples.len() - 1) * 95 / 100],
            candidate.verdict,
        );
    }
}
