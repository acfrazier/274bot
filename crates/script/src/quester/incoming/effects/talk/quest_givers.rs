//! Quest NPCs that hand out or take quest items.
use super::super::{Effects, Facts, Receipt};

pub(super) const RECEIPTS: &[(&str, Receipt)] = &[
    ("ned", ned),
    ("leela", leela),
    ("curator", curator),
    ("radimus_erkle", radimus_erkle),
    ("al_shabim", al_shabim),
    ("caleb_fitzharmon", caleb_fitzharmon),
    ("arena_guard2", arena_guard2),
    ("barbguard1", barbguard1),
    ("tbwt_lubufu", tbwt_lubufu),
    ("misc_prince_brand", misc_prince_brand),
    ("councillor_halgrive", councillor_halgrive),
    ("filliman_tarlock_spirit", filliman_tarlock_spirit),
    ("trobert", trobert),
    ("grip", grip),
    ("ladyofthelake", ladyofthelake),
    ("lawgof2", lawgof2),
    ("traiborn", traiborn),
    ("sir_prysin", sir_prysin),
    ("head_wizard", head_wizard),
];


/// Receipt for ned.
fn ned(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // ned.rs2:70-71,117-119; lady_keli.rs2:100-101.
            "ned" if facts.step.id.0.as_ref() == "wig-ned" => Effects {
                inputs: &[("ball_of_wool", 3)],
                ..Effects::default()
            },
            "ned" if matches!(facts.step.id.0.as_ref(), "rope-ned-1" | "rope-ned-2") => Effects {
                inputs: &[("coins", 15)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for leela.
fn leela(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // leela.rs2:11-28 adds the key before any replacement payment.
            "leela" if facts.step.id.0.as_ref() == "key-leela-advice-or-replacement" => Effects {
                outputs: &[("princeskey", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for curator.
fn curator(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // curator.rs2:18-20 awards two certificates after both shield parts.
            "curator" if facts.wants("arravcertificate") => Effects {
                inputs: &[("arravshield1", 1), ("arravshield2", 1)],
                additional: &[("arravcertificate", 2)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for radimus erkle.
fn radimus_erkle(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // radimus_erkle.rs2:238-250: the starting notes are stage-only.
            "radimus_erkle" if facts.step.id.0.as_ref() == "accept-quest" => Effects {
                outputs: &[("thkaramjamap", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for al shabim.
fn al_shabim(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "al_shabim" if facts.step.id.0.as_ref() == "ask-shabim-pineapple" => Effects {
                outputs: &[("thbedobinkey", 1)],
                ..Effects::default()
            },
            // al_shabim.rs2:50-74: plans precede darts; key/prototype follow.
            "al_shabim" if facts.step.id.0.as_ref() == "deliver-dart-shabim" => Effects {
                inputs: &[("thcaptplans", 1), ("thbedobinkey", 1), ("thprotodart", 1)],
                early_outputs: &[("bronze_dart", 1)],
                late_inputs: &["thbedobinkey", "thprotodart"],
                additional: &[("tentipineapple", 1)],
                partial_inputs: true,
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for caleb fitzharmon.
fn caleb_fitzharmon(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "caleb_fitzharmon" if facts.step.id.0.as_ref() == "give-fish" => Effects {
                inputs: &[
                    ("swordfish", 1),
                    ("bass", 1),
                    ("tuna", 1),
                    ("salmon", 1),
                    ("shrimp", 1),
                ],
                outputs: &[("avan_crest", 1)],
                ..Effects::default()
            },
            "caleb_fitzharmon" if facts.step.id.0.as_ref() == "ask-about-avan" => Effects {
                outputs: &[("avan_crest", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for arena guard2.
fn arena_guard2(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "arena_guard2" if facts.step.id.0.as_ref() == "give-brew" => Effects {
                inputs: &[("khali_brew", 1)],
                outputs: &[("khazard_cellkeys", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for barbguard1.
fn barbguard1(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // Initial card/vessel/anthem/poison/spell/papers receipts have
            // stage-only settles: their source still adds a real inventory item.
            "barbguard1" if facts.step.id.0.as_ref() == "request-barcrawl-card" => Effects {
                outputs: &[("barcrawl_card", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for tbwt lubufu.
fn tbwt_lubufu(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "tbwt_lubufu" if facts.step.id.0.as_ref() == "become-apprentice" => Effects {
                outputs: &[("tbwt_karambwan_vessel", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for misc prince brand.
fn misc_prince_brand(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "misc_prince_brand" if facts.step.id.0.as_ref() == "request-anthem" => Effects {
                outputs: &[("misc_awful_anthem", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for councillor halgrive.
fn councillor_halgrive(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "councillor_halgrive" if facts.step.id.0.as_ref() == "accept-task" => Effects {
                outputs: &[("poisoned_feed", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for filliman tarlock spirit.
fn filliman_tarlock_spirit(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "filliman_tarlock_spirit" if facts.step.id.0.as_ref() == "offer-help" => Effects {
                outputs: &[("bloom_spell", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for trobert.
fn trobert(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "trobert" if facts.step.id.0.as_ref() == "blackarm-trobert" => Effects {
                outputs: &[("id_papers", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for grip.
fn grip(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "grip" if facts.step.id.0.as_ref() == "blackarm-grip" => Effects {
                inputs: &[("id_papers", 1)],
                outputs: &[("misc_key", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for ladyofthelake.
fn ladyofthelake(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "ladyofthelake" if facts.step.id.0.as_ref() == "reissue-excalibur" => Effects {
                inputs: &[("coins", 500)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for lawgof2.
fn lawgof2(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // lawgof2.rs2:31-68 grants six railings on acceptance.
            "lawgof2" if facts.step.id.0.as_ref() == "start-commander" => Effects {
                additional: &[("mcannonrailing1_obj", 6)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for traiborn.
fn traiborn(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "traiborn" if facts.wants("silverlight_key_1") => Effects {
                inputs: &[("bones", 25)],
                partial_inputs: true,
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for sir prysin.
fn sir_prysin(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            "sir_prysin" if facts.wants("silverlight") || facts.step.id.0.as_ref() == "receive-silverlight" => {
                Effects {
                    inputs: &[
                        ("silverlight_key_1", 1),
                        ("silverlight_key_2", 1),
                        ("silverlight_key_3", 1),
                    ],
                    outputs: &[("silverlight", 1)],
                    ..Effects::default()
                }
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for head wizard.
fn head_wizard(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match facts.text("npc") {
            // sedridor.rs2:98-134,140-180; harlow.rs2:34-52;
            // area_port_sarim/bartender.rs2:31-41 (377).
            "head_wizard"
                if facts.wants("research_package") && facts.step.id.0.as_ref() == "deliver-talisman" =>
            {
                Effects {
                    inputs: &[("air_talisman", 1)],
                    ..Effects::default()
                }
            }
            "head_wizard" if facts.step.id.0.as_ref() == "deliver-notes" => Effects {
                inputs: &[("research_notes", 1)],
                outputs: &[("air_talisman", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}
