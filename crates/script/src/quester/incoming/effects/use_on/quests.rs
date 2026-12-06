//! Quest item receipts that do not share a kind.
use super::super::{exchange, Effects, Facts, Receipt};

pub(super) const RECEIPTS: &[(&str, Receipt)] = &[
    ("logs", logs),
    ("feather", feather),
    ("knife", knife),
    ("bronze_arrow", bronze_arrow),
    ("unlitarrow", unlitarrow),
    ("broken_glass", broken_glass),
    ("elemental_workshop_lava_bowl", elemental_workshop_lava_bowl),
    ("elemental_workshop_lava_bowl_full", elemental_workshop_lava_bowl_full),
    ("elemental_workshop_ore", elemental_workshop_ore),
    ("elemental_workshop_bar", elemental_workshop_bar),
    ("chisel", chisel),
    ("wolfbone_arrowheads", wolfbone_arrowheads),
    ("empty_ogre_bellows", empty_ogre_bellows),
    ("filled_ogre_bellow3", filled_ogre_bellow3),
    ("bronzecraftwire", bronzecraftwire),
    ("sinister_key", sinister_key),
    ("trollromance_wax", trollromance_wax),
];


/// Receipt for logs.
fn logs(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // misc_quest.rs2:8-16; weapon_poison.rs2:122-134.
            ("logs", "misc_giant_nib", _) => {
                exchange(&[("logs", 1), ("misc_giant_nib", 1)], "misc_giant_pen")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for feather.
fn feather(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("feather", "thprotodarttip", _) => {
                exchange(&[("feather", 10), ("thprotodarttip", 1)], "thprotodart")
            }
            // ogre_arrows.rs2:88-105 guards before deletion only with excess inputs.
            ("feather", "ogre_arrow_shaft", _) => Effects {
                inputs: &[("feather", 4), ("ogre_arrow_shaft", 1)],
                repeated_output: Some(("ogre_headless_arrow", 1)),
                precheck_excess: &["feather", "ogre_arrow_shaft"],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for knife.
fn knife(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("knife", "pineapple", "pineapple_chunks") => {
                exchange(&[("pineapple", 1)], "pineapple_chunks")
            }
            ("knife", "dramen_branch", "dramen_staff") => {
                exchange(&[("dramen_branch", 1)], "dramen_staff")
            }
            // ogre_arrows.rs2:34-36,60-62: random output is bounded by six.
            ("knife", "achey_tree_logs", _) => Effects {
                inputs: &[("achey_tree_logs", 1)],
                additional: &[("ogre_arrow_shaft", 6)],
                ..Effects::default()
            },
            ("knife", "banana", "tbwt_sliced_banana") => {
                exchange(&[("banana", 1)], "tbwt_sliced_banana")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bronze arrow.
fn bronze_arrow(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_upass/upass_bridge.rs2:14-20,26-30 checks only the
            // source arrow stack, not additional cloths or the retained tinderbox.
            ("bronze_arrow", "damp_cloth", "unlitarrow") => Effects {
                precheck_excess: &["bronze_arrow"],
                ..exchange(&[("bronze_arrow", 1), ("damp_cloth", 1)], "unlitarrow")
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for unlitarrow.
fn unlitarrow(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("unlitarrow", "tinderbox", "litarrow") => Effects {
                precheck_excess: &["unlitarrow"],
                ..exchange(&[("unlitarrow", 1)], "litarrow")
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for broken glass.
fn broken_glass(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_seaslug.rs2:29-40; quest_zanaris.rs2:71-87: tools remain.
            ("broken_glass", "damp_sticks", "dry_sticks") => {
                exchange(&[("damp_sticks", 1)], "dry_sticks")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for elemental workshop lava bowl.
fn elemental_workshop_lava_bowl(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_elemental_workshop.rs2:150-153,210-213,235-241,261-265.
            ("elemental_workshop_lava_bowl", _, "elemental_workshop_lava_bowl_full") => exchange(
                &[("elemental_workshop_lava_bowl", 1)],
                "elemental_workshop_lava_bowl_full",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for elemental workshop lava bowl full.
fn elemental_workshop_lava_bowl_full(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("elemental_workshop_lava_bowl_full", _, _) => Effects {
                inputs: &[("elemental_workshop_lava_bowl_full", 1)],
                outputs: &[("elemental_workshop_lava_bowl", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for elemental workshop ore.
fn elemental_workshop_ore(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("elemental_workshop_ore", _, "elemental_workshop_bar") => exchange(
                &[("elemental_workshop_ore", 1), ("coal", 4)],
                "elemental_workshop_bar",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for elemental workshop bar.
fn elemental_workshop_bar(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("elemental_workshop_bar", _, "elemental_shield") => {
                exchange(&[("elemental_workshop_bar", 1)], "elemental_shield")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for chisel.
fn chisel(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("chisel", "wolf_bones", _) => Effects {
                inputs: &[("wolf_bones", 1)],
                additional: &[("wolfbone_arrowheads", 6)],
                ..Effects::default()
            },
            // quest_zombiequeen.rs2:1249-1295: the chisel is not consumed.
            ("chisel", "zqbevsword", "zqbonebeads") => {
                exchange(&[("zqbevsword", 1)], "zqbonebeads")
            }
            ("chisel", "zqboneshard", "zqbonekey") => exchange(&[("zqboneshard", 1)], "zqbonekey"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for wolfbone arrowheads.
fn wolfbone_arrowheads(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("wolfbone_arrowheads", "ogre_headless_arrow", _) => exchange(
                &[("wolfbone_arrowheads", 1), ("ogre_headless_arrow", 1)],
                "ogre_arrow",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for empty ogre bellows.
fn empty_ogre_bellows(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_chompybird.rs2:38-39; swamp_toad.rs2:4-8,42,56-67.
            ("empty_ogre_bellows", _, "filled_ogre_bellow3") => {
                exchange(&[("empty_ogre_bellows", 1)], "filled_ogre_bellow3")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for filled ogre bellow3.
fn filled_ogre_bellow3(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("filled_ogre_bellow3", _, "bloated_toad") => Effects {
                inputs: &[("filled_ogre_bellow3", 1)],
                additional: &[("filled_ogre_bellow2", 1)],
                minimum_free: 1,
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bronzecraftwire.
fn bronzecraftwire(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("bronzecraftwire", "zqbonebeads", "zqdeadbeads") => {
                exchange(&[("bronzecraftwire", 1), ("zqbonebeads", 1)], "zqdeadbeads")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for sinister key.
fn sinister_key(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // agility_dungeon.rs2:114-120: all nine herbs, not just the settle herb.
            ("sinister_key", _, _) => Effects {
                inputs: &[("sinister_key", 1)],
                additional: &[
                    ("unidentified_harralander", 2),
                    ("unidentified_ranarr", 3),
                    ("unidentified_irit", 1),
                    ("unidentified_avantoe", 1),
                    ("unidentified_kwuarm", 1),
                    ("unidentified_torstol", 1),
                ],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for trollromance wax.
fn trollromance_wax(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("trollromance_wax", "trollromance_toboggon", _) => Effects {
                inputs: &[("trollromance_wax", 1), ("trollromance_toboggon", 1)],
                additional: &[("cake_tin", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}
