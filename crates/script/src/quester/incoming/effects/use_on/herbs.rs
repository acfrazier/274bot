//! Herb, potion and vial receipts.
use super::super::{exchange, Effects, Facts, Receipt};

pub(super) const RECEIPTS: &[(&str, Receipt)] = &[
    ("harralander", harralander),
    ("blamish_snail_slime", blamish_snail_slime),
    ("tarromin", tarromin),
    ("ashes", ashes),
    ("ranarr_weed", ranarr_weed),
    ("eadgar_troll_thistle", eadgar_troll_thistle),
    ("pestle_and_mortar", pestle_and_mortar),
    ("eadgar_ground_troll_thistle", eadgar_ground_troll_thistle),
    ("poison", poison),
    ("vial_empty", vial_empty),
    ("blamish_oil", blamish_oil),
];


/// Receipt for harralander.
fn harralander(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // herblore.rs2:10-14,32-33 deletes both potion ingredients, or
            // just the grindable; the pestle and mortar is retained.
            ("harralander", "vial_water", _) => {
                exchange(&[("harralander", 1), ("vial_water", 1)], "harralandervial")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for blamish snail slime.
fn blamish_snail_slime(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("blamish_snail_slime", "harralandervial", _) => exchange(
                &[("blamish_snail_slime", 1), ("harralandervial", 1)],
                "blamish_oil",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for tarromin.
fn tarromin(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("tarromin", "vial_water", _) => {
                exchange(&[("tarromin", 1), ("vial_water", 1)], "tarrominvial")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for ashes.
fn ashes(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("ashes", "tarrominvial", _) => {
                exchange(&[("ashes", 1), ("tarrominvial", 1)], "mort_serum3")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for ranarr weed.
fn ranarr_weed(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("ranarr_weed", "vial_water", _) => {
                exchange(&[("ranarr_weed", 1), ("vial_water", 1)], "ranarrvial")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for eadgar troll thistle.
fn eadgar_troll_thistle(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("eadgar_troll_thistle", _, _) => {
                exchange(&[("eadgar_troll_thistle", 1)], "eadgar_dried_troll_thistle")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for pestle and mortar.
fn pestle_and_mortar(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("pestle_and_mortar", "eadgar_dried_troll_thistle", _) => exchange(
                &[("eadgar_dried_troll_thistle", 1)],
                "eadgar_ground_troll_thistle",
            ),
            ("pestle_and_mortar", "tbwt_poorly_cooked_karambwan", _) => exchange(
                &[("tbwt_poorly_cooked_karambwan", 1)],
                "tbwt_poisonous_karambwan_paste",
            ),
            ("pestle_and_mortar", "tbwt_raw_karambwanji", _) => {
                exchange(&[("tbwt_raw_karambwanji", 1)], "tbwt_raw_karambwanji_paste")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for eadgar ground troll thistle.
fn eadgar_ground_troll_thistle(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("eadgar_ground_troll_thistle", "ranarrvial", _) => exchange(
                &[("eadgar_ground_troll_thistle", 1), ("ranarrvial", 1)],
                "eadgar_ground_troll_thistle_potion",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for poison.
fn poison(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_haunted.rs2:75-79.
            ("poison", "fish_food", _) => {
                exchange(&[("poison", 1), ("fish_food", 1)], "poisoned_fish_food")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for vial empty.
fn vial_empty(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("vial_empty", _, "vial_water") => exchange(&[("vial_empty", 1)], "vial_water"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for blamish oil.
fn blamish_oil(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // oily_fishing_rod.rs2:4-12; quest_murder.rs2:310-314.
            ("blamish_oil", "fishing_rod", "oily_fishing_rod") => Effects {
                additional: &[("vial_empty", 1)],
                ..exchange(
                    &[("blamish_oil", 1), ("fishing_rod", 1)],
                    "oily_fishing_rod",
                )
            },
        _ => return None,
    };
    Some(effect)
}
