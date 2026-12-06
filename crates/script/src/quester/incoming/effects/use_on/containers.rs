//! Bucket and jug fill receipts.
use super::super::{exchange, Effects, Facts, Receipt};

pub(super) const RECEIPTS: &[(&str, Receipt)] = &[
    ("bucket_empty", bucket_empty),
    ("jug_empty", jug_empty),
    ("bucket_water", bucket_water),
    ("bucket_sand", bucket_sand),
    ("bucket_milk", bucket_milk),
    ("bucket_wax", bucket_wax),
    ("bucket_murkywater", bucket_murkywater),
];


/// Receipt for bucket empty.
fn bucket_empty(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("bucket_empty", _, "bucket_sand") => exchange(&[("bucket_empty", 1)], "bucket_sand"),
            ("bucket_empty", _, "bucket_water") => exchange(&[("bucket_empty", 1)], "bucket_water"),
            ("bucket_empty", _, "bucket_milk") => exchange(&[("bucket_empty", 1)], "bucket_milk"),
            // area_seers/bees.rs2:32-34.
            ("bucket_empty", _, "bucket_wax") => exchange(&[("bucket_empty", 1)], "bucket_wax"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for jug empty.
fn jug_empty(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("jug_empty", _, "jug_water") => exchange(&[("jug_empty", 1)], "jug_water"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bucket water.
fn bucket_water(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("bucket_water", _, "bucket_empty") => exchange(&[("bucket_water", 1)], "bucket_empty"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bucket sand.
fn bucket_sand(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("bucket_sand", _, "molten_glass") => Effects {
                additional: &[("bucket_empty", 1)],
                ..exchange(&[("bucket_sand", 1), ("soda_ash", 1)], "molten_glass")
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bucket milk.
fn bucket_milk(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("bucket_milk", _, "bucket_empty") => exchange(&[("bucket_milk", 1)], "bucket_empty"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bucket wax.
fn bucket_wax(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_troll_love.rs2:79-82,94-97: wax consumes a tin; sled returns one.
            ("bucket_wax", "swamp_tar", _) => exchange(
                &[("bucket_wax", 1), ("swamp_tar", 1), ("cake_tin", 1)],
                "trollromance_wax",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bucket murkywater.
fn bucket_murkywater(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // 289 quest_priestperil/trapped_drezel.rs2:147-153.
            ("bucket_murkywater", _, "bucket_blessedwater") => {
                exchange(&[("bucket_murkywater", 1)], "bucket_blessedwater")
            }
        _ => return None,
    };
    Some(effect)
}
