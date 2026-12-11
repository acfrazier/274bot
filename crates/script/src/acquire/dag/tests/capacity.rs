//! Pack slots: what a trip holds at once, and how a request splits across trips.

use super::fake::*;
use crate::acquire::dag::{DagNodeOp, DagPlan, DagStep, DagVerdict, HarvestOp};
use crate::acquire::BlockReason;
use serde_json::json;

fn smithy() -> Scene {
    Scene::new(
        smithy_shelf(),
        catalog(smithy_recipes(), vec![harvest_flax()]),
    )
    .skill("smithing", 40)
    .skill("mining", 40)
    .coins(100)
}

fn plan_in(
    scene: &Scene,
    item: i32,
    target: i32,
    protected_slots: u8,
) -> Result<DagPlan, BlockReason> {
    match scene.plan_with(item, target, all_sources(), protected_slots)? {
        DagVerdict::Plan(plan) => Ok(plan),
        other => panic!("expected a plan, got {other:?}"),
    }
}

fn step_with(plan: &DagPlan, item: i32, keep: impl Fn(&DagNodeOp) -> bool) -> Option<&DagStep> {
    plan.steps
        .iter()
        .find(|step| step.item_id == item && keep(&step.op))
}

fn mined(op: &DagNodeOp, method: &str) -> bool {
    matches!(op, DagNodeOp::GatherNode { harvest: HarvestOp::Catalog { method: m } } if &**m == method)
}

#[test]
fn a_later_trip_keeps_the_production_the_banked_first_trip_did_without() {
    let mut scene = smithy();
    scene.stock.held.insert(HAMMER, 1);
    scene.stock.banked.insert(STEEL_BAR, 14);
    let plan = plan_in(&scene, NAILS, 30, 12).expect("plan");
    assert_eq!(plan.trips, 2);
    assert!(
        u32::from(plan.peak_working_slots) <= 16,
        "every trip fits the 16 working slots, got {}",
        plan.peak_working_slots
    );
    let nails = step_with(&plan, NAILS, |_| true).expect("nails");
    assert_eq!(
        (
            nails.target_qty,
            nails.batch_qty,
            nails.bank_between_batches
        ),
        (30, 28, true)
    );
    let bars = step_with(&plan, STEEL_BAR, |op| *op == DagNodeOp::InBank).expect("banked bars");
    assert_eq!(bars.target_qty, 14);
    assert!(step_with(&plan, PICKAXE, |op| matches!(op, DagNodeOp::ShopBuy { .. })).is_some());
    let iron = step_with(&plan, IRON_ORE, |op| mined(op, "mining.iron")).expect("iron");
    let coal = step_with(&plan, COAL, |op| mined(op, "mining.coal")).expect("coal");
    assert_eq!((iron.target_qty, coal.target_qty), (1, 2));
    let smelt = step_with(&plan, STEEL_BAR, |op| matches!(op, DagNodeOp::Smelt(_))).expect("smelt");
    assert_eq!(smelt.target_qty, 1);
    let order: Vec<i32> = plan.steps.iter().map(|step| step.item_id).collect();
    let at = |item: i32, keep: &dyn Fn(&DagNodeOp) -> bool| {
        plan.steps
            .iter()
            .position(|step| step.item_id == item && keep(&step.op))
            .expect("step")
    };
    assert!(at(PICKAXE, &|_| true) < at(IRON_ORE, &|_| true));
    assert!(at(COAL, &|_| true) < at(STEEL_BAR, &|op| matches!(op, DagNodeOp::Smelt(_))));
    assert!(at(STEEL_BAR, &|op| matches!(op, DagNodeOp::Smelt(_))) < at(NAILS, &|_| true));
    assert_eq!(order.last(), Some(&NAILS));
    assert_eq!(
        plan.initial_withdrawals
            .iter()
            .find(|row| row.id == STEEL_BAR)
            .map(|row| row.target),
        Some(14)
    );
    assert_eq!(plan.coin_reserve, 1, "the pickaxe for the second trip");
}

#[test]
fn trips_are_planned_one_after_another_so_stock_is_never_used_twice() {
    let mut scene = smithy();
    scene.stock.held.insert(HAMMER, 1);
    scene.stock.held.insert(PICKAXE, 1);
    scene.stock.banked.insert(STEEL_BAR, 8);
    let plan = plan_in(&scene, NAILS, 30, 0).expect("plan");
    let bars = step_with(&plan, STEEL_BAR, |op| *op == DagNodeOp::InBank).expect("bank");
    assert_eq!(bars.target_qty, 8);
    let iron = step_with(&plan, IRON_ORE, |op| mined(op, "mining.iron")).expect("iron");
    assert_eq!(iron.target_qty, 7, "the other seven bars are made");
    assert!(plan.trips >= 2);
}

#[test]
fn carried_units_of_the_item_hold_slots_on_every_trip() {
    let mut scene = smithy();
    let alone = plan_in(&scene, IRON_BAR, 2, 0).expect("plan");
    scene.stock.held.insert(IRON_BAR, 3);
    let carrying = plan_in(&scene, IRON_BAR, 5, 0).expect("plan");
    assert_eq!(
        u32::from(carrying.peak_working_slots),
        u32::from(alone.peak_working_slots) + 3
    );
}

#[test]
fn banked_stock_and_coins_hold_slots_from_the_first_step() {
    let mut scene = smithy();
    scene.stock.held.insert(HAMMER, 1);
    scene.stock.banked.insert(STEEL_BAR, 14);
    scene.stock.held.insert(COINS, 0);
    let broke = plan_in(&scene, NAILS, 28, 0).expect("plan");
    assert_eq!((broke.trips, broke.peak_working_slots), (1, 15));
    scene.stock.held.insert(COINS, 100);
    let carrying = plan_in(&scene, NAILS, 28, 0).expect("plan");
    assert_eq!((carrying.trips, carrying.peak_working_slots), (1, 16));
}

#[test]
fn coins_withdrawn_to_shop_take_a_slot() {
    let mut scene = smithy();
    scene.stock.held.remove(&COINS);
    scene.stock.banked.insert(COINS, 100);
    let plan = plan_in(&scene, NAILS, 2, 0).expect("plan");
    assert_eq!(plan.peak_working_slots, 5);
    assert!(plan.initial_withdrawals.iter().any(|row| row.id == COINS));
}

#[test]
fn a_failed_cook_leaves_burnt_food_in_the_pack() {
    const RAW: i32 = 9600;
    const COOKED: i32 = 9601;
    let shelf = Shelf::default()
        .item(COINS, "coins", Kind::Stack)
        .item(RAW, "raw_stack", Kind::Stack)
        .item(COOKED, "cooked", Kind::Plain)
        .shop(RAW, 1, 100);
    let recipes = vec![Row::new("cook:cooked:raw", "cook")
        .skill("cooking", 1)
        .stat_roll()
        .inputs(json!([[RAW, 1]]))
        .outputs(json!([[COOKED, 1]]))
        .build()];
    let scene = Scene::new(shelf, catalog(recipes, vec![]))
        .skill("cooking", 10)
        .coins(50);
    let plan = plan_in(&scene, COOKED, 6, 0).expect("plan");
    assert_eq!(plan.peak_working_slots, 9);
}

fn dough_scene(free_slot: bool) -> Scene {
    const FLOUR: i32 = 9700;
    const WATER: i32 = 9701;
    const DOUGH: i32 = 9702;
    let shelf = Shelf::default()
        .item(COINS, "coins", Kind::Stack)
        .item(FLOUR, "pot_flour", Kind::Plain)
        .item(WATER, "jug_water", Kind::Plain)
        .item(DOUGH, "bread_dough", Kind::Plain)
        .shop(FLOUR, 1, 10)
        .shop(WATER, 1, 10);
    let mut row = Row::new("combine:bread_dough:jug_water", "combine")
        .inputs(json!([[FLOUR, 1], [WATER, 1]]))
        .outputs(json!([[DOUGH, 1]]));
    if free_slot {
        row = row.needs_free_slot();
    }
    Scene::new(shelf, catalog(vec![row.build()], vec![])).coins(10)
}

#[test]
fn dough_needs_a_free_slot_before_it_takes_the_flour() {
    assert_eq!(
        plan_in(&dough_scene(true), 9702, 1, 25),
        Err(BlockReason::NoSpace { slots_needed: 4 })
    );
    let loose = plan_in(&dough_scene(false), 9702, 1, 25).expect("plan");
    assert_eq!(loose.peak_working_slots, 3);
    assert!(plan_in(&dough_scene(true), 9702, 1, 24).is_ok());
}

const JUG: i32 = 9810;
const WATER: i32 = 9811;
const DRINK: i32 = 9812;

fn pouring_shelf() -> Shelf {
    Shelf::default()
        .item(COINS, "coins", Kind::Stack)
        .item(JUG, "jug_empty", Kind::Plain)
        .item(WATER, "jug_water", Kind::Plain)
        .item(DRINK, "drink", Kind::Stack)
        .shop(JUG, 1, 100)
}

fn drink_scene() -> Scene {
    let recipes = vec![Row::new("make:drink", "craft")
        .inputs(json!([[WATER, 1]]))
        .outputs(json!([[DRINK, 1]]))
        .returns(json!([[JUG, 1]]))
        .build()];
    let harvests = vec![harvest_fill("fill:jug_water", JUG, WATER)];
    Scene::new(pouring_shelf(), catalog(recipes, harvests)).coins(100)
}

#[test]
fn a_container_recycled_inside_one_trip_stays_two_fills_around_its_user() {
    const FLOUR: i32 = 9820;
    const DOUGH: i32 = 9821;
    const PIE: i32 = 9822;
    let shelf = pouring_shelf()
        .item(FLOUR, "pot_flour", Kind::Plain)
        .item(DOUGH, "pastry_dough", Kind::Plain)
        .item(PIE, "pie_shell", Kind::Plain)
        .shop(FLOUR, 1, 100);
    let recipes = vec![
        Row::new("make:dough", "craft")
            .inputs(json!([[FLOUR, 1], [WATER, 1]]))
            .outputs(json!([[DOUGH, 1]]))
            .returns(json!([[JUG, 1]]))
            .build(),
        Row::new("make:pie", "craft")
            .inputs(json!([[DOUGH, 1], [WATER, 1]]))
            .outputs(json!([[PIE, 1]]))
            .returns(json!([[JUG, 1]]))
            .build(),
    ];
    let harvests = vec![harvest_fill("fill:jug_water", JUG, WATER)];
    let scene = Scene::new(shelf, catalog(recipes, harvests)).coins(50);
    let plan = plan_in(&scene, PIE, 1, 0).expect("plan");
    let at = |item: i32, nth: usize| {
        plan.steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.item_id == item)
            .map(|(index, _)| index)
            .nth(nth)
            .expect("step")
    };
    assert_eq!(
        plan.steps
            .iter()
            .filter(|step| step.item_id == WATER)
            .count(),
        2,
        "the second fill needs the jug the dough hands back"
    );
    assert!(
        at(WATER, 0) < at(DOUGH, 0),
        "the first fill feeds the dough"
    );
    assert!(
        at(DOUGH, 0) < at(WATER, 1),
        "the second fill uses the dough's jug"
    );
    assert!(at(WATER, 1) < at(PIE, 0));
}

#[test]
fn a_repeated_recipe_with_nothing_between_is_one_step_counting_every_run() {
    const ORE: i32 = 9830;
    const CORE: i32 = 9831;
    const LEFT: i32 = 9832;
    const RIGHT: i32 = 9833;
    const WHOLE: i32 = 9834;
    let shelf = Shelf::default()
        .item(COINS, "coins", Kind::Stack)
        .item(ORE, "ore", Kind::Plain)
        .item(CORE, "core", Kind::Plain)
        .item(LEFT, "left", Kind::Plain)
        .item(RIGHT, "right", Kind::Plain)
        .item(WHOLE, "whole", Kind::Plain)
        .shop(ORE, 1, 100);
    let recipes = vec![
        Row::new("make:core", "craft")
            .inputs(json!([[ORE, 1]]))
            .outputs(json!([[CORE, 1]]))
            .build(),
        Row::new("make:left", "craft")
            .inputs(json!([[CORE, 1]]))
            .outputs(json!([[LEFT, 1]]))
            .build(),
        Row::new("make:right", "craft")
            .inputs(json!([[CORE, 1]]))
            .outputs(json!([[RIGHT, 1]]))
            .build(),
        Row::new("make:whole", "craft")
            .inputs(json!([[LEFT, 1], [RIGHT, 1]]))
            .outputs(json!([[WHOLE, 1]]))
            .build(),
    ];
    let scene = Scene::new(shelf, catalog(recipes, vec![])).coins(10);
    let plan = plan_in(&scene, WHOLE, 1, 0).expect("plan");
    let cores: Vec<&DagStep> = plan.steps.iter().filter(|s| s.item_id == CORE).collect();
    assert_eq!(cores.len(), 1);
    assert_eq!(cores[0].target_qty, 2);
    assert!(
        matches!(&cores[0].op, DagNodeOp::CraftUseOn(p) if (p.processes, p.attempts) == (2, 2)),
        "{:?}",
        cores[0].op
    );
}

#[test]
fn without_the_bank_a_plan_that_needs_several_trips_is_refused() {
    let mut scene = smithy();
    scene.stock.held.insert(HAMMER, 1);
    scene.stock.held.insert(PICKAXE, 1);
    use crate::acquire::SourceSet;
    let no_bank = SourceSet::PACK
        | SourceSet::WORN
        | SourceSet::SHOP
        | SourceSet::GROUND
        | SourceSet::GATHER
        | SourceSet::CRAFT;
    let refused = scene.plan_with(NAILS, 30, no_bank, 0);
    assert!(
        matches!(refused, Err(BlockReason::NoSpace { slots_needed }) if slots_needed > 28),
        "{refused:?}"
    );
    assert_eq!(
        plan_in(&scene, NAILS, 30, 0).expect("with the bank").trips,
        2
    );
}

#[test]
fn empties_a_trip_hands_back_are_banked_and_claimed_by_the_next_trip() {
    let scene = drink_scene();
    let plan = plan_in(&scene, DRINK, 12, 20).expect("plan");
    assert_eq!(plan.trips, 2);
    assert!(u32::from(plan.peak_working_slots) <= 8);
    let jugs = |keep: fn(&DagNodeOp) -> bool| {
        plan.steps
            .iter()
            .filter(|step| step.item_id == JUG && keep(&step.op))
            .map(|step| step.target_qty)
            .sum::<i32>()
    };
    let banked = jugs(|op| *op == DagNodeOp::InBank);
    let bought = jugs(|op| matches!(op, DagNodeOp::ShopBuy { .. }));
    assert!(banked > 0, "the empties come back out of the bank");
    assert_eq!(banked + bought, 12);
    assert_eq!(
        jugs(|op| *op == DagNodeOp::InPack),
        0,
        "the pack starts the trip empty"
    );
    assert!(plan.initial_withdrawals.iter().all(|row| row.id != JUG));
}
