//! Failure-mode and multi-step `DagExecutor` tests for `AcquireRun`.

#[path = "test_sim.rs"]
mod test_sim;

use std::sync::Arc;

use crate::acquire::plan::SupplyOption;
use crate::acquire::test_fixture::{
    stats_with, ANTIPOISON4, BREAD, BRONZE_PICKAXE, COINS, HAMMER, IRON_BAR, IRON_ORE, LOBSTER,
    NAILS, SHEARS, STEEL_BAR,
};
use crate::acquire::{
    plan, AcquirePlan, AcquireRequest, AcquireVerdict, BlockReason, Need, NeedKind, WorldFacts,
};
use crate::native::ActionError;

use test_sim::{self_sufficient_request, DriveState, SimWorld};

fn plan_initial(
    sim: &mut SimWorld,
    req: &AcquireRequest,
    stats: &[api::snapshot::StatView],
    protected_slots: u8,
) -> AcquirePlan {
    let mem = sim.bank_memory();
    let ev = sim.evidence();
    let data = Arc::clone(&sim.fw.data);
    let recipes = Arc::clone(&sim.fw.recipes);
    let gather = Arc::clone(&sim.fw.gather);
    let snap = sim.snapshot(stats, &DriveState::default());
    let view = api::snapshot::SnapshotView::new(Some(snap), ev).with_bank_memory(Some(&mem));
    let world = WorldFacts {
        data: Some(&data),
        owned_data: Some(&data),
        recipes: Some(&recipes),
        gather: Some(&gather),
        members: true,
        allow_wilderness: false,
        wilderness: None,
        stats,
        quests: None,
        protected_slots,
    };
    let AcquireVerdict::Plan(initial) = plan::plan(req, &view.stock(), world).expect("plan") else {
        panic!("expected DAG AcquirePlan");
    };
    initial
}

#[test]
fn missing_skill_replan_at_bank_refuses_with_typed_block_before_world_work() {
    let mut sim = SimWorld::new(&[(COINS, 500)], &[]);
    let low_stats = stats_with(&[("mining", 40), ("smithing", 20)]);
    let req = self_sufficient_request(NAILS, "Steel nails", 12);

    let mut scan_plan = AcquirePlan::empty();
    scan_plan.scan = true;
    let err = sim
        .drive_to_completion(req, scan_plan, &low_stats, 40)
        .err()
        .expect("must block on MissingSkill after bank scan");
    match err {
        ActionError::Blocked(msg) => {
            assert!(
                msg.contains("train smithing to 34 (have 20)"),
                "unexpected block message: {msg}"
            );
        }
        other => panic!("expected ActionError::Blocked, got {other:?}"),
    }
    assert_eq!(
        sim.iron_mined, 0,
        "must never gather when Smithing gate fails"
    );
    assert_eq!(
        sim.coal_mined, 0,
        "must never gather when Smithing gate fails"
    );
}

#[test]
fn chance_smelt_recovers_past_six_evaporated_passes_and_completes() {
    let mut sim = SimWorld::new(&[(COINS, 200)], &[(BRONZE_PICKAXE, 1)]);
    sim.smelt_evaporate_passes_left = 8;
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = self_sufficient_request(IRON_BAR, "Iron bar", 2);
    let initial = plan_initial(&mut sim, &req, &stats, 0);

    let receipt = sim
        .drive_to_completion(req, initial, &stats, 600)
        .expect("chance smelting retries unboundedly past 6 evaporated passes and completes");
    assert!(receipt.complete);
    assert!(sim.held_count(IRON_BAR) >= 2);
}

#[test]
fn chance_smelt_rewinds_to_upstream_mining_on_shortfall_and_completes() {
    let mut sim = SimWorld::new(&[(COINS, 200)], &[(BRONZE_PICKAXE, 1)]);
    sim.smelt_partial_first_pass = true;
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = self_sufficient_request(IRON_BAR, "Iron bar", 2);
    let initial = plan_initial(&mut sim, &req, &stats, 0);

    let receipt = sim
        .drive_to_completion(req, initial, &stats, 300)
        .expect("chance recovery completes");
    assert!(receipt.complete);
    assert!(sim.held_count(IRON_BAR) >= 2);
    assert!(
        sim.iron_mined > 4,
        "must re-enter upstream mining after 3 of 4 ores evaporated on pass 1 (mined {})",
        sim.iron_mined
    );
}

#[test]
fn multi_step_nails_runs_shop_mine_smelt_smith_and_skips_held_progress() {
    let mut sim = SimWorld::new(&[(COINS, 200)], &[(IRON_ORE, 2)]);
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = self_sufficient_request(NAILS, "Steel nails", 12);
    let initial = plan_initial(&mut sim, &req, &stats, 0);

    let receipt = sim
        .drive_to_completion(req, initial, &stats, 500)
        .expect("multi-step nails completes");
    assert!(receipt.complete);
    assert_eq!(sim.held_count(NAILS), 12);
    assert_eq!(sim.held_count(HAMMER), 1);
    assert_eq!(sim.held_count(BRONZE_PICKAXE), 1);
    assert_eq!(
        sim.iron_mined, 4,
        "2 pre-held iron_ore must be skipped so only 4 more are mined"
    );
    assert_eq!(sim.coal_mined, 12);
}

#[test]
fn multi_batch_plan_deposits_trip_output_and_withdraws_full_target() {
    let mut sim = SimWorld::new(&[], &[(BRONZE_PICKAXE, 1)]);
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = self_sufficient_request(STEEL_BAR, "Steel bar", 4);
    let initial = plan_initial(&mut sim, &req, &stats, 21);
    assert!(
        initial.dag.as_ref().is_some_and(|dag| dag.plan.trips >= 2),
        "7 working slots require 2 trips for 4 steel bars (each bar needs 3 ore slots)"
    );

    let receipt = sim
        .drive_to_completion(req, initial, &stats, 600)
        .expect("multi-batch steel_bar completes");
    assert!(receipt.complete);
    assert!(
        receipt.deposited > 0,
        "intermediate trip output must be deposited between batches"
    );
    assert!(
        sim.saw_transfer_in_flight,
        "AcquireRun::transfer_in_flight must report active DAG batch-bank transfers"
    );
    assert_eq!(
        sim.held_count(STEEL_BAR),
        4,
        "all 4 steel bars must be held in pack when the multi-trip run finishes"
    );
}

#[test]
fn multi_trip_chance_smelt_resets_pass_budget_after_each_trip_deposit() {
    let mut sim = SimWorld::new(&[], &[(BRONZE_PICKAXE, 1)]);
    sim.smelt_evaporate_passes_left = 4;
    sim.smelt_evaporate_reload_once = 4;
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = self_sufficient_request(IRON_BAR, "Iron bar", 4);
    let initial = plan_initial(&mut sim, &req, &stats, 21);
    assert!(
        initial.dag.as_ref().is_some_and(|dag| dag.plan.trips >= 2),
        "7 working slots require 2 trips for 4 iron bars (8 expected ores + pickaxe)"
    );

    let receipt = sim
        .drive_to_completion(req, initial, &stats, 800)
        .expect("8 total evaporated passes across 2 trips succeed when per-trip budget resets");
    assert!(receipt.complete);
    assert!(receipt.deposited > 0);
    assert_eq!(sim.held_count(IRON_BAR), 4);
}

#[test]
fn missing_station_loc_after_arrival_fails_closed_within_bounded_ticks() {
    let mut sim = SimWorld::new(&[], &[(HAMMER, 1), (STEEL_BAR, 1)]);
    sim.hide_anvil_loc = true;
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = self_sufficient_request(NAILS, "Steel nails", 2);
    let initial = plan_initial(&mut sim, &req, &stats, 0);

    let err = sim
        .drive_to_completion(req, initial, &stats, 60)
        .err()
        .expect("missing anvil loc after arrival must fail closed within bounded ticks");
    match err {
        ActionError::Blocked(msg) => assert!(
            msg.contains("no reachable production station"),
            "unexpected station error: {msg}"
        ),
        other => panic!("expected ActionError::Blocked, got {other:?}"),
    }
}

#[test]
fn missing_gather_spot_after_arrival_fails_closed_within_bounded_ticks() {
    let mut sim = SimWorld::new(&[], &[(BRONZE_PICKAXE, 1)]);
    sim.hide_iron_rock = true;
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = self_sufficient_request(IRON_ORE, "Iron ore", 1);
    let initial = plan_initial(&mut sim, &req, &stats, 0);

    let err = sim
        .drive_to_completion(req, initial, &stats, 80)
        .err()
        .expect("missing rock loc after arrival must fail closed within bounded ticks");
    match err {
        ActionError::Blocked(msg) => assert!(
            msg.contains("no reachable gather spot"),
            "unexpected gather error: {msg}"
        ),
        other => panic!("expected ActionError::Blocked, got {other:?}"),
    }
}

/// What a survival fetch of `options` plans in the simulated world: the
/// verdict of one planner pass over them, with the bank already scanned.
fn plan_supply(
    sim: &mut SimWorld,
    options: &[SupplyOption],
    stats: &[api::snapshot::StatView],
) -> AcquireVerdict {
    let mem = sim.bank_memory();
    let ev = sim.evidence();
    let data = Arc::clone(&sim.fw.data);
    let recipes = Arc::clone(&sim.fw.recipes);
    let gather = Arc::clone(&sim.fw.gather);
    let snap = sim.snapshot(stats, &DriveState::default());
    let view = api::snapshot::SnapshotView::new(Some(snap), ev).with_bank_memory(Some(&mem));
    let world = WorldFacts {
        data: Some(&data),
        owned_data: Some(&data),
        recipes: Some(&recipes),
        gather: Some(&gather),
        members: true,
        allow_wilderness: false,
        wilderness: None,
        stats,
        quests: None,
        protected_slots: 0,
    };
    let stock = view.stock();
    let mut planner = plan::Planner::new(&stock, world);
    planner.require_any(options).expect("require_any");
    planner.verdict(None)
}

fn food_option(item: i32, name: &str, target: i32, kind: NeedKind) -> SupplyOption {
    let need: Need = test_sim::self_sufficient_request(item, name, target).needs[0].clone();
    SupplyOption {
        need: Need { kind, ..need },
    }
}

#[test]
fn survival_food_with_empty_pack_and_bank_is_bought_through_the_acquire_run() {
    let mut sim = SimWorld::new(&[(COINS, 500)], &[]);
    let stats = stats_with(&[("cooking", 1)]);
    let options = [
        food_option(LOBSTER, "Lobster", 4, NeedKind::Required),
        food_option(BREAD, "Bread", 4, NeedKind::Required),
    ];
    let AcquireVerdict::Plan(initial) = plan_supply(&mut sim, &options, &stats) else {
        panic!("expected a plan that buys the bread");
    };
    assert!(initial.dag.is_some(), "the bread is a DAG shop purchase");

    let receipt = sim
        .drive_to_completion(
            test_sim::self_sufficient_request(BREAD, "Bread", 4),
            initial,
            &stats,
            200,
        )
        .expect("the acquire run buys the food");
    assert!(receipt.complete);
    assert_eq!(sim.held_count(BREAD), 4, "the pack holds the fetched food");
    assert_eq!(sim.held_count(LOBSTER), 0);
}

#[test]
fn survival_food_prefers_the_plan_that_needs_no_cooking_skill_over_a_cooked_one() {
    let mut sim = SimWorld::new(&[(COINS, 500)], &[]);
    let stats = stats_with(&[("cooking", 40)]);
    let options = [
        food_option(LOBSTER, "Lobster", 4, NeedKind::Required),
        food_option(BREAD, "Bread", 4, NeedKind::Required),
    ];
    let AcquireVerdict::Plan(initial) = plan_supply(&mut sim, &options, &stats) else {
        panic!("expected a plan");
    };
    let dag = initial.dag.expect("dag plan");
    let last = dag.plan.steps.last().expect("a step");
    assert_eq!(last.item_id, BREAD, "the soonest plan fetches the bread");
}

#[test]
fn survival_food_refuses_with_too_few_coins_when_broke() {
    let mut sim = SimWorld::new(&[], &[]);
    let stats = stats_with(&[("cooking", 1)]);
    let options = [
        food_option(LOBSTER, "Lobster", 4, NeedKind::Required),
        food_option(BREAD, "Bread", 4, NeedKind::Required),
    ];
    let AcquireVerdict::Blocked(block) = plan_supply(&mut sim, &options, &stats) else {
        panic!("a broke account has no lawful source of food");
    };
    assert_eq!(block.item.as_ref(), "Bread");
    assert!(
        matches!(block.reason, BlockReason::TooFewCoins { .. }),
        "the most actionable refusal is the coin gap: {:?}",
        block.reason
    );
    assert!(
        block.message.contains("coins") || block.message.contains("gp"),
        "{}",
        block.message
    );
}

#[test]
fn survival_food_refuses_with_missing_skill_when_only_a_cooked_food_is_offered() {
    let mut sim = SimWorld::new(&[(COINS, 5000)], &[]);
    let stats = stats_with(&[("cooking", 1)]);
    let options = [food_option(LOBSTER, "Lobster", 4, NeedKind::Required)];
    let AcquireVerdict::Blocked(block) = plan_supply(&mut sim, &options, &stats) else {
        panic!("an unskilled account cannot cook the lobster");
    };
    match block.reason {
        BlockReason::MissingSkill {
            skill, have, need, ..
        } => {
            assert_eq!((skill, have, need), ("cooking", 1, 40));
        }
        other => panic!("expected MissingSkill, got {other:?}"),
    }
}

#[test]
fn an_optional_survival_shortfall_that_cannot_be_fetched_stays_unmet_not_blocked() {
    let mut sim = SimWorld::new(&[], &[]);
    let stats = stats_with(&[("cooking", 1)]);
    let options = [food_option(BREAD, "Bread", 4, NeedKind::Optional)];
    let verdict = plan_supply(&mut sim, &options, &stats);
    assert!(
        matches!(verdict, AcquireVerdict::Satisfied),
        "an optional need never blocks the stage"
    );
}

#[test]
fn survival_cure_with_no_antipoison_anywhere_is_bought_through_the_acquire_run() {
    let mut sim = SimWorld::new(&[(COINS, 300)], &[]);
    let stats = stats_with(&[]);
    let options = [food_option(
        ANTIPOISON4,
        "Antipoison(4)",
        1,
        NeedKind::Required,
    )];
    let AcquireVerdict::Plan(initial) = plan_supply(&mut sim, &options, &stats) else {
        panic!("expected a plan that buys the antipoison");
    };
    let receipt = sim
        .drive_to_completion(
            test_sim::self_sufficient_request(ANTIPOISON4, "Antipoison(4)", 1),
            initial,
            &stats,
            200,
        )
        .expect("the acquire run buys the cure");
    assert!(receipt.complete);
    assert_eq!(sim.held_count(ANTIPOISON4), 1);
}

#[test]
fn resolve_catalog_bank_name_matches_nearby_approach_tiles_and_rejects_far_ones() {
    use api::named_banks::{NamedBank, NamedBankFacts};
    use api::snapshot::WorldTile;

    let banks = NamedBankFacts::from_banks(vec![
        NamedBank::new("Varrock East", WorldTile::new(3254, 3419, 0)),
        NamedBank::new("Shilo Village", WorldTile::new(2852, 2955, 0)),
    ]);
    assert_eq!(
        crate::acquire::run::resolve_catalog_bank_name(&banks, WorldTile::new(3254, 3419, 0))
            .as_deref(),
        Some("Varrock East")
    );
    assert_eq!(
        crate::acquire::run::resolve_catalog_bank_name(&banks, WorldTile::new(3253, 3420, 0))
            .as_deref(),
        Some("Varrock East")
    );
    assert_eq!(
        crate::acquire::run::resolve_catalog_bank_name(&banks, WorldTile::new(2853, 2956, 0))
            .as_deref(),
        Some("Shilo Village")
    );
    assert_eq!(
        crate::acquire::run::resolve_catalog_bank_name(&banks, WorldTile::new(3222, 3218, 0)),
        None
    );
}

#[test]
fn ground_spawn_gather_uses_reach_arrival_and_skips_blocked_spawn() {
    use api::snapshot::WorldTile;
    use nav_planner::contract::ArrivalKind;

    let blocked_tile = WorldTile::new(3188, 3436, 0);
    let fallback_tile = WorldTile::new(3194, 3436, 0);
    let mut sim = SimWorld::new(&[], &[]);
    sim.blocked_walk_targets.push(blocked_tile);
    sim.ground_items.push((SHEARS, blocked_tile));
    sim.ground_items.push((SHEARS, fallback_tile));

    let stats = stats_with(&[]);
    let req = self_sufficient_request(SHEARS, "Shears", 1);
    let initial = plan_initial(&mut sim, &req, &stats, 0);
    let receipt = sim
        .drive_to_completion(req, initial, &stats, 120)
        .expect("ground spawn gather should skip blocked spawn and pick up fallback");

    assert!(receipt.complete);
    assert_eq!(sim.held_count(SHEARS), 1);
    assert!(
        sim.walk_arrivals
            .iter()
            .any(|(tile, kind)| *tile == blocked_tile && *kind == ArrivalKind::Reach),
        "first ground spawn must request ArrivalKind::Reach, got {:?}",
        sim.walk_arrivals
    );
    assert!(
        sim.walk_arrivals
            .iter()
            .any(|(tile, kind)| *tile == fallback_tile && *kind == ArrivalKind::Reach),
        "fallback ground spawn must request ArrivalKind::Reach, got {:?}",
        sim.walk_arrivals
    );
    assert!(
        sim.walk_arrivals
            .iter()
            .all(|(_, kind)| *kind == ArrivalKind::Reach),
        "ground spawn walk must never use ArrivalKind::Area: {:?}",
        sim.walk_arrivals
    );
}
