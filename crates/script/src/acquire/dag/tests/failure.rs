//! Every way a request refuses or defers, before any valid plan.

use super::fake::*;
use crate::acquire::dag::{
    DagNodeOp, DagVerdict, GatherOption, SkillGate, SkillLevels, StatLevels,
};
use crate::acquire::{BlockReason, SourceSet};
use api::bank_memory::Origin;
use api::snapshot::StatView;
use serde_json::json;
use std::sync::Arc;

fn name(text: &str) -> Arc<str> {
    Arc::from(text)
}

fn smithy() -> Scene {
    Scene::new(
        smithy_shelf(),
        catalog(smithy_recipes(), vec![harvest_flax()]),
    )
}

fn trained() -> Scene {
    smithy()
        .skill("smithing", 40)
        .skill("mining", 40)
        .coins(100)
}

fn chain_link(upper: i32) -> serde_json::Value {
    Row::new(&format!("link:{upper}"), "craft")
        .inputs(json!([[upper + 1, 1]]))
        .outputs(json!([[upper, 1]]))
        .build()
}

fn chain_scene(leaf: i32) -> Scene {
    let links = (9101..=9105).map(chain_link).collect();
    let shelf = (9101..=9106)
        .fold(Shelf::default(), |shelf, id| {
            shelf.item(id, "link", Kind::Plain)
        })
        .item(COINS, "coins", Kind::Stack)
        .shop(leaf, 1, 5);
    Scene::new(shelf, catalog(links, vec![])).coins(10)
}

#[test]
fn mutually_recipe_made_items_end_in_a_refusal_not_a_loop() {
    let recipes = vec![
        Row::new("make:a", "craft")
            .inputs(json!([[9002, 1]]))
            .outputs(json!([[9001, 1]]))
            .build(),
        Row::new("make:b", "craft")
            .inputs(json!([[9001, 1]]))
            .outputs(json!([[9002, 1]]))
            .build(),
    ];
    let shelf = Shelf::default()
        .item(9001, "a", Kind::Plain)
        .item(9002, "b", Kind::Plain);
    let scene = Scene::new(shelf, catalog(recipes, vec![]));
    assert_eq!(scene.plan(9001, 1), Err(BlockReason::SupplyMissing));
}

#[test]
fn a_cycle_is_skipped_for_the_branch_that_can_be_bought() {
    let recipes = vec![
        Row::new("make:a", "craft")
            .inputs(json!([[9002, 1]]))
            .outputs(json!([[9001, 1]]))
            .build(),
        Row::new("make:b", "craft")
            .inputs(json!([[9001, 1]]))
            .outputs(json!([[9002, 1]]))
            .build(),
    ];
    let shelf = Shelf::default()
        .item(9001, "a", Kind::Plain)
        .item(9002, "b", Kind::Plain)
        .item(COINS, "coins", Kind::Stack)
        .shop(9002, 3, 5);
    let plan = Scene::new(shelf, catalog(recipes, vec![]))
        .coins(10)
        .plan(9001, 1)
        .expect("buy b, make a");
    let ops: Vec<_> = plan
        .steps
        .iter()
        .map(|step| (step.item_id, matches!(step.op, DagNodeOp::ShopBuy { .. })))
        .collect();
    assert_eq!(ops, vec![(9002, true), (9001, false)]);
}

#[test]
fn a_chain_four_levels_deep_plans_and_a_fifth_level_refuses() {
    assert!(
        chain_scene(9105).plan(9101, 1).is_ok(),
        "a shop at depth 4 ends the chain"
    );
    assert_eq!(
        chain_scene(9106).plan(9101, 1),
        Err(BlockReason::SupplyMissing)
    );
}

#[test]
fn one_level_short_of_the_smithing_gate_names_have_and_need() {
    let scene = smithy()
        .skill("smithing", 33)
        .skill("mining", 40)
        .coins(100);
    assert_eq!(
        scene.plan(NAILS, 12),
        Err(BlockReason::MissingSkill {
            skill: "smithing",
            have: 33,
            need: 34,
            step_item: name("steel_nails"),
        })
    );
}

#[test]
fn an_unobserved_stat_never_satisfies_a_gate() {
    let scene = smithy().coins(100);
    assert!(matches!(
        scene.plan(NAILS, 1),
        Err(BlockReason::MissingSkill {
            have: 0,
            need: 34,
            ..
        })
    ));
}

#[test]
fn the_smallest_stat_gap_is_the_one_reported() {
    let scene = smithy()
        .skill("smithing", 40)
        .skill("mining", 20)
        .coins(100);
    assert!(matches!(
        scene.plan(STEEL_BAR, 1),
        Err(BlockReason::MissingSkill {
            skill: "mining",
            have: 20,
            need: 30,
            ..
        })
    ));
}

#[test]
fn members_content_on_a_free_world_is_refused_as_members_only() {
    let mut scene = smithy()
        .skill("fletching", 70)
        .skill("crafting", 20)
        .skill("woodcutting", 70)
        .coins(300);
    scene.members = false;
    assert_eq!(
        scene.plan(YEW_SHORTBOW, 1),
        Err(BlockReason::MembersOnlyItem {
            step_item: name("yew_shortbow")
        })
    );
}

#[test]
fn a_shop_item_with_no_coins_reports_what_was_needed_held_and_banked() {
    let scene = smithy();
    assert_eq!(
        scene.plan(RING_MOULD, 1),
        Err(BlockReason::TooFewCoins {
            needed: 5,
            held: 0,
            banked: 0
        })
    );
    let mut banked = smithy();
    banked.stock.banked.insert(COINS, 3);
    assert_eq!(
        banked.plan(RING_MOULD, 1),
        Err(BlockReason::TooFewCoins {
            needed: 5,
            held: 0,
            banked: 3
        })
    );
}

#[test]
fn coins_are_spent_once_across_branches() {
    let scene = trained().coins(1);
    assert!(matches!(
        scene.plan(NAILS, 1),
        Err(BlockReason::TooFewCoins {
            needed: 1,
            held: 0,
            banked: 0
        })
    ));
}

#[test]
fn a_quest_gated_gather_method_names_the_quest() {
    let mut option = mining("mining.iron", 15);
    option.quests.push(name("dragon"));
    let shelf = smithy_shelf()
        .gather(9300, option)
        .item(9300, "dragon_ore", Kind::Plain);
    let scene = Scene::new(shelf, catalog(vec![], vec![]))
        .skill("mining", 40)
        .coins(10);
    assert_eq!(
        scene.plan(9300, 1),
        Err(BlockReason::MissingQuest {
            quest: name("dragon"),
            step_item: name("dragon_ore")
        })
    );
}

#[test]
fn an_unseen_bank_defers_to_a_scan_before_any_gathering() {
    for origin in [Origin::Unknown, Origin::Hint] {
        let mut scene = trained();
        scene.stock.origin = Some(origin);
        assert_eq!(
            scene.plan_with(NAILS, 12, all_sources(), 0),
            Ok(DagVerdict::NeedsBankScan),
            "{origin:?}"
        );
    }
}

#[test]
fn without_the_bank_source_an_unseen_bank_is_not_waited_for() {
    let mut scene = trained();
    scene.stock.origin = Some(origin_unknown());
    let sources = all_sources_but_bank();
    assert!(matches!(
        scene.plan_with(NAILS, 2, sources, 0),
        Ok(DagVerdict::Plan(_))
    ));
}

fn origin_unknown() -> Origin {
    Origin::Unknown
}

fn all_sources_but_bank() -> SourceSet {
    SourceSet::PACK | SourceSet::WORN | SourceSet::SHOP | SourceSet::GATHER | SourceSet::CRAFT
}

#[test]
fn a_request_the_pack_covers_needs_no_plan() {
    let mut scene = trained();
    scene.stock.held.insert(NAILS, 12);
    assert_eq!(
        scene.plan_with(NAILS, 12, all_sources(), 0),
        Ok(DagVerdict::Satisfied)
    );
}

#[test]
fn a_nearly_full_pack_refuses_with_the_slots_one_unit_needs() {
    let scene = trained();
    assert_eq!(
        scene.plan_with(NAILS, 2, all_sources(), 27),
        Err(BlockReason::NoSpace { slots_needed: 5 })
    );
}

#[test]
fn recipes_stay_closed_when_the_craft_source_is_not_allowed() {
    let sources = SourceSet::PACK | SourceSet::BANK | SourceSet::SHOP | SourceSet::GATHER;
    assert_eq!(
        trained().plan_with(NAILS, 2, sources, 0),
        Err(BlockReason::SupplyMissing)
    );
}

#[test]
fn a_recipe_behind_a_quest_names_the_quest_until_it_is_complete() {
    const CLAWS: i32 = 9910;
    const BAR: i32 = 9911;
    let shelf = Shelf::default()
        .item(COINS, "coins", Kind::Stack)
        .item(BAR, "bronze_bar", Kind::Plain)
        .item(CLAWS, "bronze_claws", Kind::Plain)
        .shop(BAR, 1, 10);
    let recipes = vec![Row::new("smith:bronze_claws", "smith")
        .quest("death")
        .inputs(json!([[BAR, 2]]))
        .outputs(json!([[CLAWS, 1]]))
        .build()];
    let mut scene = Scene::new(shelf, catalog(recipes, vec![])).coins(10);
    let missing = Err(BlockReason::MissingQuest {
        quest: name("death"),
        step_item: name("bronze_claws"),
    });
    assert_eq!(scene.plan(CLAWS, 1), missing, "an unobserved quest");
    scene.quests.0.insert("death", false);
    assert_eq!(scene.plan(CLAWS, 1), missing, "an unfinished quest");
    scene.quests.0.insert("death", true);
    assert!(scene.plan(CLAWS, 1).is_ok());
}

#[test]
fn an_unobserved_stat_fails_even_a_level_zero_gate() {
    const LOGS: i32 = 9920;
    let option = GatherOption {
        method: name("woodcutting.normal"),
        gates: vec![SkillGate {
            skill: "woodcutting",
            level: 0,
        }],
        quests: Vec::new(),
        members: false,
        tools: Vec::new(),
        consumes: Vec::new(),
    };
    let shelf = Shelf::default()
        .item(COINS, "coins", Kind::Stack)
        .item(LOGS, "logs", Kind::Plain)
        .gather(LOGS, option);
    let scene = Scene::new(shelf, catalog(vec![], vec![])).coins(10);
    assert!(matches!(
        scene.plan(LOGS, 1),
        Err(BlockReason::MissingSkill {
            skill: "woodcutting",
            need: 0,
            ..
        })
    ));
    assert!(scene.skill("woodcutting", 0).plan(LOGS, 1).is_ok());
}

#[test]
fn a_stat_table_before_the_first_stat_packet_observes_no_level() {
    let slot = (0..api::snapshot::stat_count())
        .find(|index| api::snapshot::stat_name(*index) == "mining")
        .expect("mining slot");
    let table = |base, effective, used| {
        [StatView {
            index: i32::try_from(slot).expect("slot"),
            name: "mining".to_owned(),
            effective,
            base,
            xp: 0,
            used,
        }]
    };
    let level = |stats: &[StatView]| StatLevels(stats).level("mining");
    assert_eq!(
        level(&table(0, 0, true)),
        None,
        "base 0 is the pre-packet table"
    );
    assert_eq!(level(&table(60, 60, false)), None, "an unused slot");
    assert_eq!(
        level(&table(60, 58, true)),
        Some(58),
        "a drained stat counts as it is"
    );
}

fn wide_scene(inputs: i32) -> Scene {
    const PRODUCT: i32 = 9900;
    let parts: Vec<i32> = (0..inputs).map(|part| 9901 + part).collect();
    let mut shelf =
        Shelf::default()
            .item(COINS, "coins", Kind::Stack)
            .item(PRODUCT, "product", Kind::Stack);
    for part in &parts {
        shelf = shelf.item(*part, "part", Kind::Stack).shop(*part, 1, 10);
    }
    let wanted: Vec<_> = parts.iter().map(|part| json!([part, 1])).collect();
    let recipes = vec![Row::new("make:product", "craft")
        .inputs(json!(wanted))
        .outputs(json!([[PRODUCT, 1]]))
        .build()];
    Scene::new(shelf, catalog(recipes, vec![])).coins(1000)
}

#[test]
fn a_plan_never_has_more_than_thirty_two_world_steps() {
    assert!(matches!(
        wide_scene(31).plan(9900, 1),
        Err(BlockReason::NoSpace { .. })
    ));
    assert_eq!(
        wide_scene(32).plan(9900, 1),
        Err(BlockReason::SupplyMissing)
    );
}
