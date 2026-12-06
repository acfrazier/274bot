//! Shops, bartenders and services: payment and reissue receipts.
use super::super::{Effects, Facts, Receipt};
use crate::quester::path::PredicateDocument;

pub(super) const RECEIPTS: &[(&str, Receipt)] = &[
    ("lady_keli", lady_keli),
    ("aggie", aggie),
    ("candle_maker", candle_maker),
    ("misc_flowergirl", misc_flowergirl),
    ("jollyboar_bartender", jollyboar_bartender),
    ("deadmans_bartender", deadmans_bartender),
    ("death_sherpa", death_sherpa),
    ("khazard_barman", khazard_barman),
    ("chemist", chemist),
    ("doctor_orbon", doctor_orbon),
    ("doric", doric),
    ("thurgo", thurgo),
    ("apothecary", apothecary),
    ("dr_harlow", dr_harlow),
    ("rustyanchor_bartender", rustyanchor_bartender),
    ("wyson", wyson),
];


/// Receipt for lady keli.
fn lady_keli(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "lady_keli" if facts.wants("keyprint") => Effects {
                inputs: &[("softclay", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for aggie.
fn aggie(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // aggie.rs2:143-153 consumes one of two water containers, plus
            // these three unconditional inputs. No containers are returned.
            "aggie" if facts.wants("skinpaste") => Effects {
                inputs: &[("redberries", 1), ("pot_flour", 1), ("ashes", 1)],
                ..Effects::default()
            },
            // 377 aggie.rs2:158-198; wyson_the_gardener.rs2:42-53.
            "aggie" if facts.wants("reddye") => Effects {
                inputs: &[("coins", 5), ("redberries", 3)],
                ..Effects::default()
            },
            "aggie" if facts.wants("yellowdye") => Effects {
                inputs: &[("coins", 5), ("onion", 2)],
                ..Effects::default()
            },
            "aggie" if facts.wants("bluedye") => Effects {
                inputs: &[("coins", 5), ("woadleaf", 2)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for candle maker.
fn candle_maker(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // candle_maker.rs2:10-11 retains no empty wax bucket.
            "candle_maker" if facts.wants("unlit_black_candle") => Effects {
                inputs: &[("bucket_wax", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for misc flowergirl.
fn misc_flowergirl(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // flower_girl.rs2:25-26; area_varrock/bartender.rs2:16-17;
            // area_brimhaven/bartender.rs2:28-29 all delete payment first.
            "misc_flowergirl" if facts.wants("flowers_waterfall_quest_mixed") => Effects {
                inputs: &[("coins", 15)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for jollyboar bartender.
fn jollyboar_bartender(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "jollyboar_bartender" if facts.wants("beer") => Effects {
                inputs: &[("coins", 2)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for deadmans bartender.
fn deadmans_bartender(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "deadmans_bartender" if facts.wants("karamja_rum") => Effects {
                inputs: &[("coins", 27)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for death sherpa.
fn death_sherpa(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // death_sherpa.rs2:18-24 spends the final coin stack before boots.
            "death_sherpa" if facts.step.id.0.as_ref() == "buy-climbing-boots" => Effects {
                inputs: &[("coins", 12)],
                ..Effects::default()
            },
            // Stage-only gifts/reissues: death_sherpa.rs2:161-175;
            // al_shabim.rs2:117-151; crest_caleb.rs2:64-80,99-126.
            "death_sherpa"
                if facts.step.id.0.as_ref() == "ask-tenzing"
                    && matches!(&facts.step.settle, PredicateDocument::Fact { args, .. }
                        if args.get("quest").and_then(|v| v.as_str()) == Some("death")) =>
            {
                Effects {
                    outputs: &[("death_climbingboots", 1)],
                    ..Effects::default()
                }
            }
            "death_sherpa" if facts.step.id.0.as_ref() == "give-supplies-tenzing" => Effects {
                inputs: &[("trout", 10), ("bread", 10), ("death_spikedboots", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for khazard barman.
fn khazard_barman(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // khazard_barman.rs2:28-38; khazard_guard.rs2:70-83,110-124.
            "khazard_barman" if facts.wants("khali_brew") => Effects {
                inputs: &[("coins", 5)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for chemist.
fn chemist(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // Authored Guidor choice keeps the sample: chemist.rs2:43-56,70-84.
            "chemist" if facts.step.id.0.as_ref() == "speak-chemist" => Effects {
                outputs: &[("touch_paper", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for doctor orbon.
fn doctor_orbon(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // doctor_orbon.rs2:47-59: both garments arrive after payment.
            "doctor_orbon" if facts.step.id.0.as_ref() == "buy-protection" => Effects {
                inputs: &[("coins", 100)],
                additional: &[("plague_jacket", 1), ("plague_trousers", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for doric.
fn doric(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // quest_doric.rs2:84-100; quest_squire.rs2:192-200;
            // area_varrock/apothecary.rs2:84-97 (377).
            "doric" if facts.wants("coins") || facts.step.id.0.as_ref() == "hand-in-ores" => Effects {
                inputs: &[("clay", 6), ("copper_ore", 4), ("iron_ore", 2)],
                outputs: &[("coins", 180)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for thurgo.
fn thurgo(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "thurgo" if facts.wants("faladian_sword") => Effects {
                inputs: &[("blurite_ore", 1), ("iron_bar", 2)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for apothecary.
fn apothecary(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "apothecary" if facts.wants("cadava") => Effects {
                inputs: &[("cadavaberries", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for dr harlow.
fn dr_harlow(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "dr_harlow" if facts.wants("stake") => Effects {
                inputs: &[("beer", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for rustyanchor bartender.
fn rustyanchor_bartender(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "rustyanchor_bartender" if facts.wants("beer") => Effects {
                inputs: &[("coins", 2)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for wyson.
fn wyson(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "wyson" if facts.wants("woadleaf") => Effects {
                inputs: &[("coins", 20)],
                outputs: &[("woadleaf", 2)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}
