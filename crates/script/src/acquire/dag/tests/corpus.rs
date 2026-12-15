//! The worked quest items, planned against the embedded revision-289 content.
//!
//! Each test skips where the build embeds no local game data.

use super::fake::all_sources;
use super::real::{real, Player, Real};
use crate::acquire::dag::{
    CatalogSupply, DagNodeOp, DagPlan, DagStep, DagVerdict, HarvestOp, Supply,
};
use crate::acquire::{BlockReason, SourceSet};
use api::gather_methods::known_rows;
use std::sync::Arc;

const BASE: SourceSet = SourceSet::PACK.or(SourceSet::WORN).or(SourceSet::BANK);

fn no_ground() -> SourceSet {
    BASE | SourceSet::SHOP | SourceSet::GATHER | SourceSet::CRAFT
}

fn no_shop() -> SourceSet {
    BASE | SourceSet::GROUND | SourceSet::GATHER | SourceSet::CRAFT
}

fn plan_of(verdict: Result<DagVerdict, BlockReason>) -> DagPlan {
    match verdict {
        Ok(DagVerdict::Plan(plan)) => plan,
        other => panic!("expected a plan, got {other:?}"),
    }
}

fn recipe(op: &DagNodeOp) -> Option<&str> {
    match op {
        DagNodeOp::Smelt(process)
        | DagNodeOp::Smith(process)
        | DagNodeOp::CraftUseOn(process)
        | DagNodeOp::Cook(process)
        | DagNodeOp::SpinWheel(process) => Some(&process.recipe),
        _ => None,
    }
}

fn recipes(plan: &DagPlan) -> Vec<&str> {
    plan.steps
        .iter()
        .filter_map(|step| recipe(&step.op))
        .collect()
}

fn method(op: &DagNodeOp) -> Option<&str> {
    match op {
        DagNodeOp::GatherNode {
            harvest: HarvestOp::Catalog { method },
        } => Some(method),
        _ => None,
    }
}

fn leaves(plan: &DagPlan) -> usize {
    plan.steps
        .iter()
        .filter(|step| matches!(step.op, DagNodeOp::ShopBuy { .. } | DagNodeOp::GroundTake))
        .count()
}

fn qty_of(steps: &[(String, &DagStep)], alias: &str) -> Option<i32> {
    steps
        .iter()
        .find(|(name, _)| name == alias)
        .map(|(_, step)| step.target_qty)
}

/// Every shop, gather method and world harvest of a free-world plan is one a
/// free world can use: a shop with a keeper in the free zones that has stock,
/// a method with a placement there, a harvest the content loads there.
fn assert_free_world_reachable(real: &Real, player: &Player<'_>, plan: &DagPlan) {
    for step in plan.steps.iter() {
        let item = player.alias(step.item_id);
        match &step.op {
            DagNodeOp::ShopBuy { .. } => assert!(
                api::recipes::shop_offers(&real.data, &real.recipes, step.item_id)
                    .any(|offer| !offer.members && offer.baseline > 0),
                "{item} is bought where only a members world can shop"
            ),
            DagNodeOp::GatherNode {
                harvest: HarvestOp::Catalog { method },
            } => {
                let found = real.gather.method(method).expect("planned method");
                assert!(
                    known_rows(&found.spots)
                        .iter()
                        .any(|spot| real.recipes.free_tile(spot.origin.x, spot.origin.z)),
                    "{method} for {item} has no placement in a free zone"
                );
            }
            DagNodeOp::GatherNode {
                harvest: HarvestOp::World { harvest, .. },
            } => assert!(
                real.recipes
                    .harvests()
                    .iter()
                    .any(|row| row.id == *harvest && !row.members_only()),
                "{harvest} for {item} is members only"
            ),
            _ => {}
        }
    }
}

macro_rules! with_real {
    ($real:ident) => {
        let Some($real) = real() else { return };
    };
}

#[test]
fn items_with_no_recipe_are_taken_from_the_ground() {
    with_real!(real);
    for (alias, qty) in [("woodplank", 3), ("snape_grass", 1), ("redberries", 3)] {
        let player = Player::new(&real, true);
        let plan = plan_of(player.verdict(alias, qty, all_sources()));
        assert_eq!(plan.steps.len(), 1, "{alias}");
        assert_eq!(plan.steps[0].op, DagNodeOp::GroundTake, "{alias}");
        assert_eq!(plan.steps[0].target_qty, qty, "{alias}");
    }
}

#[test]
fn twelve_nails_are_six_steel_bars_mined_smelted_and_smithed() {
    with_real!(real);
    let player = Player::new(&real, true)
        .skill("smithing", 40)
        .skill("mining", 40);
    let plan = plan_of(player.verdict("nails", 12, all_sources()));
    assert_eq!(recipes(&plan), ["smelt:steel_bar", "smith:nails"]);
    let steps = player.steps(&plan);
    let quantities = ["steel_bar", "iron_ore", "coal"].map(|alias| qty_of(&steps, alias));
    assert_eq!(quantities, [Some(6), Some(6), Some(12)]);
    let mined: Vec<_> = plan
        .steps
        .iter()
        .filter_map(|step| method(&step.op))
        .collect();
    assert_eq!(mined, ["mining.iron", "mining.coal"]);
    assert_eq!(
        leaves(&plan),
        2,
        "one pickaxe and one hammer, shared by every step"
    );
    assert_eq!(plan.trips, 1);
}

#[test]
fn thirty_nails_do_not_fit_one_pack() {
    with_real!(real);
    let player = Player::new(&real, true)
        .skill("smithing", 40)
        .skill("mining", 40);
    let plan = plan_of(player.verdict("nails", 30, all_sources()));
    let nails = plan.steps.last().expect("root step");
    assert_eq!((nails.target_qty, nails.bank_between_batches), (30, true));
    assert!(nails.batch_qty < 30 && plan.trips >= 2);
    assert!(u32::from(plan.peak_working_slots) <= 28);
}

#[test]
fn the_unstrung_and_strung_yew_bows_keep_their_own_ids() {
    with_real!(real);
    let player = Player::new(&real, true)
        .coins(2000)
        .skill("woodcutting", 70)
        .skill("fletching", 70)
        .skill("crafting", 20);
    assert_ne!(
        player.id("unstrung_yew_shortbow"),
        player.id("yew_shortbow")
    );
    let plan = plan_of(player.verdict("yew_shortbow", 1, all_sources()));
    assert_eq!(
        recipes(&plan),
        [
            "fletch:unstrung_yew_shortbow:yew_logs",
            "spin:bow_string",
            "fletch:yew_shortbow:string"
        ]
    );
    let made: Vec<i32> = plan
        .steps
        .iter()
        .filter(|s| recipe(&s.op).is_some())
        .map(|s| s.item_id)
        .collect();
    let ids = ["unstrung_yew_shortbow", "bow_string", "yew_shortbow"].map(|alias| player.id(alias));
    assert_eq!(made, ids);
    assert!(plan
        .steps
        .iter()
        .any(|step| method(&step.op) == Some("woodcutting.yew")));
}

#[test]
fn a_gold_ring_is_a_spawn_or_a_mined_smelted_and_moulded_bar() {
    with_real!(real);
    let player = Player::new(&real, true)
        .coins(100)
        .skill("mining", 45)
        .skill("smithing", 45)
        .skill("crafting", 10);
    let spawn = plan_of(player.verdict("gold_ring", 1, all_sources()));
    assert_eq!(spawn.steps.len(), 1);
    let made = plan_of(player.verdict("gold_ring", 1, no_ground()));
    assert_eq!(recipes(&made), ["smelt:gold_bar", "craft:gold_ring"]);
    let bought: i64 = made
        .steps
        .iter()
        .filter_map(|step| match step.op {
            DagNodeOp::ShopBuy { est_cost_gp } => Some(est_cost_gp),
            _ => None,
        })
        .sum();
    assert_eq!(
        made.coin_reserve, bought,
        "the reserve is what the shop steps cost"
    );
    assert!(
        player
            .steps(&made)
            .iter()
            .any(|(alias, step)| alias == "ring_mould"
                && matches!(step.op, DagNodeOp::ShopBuy { .. }))
    );
}

#[test]
fn iron_bars_mine_extra_ore_for_the_half_that_evaporates() {
    with_real!(real);
    let player = Player::new(&real, true)
        .coins(50)
        .skill("mining", 20)
        .skill("smithing", 20);
    let plan = plan_of(player.verdict("iron_bar", 2, no_ground()));
    let ore = plan
        .steps
        .iter()
        .find(|step| method(&step.op) == Some("mining.iron"))
        .expect("ore");
    assert_eq!(ore.target_qty, 6);
    assert!(
        matches!(&plan.steps.last().expect("bar").op, DagNodeOp::Smelt(p) if p.processes == 2 && p.attempts == 6)
    );
}

#[test]
fn steel_bars_need_two_coal_to_the_ore() {
    with_real!(real);
    let player = Player::new(&real, true)
        .skill("mining", 40)
        .skill("smithing", 40);
    let plan = plan_of(player.verdict("steel_bar", 2, all_sources()));
    let steps = player.steps(&plan);
    let quantities = ["iron_ore", "coal"].map(|alias| qty_of(&steps, alias));
    assert_eq!(quantities, [Some(2), Some(4)]);
}

#[test]
fn soft_clay_and_the_unfired_bowl_work_on_a_free_world() {
    with_real!(real);
    let player = Player::new(&real, false)
        .coins(20)
        .skill("mining", 5)
        .skill("crafting", 10);
    let clay = plan_of(player.verdict("softclay", 1, no_ground()));
    assert_eq!(recipes(&clay), ["craft:softclay:jug_water"]);
    assert!(clay
        .steps
        .iter()
        .any(|step| method(&step.op) == Some("mining.clay")));
    let bowl = plan_of(player.verdict("bowl_unfired", 1, no_ground()));
    assert_eq!(
        recipes(&bowl),
        ["craft:softclay:jug_water", "craft:bowl_unfired"]
    );
}

#[test]
fn balls_of_wool_are_bought_or_sheared_and_spun() {
    with_real!(real);
    let members = Player::new(&real, true).coins(100).skill("crafting", 5);
    let bought = plan_of(members.verdict("ball_of_wool", 20, all_sources()));
    assert!(matches!(bought.steps[0].op, DagNodeOp::ShopBuy { .. }) && bought.steps.len() == 1);
    let player = Player::new(&real, false).coins(100).skill("crafting", 5);
    for (qty, sources) in [(20, all_sources()), (3, no_shop())] {
        let spun = plan_of(player.verdict("ball_of_wool", qty, sources));
        assert_eq!(recipes(&spun), ["spin:ball_of_wool"]);
        let shear = spun
            .steps
            .iter()
            .find(|step| step.item_id == player.id("wool"))
            .expect("wool");
        assert!(
            matches!(&shear.op, DagNodeOp::GatherNode { harvest: HarvestOp::World { harvest, .. } } if &**harvest == "npc:wool")
        );
        assert!(spun
            .steps
            .iter()
            .all(|step| step.item_id != player.id("ball_of_wool")
                || !matches!(step.op, DagNodeOp::ShopBuy { .. })));
        assert_free_world_reachable(&real, &player, &spun);
    }
}

#[test]
fn flour_is_bought_or_milled_from_picked_grain() {
    with_real!(real);
    let player = Player::new(&real, true).coins(50);
    let bought = plan_of(player.verdict("pot_flour", 1, all_sources()));
    assert!(matches!(bought.steps[0].op, DagNodeOp::ShopBuy { .. }) && bought.steps.len() == 1);
    let milled = plan_of(player.verdict("pot_flour", 1, no_shop()));
    assert_eq!(recipes(&milled), ["mill:pot_flour"]);
    assert_eq!(milled.steps.len(), 3, "grain, an empty pot, the mill");
}

#[test]
fn bread_is_bought_or_baked_from_dough() {
    with_real!(real);
    let player = Player::new(&real, true).coins(100).skill("cooking", 10);
    let bought = plan_of(player.verdict("bread", 3, no_ground()));
    assert!(matches!(bought.steps[0].op, DagNodeOp::ShopBuy { .. }) && bought.steps.len() == 1);
    let free = Player::new(&real, false).coins(100).skill("cooking", 10);
    let baked = plan_of(free.verdict("bread", 3, no_shop()));
    assert_eq!(
        recipes(&baked),
        [
            "mill:pot_flour",
            "combine:bread_dough:bucket_water",
            "cook:bread:bread_dough"
        ]
    );
    assert_free_world_reachable(&real, &free, &baked);
    let bake = baked.steps.last().expect("bread step");
    assert!(
        matches!(&bake.op, DagNodeOp::Cook(p) if p.processes == 3 && p.attempts > 3),
        "burn margin"
    );
    let shopped = plan_of(free.verdict("bread", 3, no_ground()));
    assert!(
        !matches!(shopped.steps[..], [ref only] if matches!(only.op, DagNodeOp::ShopBuy { .. }))
    );
    assert_free_world_reachable(&real, &free, &shopped);
}

#[test]
fn bronze_bars_are_bought_or_smelted_from_copper_and_tin() {
    with_real!(real);
    let player = Player::new(&real, false)
        .coins(100)
        .skill("mining", 10)
        .skill("smithing", 5);
    let bought = plan_of(player.verdict("bronze_bar", 4, all_sources()));
    assert!(matches!(bought.steps[0].op, DagNodeOp::ShopBuy { .. }));
    let smelted = plan_of(player.verdict("bronze_bar", 4, no_shop()));
    assert_eq!(leaves(&smelted), 1, "the pickaxe");
    let equipped = plan_of(
        Player::new(&real, false)
            .carry("bronze_pickaxe", 1)
            .skill("mining", 10)
            .skill("smithing", 5)
            .verdict("bronze_bar", 4, no_shop()),
    );
    assert_eq!(leaves(&equipped), 0, "a carried pickaxe needs no leaf");
    let mined: Vec<_> = smelted
        .steps
        .iter()
        .filter_map(|step| method(&step.op))
        .collect();
    assert_eq!(mined, ["mining.copper", "mining.tin"]);
    assert_eq!(recipes(&smelted), ["smelt:bronze_bar"]);
}

#[test]
fn molten_glass_is_sand_and_burnt_seaweed_in_a_furnace() {
    with_real!(real);
    let player = Player::new(&real, true)
        .skill("crafting", 5)
        .skill("cooking", 5);
    let plan = plan_of(player.verdict("molten_glass", 1, all_sources()));
    assert_eq!(
        recipes(&plan),
        ["cook:soda_ash:seaweed", "smelt:molten_glass"]
    );
}

#[test]
fn trout_is_a_rod_feathers_a_fishing_spot_and_a_fire_with_a_burn_margin() {
    with_real!(real);
    let player = Player::new(&real, false)
        .coins(100)
        .skill("fishing", 30)
        .skill("cooking", 20);
    let plan = plan_of(player.verdict("trout", 10, no_ground()));
    let fish = plan
        .steps
        .iter()
        .find(|step| step.item_id == player.id("raw_trout"))
        .expect("raw trout");
    assert_eq!(fish.target_qty, 14);
    assert!(method(&fish.op).is_some_and(|m| m.starts_with("fishing.")));
    let feathers = plan
        .steps
        .iter()
        .find(|step| step.item_id == player.id("feather"))
        .expect("bait");
    assert_eq!(feathers.target_qty, 14);
    assert_eq!(recipes(&plan), ["cook:trout:raw_trout"]);
    assert_ne!(method(&fish.op), Some("fishing.loc_2027.op1"));
    assert_free_world_reachable(&real, &player, &plan);
}

#[test]
fn gather_methods_with_no_free_placement_are_members_options() {
    with_real!(real);
    let player = Player::new(&real, false);
    let supply = CatalogSupply {
        data: &real.data,
        recipes: &real.recipes,
        gather: Some(&real.gather),
        allow_wilderness: false,
        wilderness: None,
    };
    let members_only = |alias: &str, method: &str| {
        supply
            .gather_options(player.id(alias))
            .into_iter()
            .find(|option| &*option.method == method)
            .unwrap_or_else(|| panic!("{method} yields {alias}"))
            .members
    };
    for (alias, method) in [
        ("raw_trout", "fishing.loc_2027.op1"),
        ("maple_logs", "woodcutting.maple"),
        ("uncut_sapphire", "mining.gems"),
    ] {
        assert!(members_only(alias, method), "{method}");
    }
    for (alias, method) in [
        ("raw_trout", "fishing.freshfish.op1"),
        ("logs", "woodcutting.normal"),
    ] {
        assert!(!members_only(alias, method), "{method}");
    }
}

#[test]
fn a_redberry_pie_reaches_the_fourth_level_of_the_dag() {
    with_real!(real);
    let player = Player::new(&real, true).coins(200).skill("cooking", 20);
    let plan = plan_of(player.verdict("redberry_pie", 1, no_ground()));
    assert_eq!(
        recipes(&plan),
        [
            "combine:pastry_dough:jug_water",
            "combine:pie_shell",
            "combine:uncooked_redberry_pie:redberries",
            "cook:redberry_pie:uncooked_redberry_pie"
        ]
    );
}

#[test]
fn single_ingredient_items_are_one_leaf() {
    with_real!(real);
    let player = Player::new(&real, false).coins(100);
    for alias in ["leather_gloves", "silk", "needle"] {
        let plan = plan_of(player.verdict(alias, 1, all_sources()));
        assert_eq!(plan.steps.len(), 1, "{alias}");
        assert_free_world_reachable(&real, &player, &plan);
    }
    let members = Player::new(&real, true).coins(100);
    let rope = plan_of(members.verdict("rope", 1, no_ground()));
    assert!(matches!(rope.steps[..], [ref only] if matches!(only.op, DagNodeOp::ShopBuy { .. })));
}

#[test]
fn rope_on_a_free_world_is_a_spawn_because_every_shop_that_sells_it_is_members_only() {
    with_real!(real);
    let free = Player::new(&real, false).coins(100);
    let spawn = plan_of(free.verdict("rope", 1, all_sources()));
    assert_eq!(spawn.steps.len(), 1);
    assert_eq!(spawn.steps[0].op, DagNodeOp::GroundTake);
    assert_eq!(
        free.verdict("rope", 1, no_ground()),
        Err(BlockReason::SupplyMissing)
    );
}

#[test]
fn the_honest_boundaries_refuse_with_the_actionable_reason() {
    with_real!(real);
    let scimitar = real
        .data
        .item_by_alias("rune_scimitar")
        .expect("rune scimitar")
        .id;
    let need = real
        .recipes
        .by_output_id(scimitar)
        .next()
        .expect("smithing recipe")
        .level;
    let smith = Player::new(&real, true)
        .coins(500)
        .skill("smithing", need - 1)
        .skill("mining", 90);
    assert_eq!(
        smith.verdict("rune_scimitar", 1, all_sources()),
        Err(BlockReason::MissingSkill {
            skill: "smithing",
            have: need - 1,
            need,
            step_item: Arc::from("rune_scimitar"),
        })
    );
    let drop_only = Player::new(&real, true).coins(500);
    assert_eq!(
        drop_only.verdict("limpwurt_root", 20, all_sources()),
        Err(BlockReason::SupplyMissing)
    );
    let free = Player::new(&real, false);
    assert_eq!(
        free.verdict("snape_grass", 1, all_sources()),
        Err(BlockReason::MembersOnlyItem {
            step_item: Arc::from("snape_grass")
        })
    );
}

#[test]
fn a_mould_sold_outside_the_curated_shops_reports_its_price_when_coins_are_short() {
    with_real!(real);
    let mould = real
        .data
        .item_by_alias("ring_mould")
        .expect("ring mould")
        .id;
    let cheapest = api::recipes::shop_offers(&real.data, &real.recipes, mould)
        .map(|offer| offer.unit_price)
        .min()
        .expect("some shop sells the mould");
    assert_eq!(
        Player::new(&real, false).verdict("ring_mould", 1, all_sources()),
        Err(BlockReason::TooFewCoins {
            needed: cheapest,
            held: 0,
            banked: 0
        })
    );
}

#[test]
fn one_level_short_of_the_nail_gate_refuses_before_any_world_work() {
    with_real!(real);
    let nails = real.data.item_by_alias("nails").expect("nails").id;
    let need = real
        .recipes
        .by_output_id(nails)
        .next()
        .expect("smithing recipe")
        .level;
    let player = Player::new(&real, true)
        .coins(500)
        .skill("smithing", need - 1)
        .skill("mining", 40);
    assert!(matches!(
        player.verdict("nails", 12, all_sources()),
        Err(BlockReason::MissingSkill { skill: "smithing", have, need: gate, .. }) if have == need - 1 && gate == need
    ));
}

#[test]
fn an_unseen_bank_is_scanned_before_a_real_plan_is_made() {
    with_real!(real);
    let mut player = Player::new(&real, true)
        .skill("smithing", 40)
        .skill("mining", 40);
    player.stock.origin = Some(api::bank_memory::Origin::Hint);
    assert_eq!(
        player.verdict("nails", 12, all_sources()),
        Ok(DagVerdict::NeedsBankScan)
    );
}

#[test]
fn iron_bar_uses_wilderness_spawn_at_level_one_only_when_allowed() {
    with_real!(real);
    let low_safe = Player::new(&real, true)
        .skill("mining", 1)
        .skill("smithing", 1)
        .coins(500);
    // Without wilderness, level-1 account cannot grab the Wilderness iron bar spawn and fails on smelting skill.
    assert!(matches!(
        low_safe.verdict("iron_bar", 1, all_sources()),
        Err(BlockReason::MissingSkill { .. })
    ));
    // Requesting ground method explicitly surfaces WildernessDisabled cleanly.
    assert!(matches!(
        low_safe.verdict(
            "iron_bar",
            1,
            SourceSet::for_method(crate::acquire::AcquireMethod::Ground)
        ),
        Err(BlockReason::WildernessDisabled { .. })
    ));
    // With wilderness enabled, zero-stat account grabs the Wilderness ground spawn.
    let low_wildy = Player::new(&real, true)
        .allow_wilderness(true)
        .skill("mining", 1)
        .skill("smithing", 1);
    let Ok(DagVerdict::Plan(plan)) = low_wildy.verdict("iron_bar", 1, all_sources()) else {
        panic!("expected Wilderness GroundTake plan for iron_bar");
    };
    assert!(
        plan.steps
            .iter()
            .any(|step| matches!(step.op, DagNodeOp::GroundTake)),
        "expected GroundTake step in {plan:?}"
    );
    // Without wilderness, Mining 15 + Smithing 15 mines and smelts safely.
    let skilled_safe = Player::new(&real, true)
        .skill("mining", 15)
        .skill("smithing", 15)
        .coins(500);
    let Ok(DagVerdict::Plan(smelt_plan)) = skilled_safe.verdict("iron_bar", 1, all_sources())
    else {
        panic!("expected mine+smelt plan for iron_bar with 15/15");
    };
    assert!(
        smelt_plan
            .steps
            .iter()
            .any(|step| matches!(step.op, DagNodeOp::Smelt(_))),
        "expected Smelt step in {smelt_plan:?}"
    );
}
