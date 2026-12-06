//! Quest NPCs that end a stage or grant a finale reward.
use super::super::{Effects, Facts, Receipt};

pub(super) const RECEIPTS: &[(&str, Receipt)] = &[
    ("duke_of_lumbridge", duke_of_lumbridge),
    ("juliet", juliet),
    ("juliet_multi_visible", juliet),
    ("wizard_mizgog", wizard_mizgog),
    ("elena2", elena2),
    ("fred_the_farmer", fred_the_farmer),
    ("general_wartface", general_wartface),
    ("redbeard_frank", redbeard_frank),
    ("alrena", alrena),
    ("bravek", bravek),
    ("death_smithy", death_smithy),
    ("misc_queen_sigrid", misc_queen_sigrid),
    ("misc_advisor_ghrim", misc_advisor_ghrim),
    ("misc_smithy", misc_smithy),
    ("wormbrain", wormbrain),
    ("toban", toban),
    ("og", og),
    ("grew", grew),
];


/// Receipt for duke of lumbridge.
fn duke_of_lumbridge(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // duke_horacio.rs2:22-35; juliet.rs2:59-75: stage-only receipts.
            "duke_of_lumbridge" if facts.step.id.0.as_ref() == "start-duke" => Effects {
                outputs: &[("air_talisman", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for juliet.
fn juliet(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "juliet" | "juliet_multi_visible" if facts.step.id.0.as_ref() == "talk-juliet-message" => {
                Effects {
                    outputs: &[("julietmessage", 1)],
                    ..Effects::default()
                }
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for wizard mizgog.
fn wizard_mizgog(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // wizard_mizgog.rs2:8-19; quest_imp.rs2:1-6.
            "wizard_mizgog" if matches!(facts.step.id.0.as_ref(), "hand-in" | "hand-in-first") => {
                Effects {
                    inputs: &[
                        ("red_bead", 1),
                        ("yellow_bead", 1),
                        ("black_bead", 1),
                        ("white_bead", 1),
                    ],
                    outputs: &[("amulet_of_accuracy", 1)],
                    ..Effects::default()
                }
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for elena2.
fn elena2(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // area_ardougne_east/elena.rs2:80-94 leaves one spare slot after
            // its four unconditional additions; reissues at 36-52 add only missing samples.
            "elena2" if facts.step.id.0.as_ref() == "return-distillator" => Effects {
                inputs: &[("distillator", 1)],
                additional: &[
                    ("liquid_honey", 1),
                    ("ethenea", 1),
                    ("sulphuric_broline", 1),
                    ("plaguesample", 1),
                ],
                free_after: 1,
                ..Effects::default()
            },
            "elena2" if facts.step.id.0.as_ref() == "replace-lost-samples" => Effects {
                outputs: &[
                    ("liquid_honey", 1),
                    ("ethenea", 1),
                    ("sulphuric_broline", 1),
                    ("plaguesample", 1),
                ],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for fred the farmer.
fn fred_the_farmer(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // 377 quest_sheep.rs2:1-4; quest_gobdip.rs2:49-63. A queued
            // completion can add its reward after the hand-in already ended.
            "fred_the_farmer"
                if matches!(
                    facts.step.id.0.as_ref(),
                    "hand-facts.held" | "hand-in" | "hand-in-enough"
                ) =>
            {
                Effects {
                    inputs: &[("ball_of_wool", 1)],
                    outputs: &[("coins", 60)],
                    ..Effects::default()
                }
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for general wartface.
fn general_wartface(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "general_wartface" if facts.step.id.0.as_ref() == "hand-brown" => Effects {
                inputs: &[("goblin_armour", 1)],
                outputs: &[("gold_bar", 1)],
                ..Effects::default()
            },
            "general_wartface" if facts.step.id.0.as_ref() == "finish-queue" => Effects {
                outputs: &[("gold_bar", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for redbeard frank.
fn redbeard_frank(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // 289 quest_hunt/redbeard_frank.rs2:36-47; quest_elena/alrena.rs2:14-28.
            "redbeard_frank" if facts.wants("chest_key") => Effects {
                inputs: &[("karamja_rum", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for alrena.
fn alrena(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "alrena" if facts.wants("gasmask") => Effects {
                inputs: &[("dwellberries", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bravek.
fn bravek(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "bravek" if facts.wants("warrant") => Effects {
                inputs: &[("hangover_cure", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for death smithy.
fn death_smithy(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // 289 quest_death/death_smithy.rs2:130-132; death_sherpa.rs2:140-142,186.
            "death_smithy" if facts.wants("death_spikedboots") => Effects {
                inputs: &[("iron_bar", 1), ("death_climbingboots", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for misc queen sigrid.
fn misc_queen_sigrid(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // 289 quest_misc: queen_sigrid.rs2:31-32, advisor_ghrim.rs2:16-17, derrik.rs2:40-41.
            "misc_queen_sigrid" if facts.wants("misc_treaty") || facts.step.id.0.as_ref() == "show-anthem" => {
                Effects {
                    inputs: &[("misc_good_anthem", i32::MAX)],
                    outputs: &[("misc_treaty", 1)],
                    ..Effects::default()
                }
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for misc advisor ghrim.
fn misc_advisor_ghrim(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "misc_advisor_ghrim" if facts.wants("misc_good_anthem") => Effects {
                inputs: &[("misc_awful_anthem", i32::MAX)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for misc smithy.
fn misc_smithy(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "misc_smithy" if facts.wants("misc_giant_nib") => Effects {
                inputs: &[("iron_bar", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for wormbrain.
fn wormbrain(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // 289 quest_dragon/wormbrain.rs2:70-71; quest_itwatchtower: toban.rs2:39-40, og.rs2:48-49, grew.rs2:76-81.
            "wormbrain" if facts.wants("mappart2") => Effects {
                inputs: &[("coins", 10_000)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for toban.
fn toban(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "toban" if facts.wants("relicpart3") => Effects {
                inputs: &[("dragon_bones", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for og.
fn og(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "og" if facts.wants("relicpart1") => Effects {
                inputs: &[("stolen_gold", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for grew.
fn grew(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "grew" if facts.wants("relicpart2") => Effects {
                inputs: &[("ogretooth", 1)],
                additional: &[("powering_crystal1", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}
