//! Valid plans: what they buy, gather and make, and how they split.

use super::fake::*;
use crate::acquire::dag::{DagNodeOp, DagPlan, DagStep, HarvestOp};
use serde_json::json;
use std::collections::HashSet;

fn smithy() -> Scene {
    Scene::new(
        smithy_shelf(),
        catalog(smithy_recipes(), vec![harvest_flax()]),
    )
    .skill("smithing", 40)
    .skill("mining", 40)
    .coins(100)
}

fn step(plan: &DagPlan, item: i32) -> &DagStep {
    plan.steps
        .iter()
        .find(|step| step.item_id == item)
        .expect("step for item")
}

fn count(plan: &DagPlan, item: i32) -> usize {
    plan.steps
        .iter()
        .filter(|step| step.item_id == item)
        .count()
}

fn before(order: &[i32], earlier: i32, later: i32) -> bool {
    order.iter().position(|id| *id == earlier) < order.iter().position(|id| *id == later)
}

fn recipe_of(step: &DagStep) -> &str {
    match &step.op {
        DagNodeOp::Smelt(process)
        | DagNodeOp::Smith(process)
        | DagNodeOp::CraftUseOn(process)
        | DagNodeOp::Cook(process)
        | DagNodeOp::SpinWheel(process) => &process.recipe,
        other => panic!("not a recipe step: {other:?}"),
    }
}

#[test]
fn twelve_nails_come_from_six_steel_bars_with_one_hammer_and_one_pickaxe() {
    let plan = smithy().plan(NAILS, 12).expect("plan");
    assert_eq!(step(&plan, STEEL_BAR).target_qty, 6);
    assert_eq!(step(&plan, IRON_ORE).target_qty, 6);
    assert_eq!(step(&plan, COAL).target_qty, 12);
    assert_eq!(count(&plan, HAMMER), 1);
    assert_eq!(count(&plan, PICKAXE), 1);
    assert_eq!(plan.coin_reserve, 2);
    assert_eq!(plan.trips, 1);
    assert_eq!(plan.steps.last().map(|step| step.item_id), Some(NAILS));
}

#[test]
fn banked_bars_are_subtracted_before_anything_is_mined() {
    let mut scene = smithy();
    scene.stock.banked.insert(STEEL_BAR, 2);
    let plan = scene.plan(NAILS, 12).expect("plan");
    assert_eq!(step(&plan, IRON_ORE).target_qty, 4);
    assert_eq!(step(&plan, COAL).target_qty, 8);
    let banked = plan
        .steps
        .iter()
        .find(|step| step.op == DagNodeOp::InBank)
        .expect("bank step");
    assert_eq!((banked.item_id, banked.target_qty), (STEEL_BAR, 2));
    let withdrawal = plan
        .initial_withdrawals
        .iter()
        .find(|row| row.id == STEEL_BAR)
        .expect("withdraw bars");
    assert_eq!(withdrawal.target, 2);
}

#[test]
fn carried_tools_cost_nothing() {
    let mut scene = smithy();
    scene.stock.held.insert(HAMMER, 1);
    scene.stock.held.insert(PICKAXE, 1);
    let plan = scene.plan(NAILS, 12).expect("plan");
    assert_eq!(plan.coin_reserve, 0);
    assert!(plan
        .steps
        .iter()
        .all(|step| !matches!(step.op, DagNodeOp::ShopBuy { .. })));
}

#[test]
fn thirty_nails_split_into_a_trip_of_sixteen_and_the_rest() {
    let mut scene = smithy();
    scene.stock.held.insert(HAMMER, 1);
    scene.stock.held.insert(PICKAXE, 1);
    let plan = scene.plan(NAILS, 30).expect("plan");
    let nails = step(&plan, NAILS);
    assert_eq!(
        (
            nails.target_qty,
            nails.batch_qty,
            nails.bank_between_batches
        ),
        (30, 16, true)
    );
    assert_eq!(step(&plan, COAL).batch_qty, 16);
    assert_eq!(step(&plan, COAL).target_qty, 30);
    assert_eq!(step(&plan, IRON_ORE).batch_qty, 8);
    assert_eq!(step(&plan, IRON_ORE).target_qty, 15);
    assert_eq!(plan.trips, 2);
    assert!(u32::from(plan.peak_working_slots) <= 28);
}

#[test]
fn a_plan_that_fits_the_pack_is_one_trip() {
    let plan = smithy().plan(NAILS, 12).expect("plan");
    assert!(plan
        .steps
        .iter()
        .all(|step| !step.bank_between_batches && step.batch_qty == step.target_qty));
}

#[test]
fn iron_bars_over_provision_ore_for_the_one_in_two_failure() {
    let one = smithy().plan(IRON_BAR, 1).expect("plan");
    assert_eq!(step(&one, IRON_ORE).target_qty, 4);
    let two = smithy().plan(IRON_BAR, 2).expect("plan");
    assert_eq!(step(&two, IRON_ORE).target_qty, 6);
}

#[test]
fn the_unstrung_and_strung_bows_are_planned_by_their_own_ids() {
    let scene = smithy()
        .skill("fletching", 70)
        .skill("crafting", 20)
        .skill("woodcutting", 70);
    let plan = scene.plan(YEW_SHORTBOW, 1).expect("plan");
    assert_eq!(
        recipe_of(step(&plan, YEW_SHORTBOW)),
        "fletch:yew_shortbow:string"
    );
    assert_eq!(recipe_of(step(&plan, UNSTRUNG_YEW)), "fletch:unstrung_yew");
    assert_eq!(recipe_of(step(&plan, BOW_STRING)), "spin:bow_string");
    assert_eq!(
        step(&plan, FLAX).op,
        DagNodeOp::GatherNode {
            harvest: HarvestOp::World {
                harvest: "pick:flax".into(),
                kind: api::recipes::HarvestKind::LocPick
            }
        }
    );
    let positions: Vec<i32> = plan.steps.iter().map(|step| step.item_id).collect();
    assert!(
        before(&positions, YEW_LOGS, UNSTRUNG_YEW)
            && before(&positions, UNSTRUNG_YEW, YEW_SHORTBOW)
            && before(&positions, BOW_STRING, YEW_SHORTBOW)
    );
}

#[test]
fn every_step_comes_after_the_steps_that_feed_it() {
    let plan = smithy().plan(NAILS, 12).expect("plan");
    let mut made: HashSet<i32> = HashSet::new();
    for step in plan.steps.iter() {
        let needs: &[i32] = match step.item_id {
            NAILS => &[STEEL_BAR, HAMMER],
            STEEL_BAR => &[IRON_ORE, COAL],
            _ => &[],
        };
        assert!(
            needs.iter().all(|need| made.contains(need)),
            "{} before its inputs",
            step.item_id
        );
        made.insert(step.item_id);
    }
}

#[test]
fn a_ground_spawn_beats_a_shop_with_a_long_restock_wait() {
    let shelf = smithy_shelf()
        .item(9400, "redberries", Kind::Plain)
        .shop(9400, 5, 1)
        .ground(9400, 3);
    let scene = Scene::new(shelf, catalog(vec![], vec![])).coins(100);
    let plan = scene.plan(9400, 3).expect("plan");
    assert_eq!(plan.steps[0].op, DagNodeOp::GroundTake);
}

#[test]
fn worn_gear_serves_a_gather_tool_but_not_a_recipe_tool_or_an_ingredient() {
    let mut scene = smithy();
    scene.stock.worn.insert(PICKAXE, 1);
    scene.stock.worn.insert(HAMMER, 1);
    scene.stock.worn.insert(STEEL_BAR, 5);
    let plan = scene.plan(NAILS, 2).expect("plan");
    assert_eq!(count(&plan, PICKAXE), 0);
    assert!(matches!(step(&plan, HAMMER).op, DagNodeOp::ShopBuy { .. }));
    assert_eq!(step(&plan, IRON_ORE).target_qty, 1);
    assert!(plan
        .steps
        .iter()
        .all(|step| !matches!(step.op, DagNodeOp::InPack | DagNodeOp::InBank)));
}

#[test]
fn a_worn_item_still_counts_toward_the_request_itself() {
    let mut scene = smithy();
    scene.stock.worn.insert(HAMMER, 1);
    assert_eq!(
        scene.plan_with(HAMMER, 1, all_sources(), 0),
        Ok(crate::acquire::dag::DagVerdict::Satisfied)
    );
}

#[test]
fn leather_thread_is_used_up_a_reel_in_five_garments_with_a_spare() {
    const LEATHER: i32 = 9800;
    const THREAD: i32 = 9801;
    const NEEDLE: i32 = 9802;
    const GLOVES: i32 = 9803;
    let shelf = Shelf::default()
        .item(COINS, "coins", Kind::Stack)
        .item(LEATHER, "leather", Kind::Plain)
        .item(THREAD, "thread", Kind::Stack)
        .item(NEEDLE, "needle", Kind::Plain)
        .item(GLOVES, "leather_gloves", Kind::Plain)
        .shop(LEATHER, 1, 100)
        .shop(THREAD, 1, 100)
        .shop(NEEDLE, 1, 5);
    let recipes = vec![Row::new("craft:leather_gloves", "craft")
        .inputs(json!([[LEATHER, 1]]))
        .tools(json!([NEEDLE]))
        .upkeep(THREAD, 5)
        .outputs(json!([[GLOVES, 1]]))
        .build()];
    let plan = Scene::new(shelf, catalog(recipes, vec![]))
        .coins(100)
        .plan(GLOVES, 10)
        .expect("plan");
    assert_eq!(step(&plan, THREAD).target_qty, 3);
    assert_eq!(step(&plan, LEATHER).target_qty, 10);
    assert_eq!(
        step(&plan, NEEDLE).target_qty,
        1,
        "the needle is a kept tool"
    );
}
