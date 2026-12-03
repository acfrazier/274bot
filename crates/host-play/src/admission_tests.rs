use super::*;
use api::{named_banks::BankPreferences, WorldTile};
use nav_planner::{router::find_first_with, world_state::WorldState};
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
#[ignore = "manual part-one admission timing on the active revision-289 pack"]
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
    let route = find_first_with(
        &world.collision,
        &world.graph,
        RESET,
        &banks,
        options,
        &state,
    )
    .into_route()
    .expect("Q1 bank First route");
    let initial = input(RESET, PoisonState::Clear);
    let mut refreshed = initial;
    refreshed.hp -= 1;
    refreshed.tick += 1;
    let capture = |input| Admission::from_decision(decision, WalkAllow::default(), input, 1, false);
    let original = assess(&route, &world, &capture(initial));
    assert!(
        original.plan.complete && !original.plan.crossings.is_empty(),
        "Q1 needs a crossing"
    );
    assert!(!fresh(&original, refreshed));

    for (name, input) in [("initial", initial), ("refreshed", refreshed)] {
        let admission = capture(input);
        let assess_route = || assess(&route, &world, &admission);
        for _ in 0..5 {
            std::hint::black_box(assess_route());
        }
        let mut observed = None;
        let memory = allocation_counter::measure(|| observed = Some(assess_route()));
        let observed = observed.unwrap();
        assert!(observed.plan.complete);
        let mut samples = [0; 41];
        for elapsed in &mut samples {
            let start = Instant::now();
            std::hint::black_box(assess_route());
            *elapsed = start.elapsed().as_nanos();
        }
        samples.sort_unstable();
        println!(
            "s2b {name}: allocations={} alloc_bytes={} allocation_peak_bytes={} n={} p50_ns={} p95_ns={} verdict={:?}",
            memory.count_total,
            memory.bytes_total,
            memory.bytes_max,
            samples.len(),
            samples[samples.len() / 2],
            samples[(samples.len() - 1) * 95 / 100],
            observed.verdict,
        );
    }
}
