//! Failure-mode and multi-step `DagExecutor` tests for `AcquireRun`.

#[path = "test_sim.rs"]
mod test_sim;

use std::sync::Arc;

use crate::acquire::test_fixture::{
    stats_with, BRONZE_PICKAXE, COINS, HAMMER, IRON_BAR, IRON_ORE, NAILS, STEEL_BAR,
};
use crate::acquire::{plan, AcquirePlan, AcquireRequest, AcquireVerdict, WorldFacts};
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
fn chance_smelt_fails_after_six_evaporated_passes_without_infinite_loop() {
    let mut sim = SimWorld::new(&[(COINS, 200)], &[(BRONZE_PICKAXE, 1)]);
    sim.smelt_evaporate_passes_left = u8::MAX;
    let stats = stats_with(&[("mining", 40), ("smithing", 40)]);
    let req = self_sufficient_request(IRON_BAR, "Iron bar", 2);
    let initial = plan_initial(&mut sim, &req, &stats, 0);

    let err = sim
        .drive_to_completion(req, initial, &stats, 400)
        .err()
        .expect("all 6 chance passes evaporated; must terminate");
    assert!(
        matches!(err, ActionError::Failed(_)),
        "expected deterministic ActionError::Failed on exhausted chance passes, got {err:?}"
    );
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
