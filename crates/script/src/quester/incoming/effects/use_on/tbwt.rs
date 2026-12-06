//! Tai Bwo Wannai Trio karambwan and jogre receipts.
use super::super::{exchange, Effects, Facts, Receipt};

pub(super) const RECEIPTS: &[(&str, Receipt)] = &[
    ("tbwt_poisonous_karambwan_paste", tbwt_poisonous_karambwan_paste),
    ("tbwt_raw_karambwanji", tbwt_raw_karambwanji),
    ("tbwt_sliced_banana", tbwt_sliced_banana),
    ("tbwt_jogre_bones", tbwt_jogre_bones),
    ("tbwt_raw_karambwanji_paste", tbwt_raw_karambwanji_paste),
    ("tbwt_burnt_jogre_bones_in_raw_karambwanji_paste", tbwt_burnt_jogre_bones_in_raw_karambwanji_paste),
];


/// Receipt for tbwt poisonous karambwan paste.
fn tbwt_poisonous_karambwan_paste(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("tbwt_poisonous_karambwan_paste", "iron_spear", _) => exchange(
                &[("tbwt_poisonous_karambwan_paste", 1), ("iron_spear", 1)],
                "tbwt_iron_spear_kp",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for tbwt raw karambwanji.
fn tbwt_raw_karambwanji(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_tbwt.rs2:32-56,136-155,171-207.
            ("tbwt_raw_karambwanji", "tbwt_karambwan_vessel", _) => exchange(
                &[("tbwt_raw_karambwanji", 1), ("tbwt_karambwan_vessel", 1)],
                "tbwt_karambwan_vessel_loaded_with_karambwanji",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for tbwt sliced banana.
fn tbwt_sliced_banana(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("tbwt_sliced_banana", "karamja_rum", _) => exchange(
                &[("tbwt_sliced_banana", 1), ("karamja_rum", 1)],
                "tbwt_sliced_banana_in_karamja_rum",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for tbwt jogre bones.
fn tbwt_jogre_bones(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("tbwt_jogre_bones", _, "tbwt_burnt_jogre_bones") => {
                exchange(&[("tbwt_jogre_bones", 1)], "tbwt_burnt_jogre_bones")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for tbwt raw karambwanji paste.
fn tbwt_raw_karambwanji_paste(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("tbwt_raw_karambwanji_paste", "tbwt_burnt_jogre_bones", _) => exchange(
                &[
                    ("tbwt_raw_karambwanji_paste", 1),
                    ("tbwt_burnt_jogre_bones", 1),
                ],
                "tbwt_burnt_jogre_bones_in_raw_karambwanji_paste",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for tbwt burnt jogre bones in raw karambwanji paste.
fn tbwt_burnt_jogre_bones_in_raw_karambwanji_paste(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            (
                "tbwt_burnt_jogre_bones_in_raw_karambwanji_paste",
                _,
                "tbwt_burnt_jogre_bones_marinated_in_karambwanji",
            ) => exchange(
                &[("tbwt_burnt_jogre_bones_in_raw_karambwanji_paste", 1)],
                "tbwt_burnt_jogre_bones_marinated_in_karambwanji",
            ),
        _ => return None,
    };
    Some(effect)
}
