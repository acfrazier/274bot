//! Receipts of use-on steps: an NPC item-use table, then the item table.
use super::{exchange, lookup, Effects, Facts};
#[path = "use_on/herbs.rs"]
mod herbs;
#[path = "use_on/food.rs"]
mod food;
#[path = "use_on/containers.rs"]
mod containers;
#[path = "use_on/tbwt.rs"]
mod tbwt;
#[path = "use_on/quests.rs"]
mod quests;

pub(super) fn effects(facts: &Facts<'_>) -> Effects {
    if let Some(effect) = npc_receipt(facts) {
        return effect;
    }
    let mut effect = lookup(
        &[
            herbs::RECEIPTS,
            food::RECEIPTS,
            containers::RECEIPTS,
            tbwt::RECEIPTS,
            quests::RECEIPTS,
        ],
        facts.text("item"),
        facts,
    )
    .unwrap_or_default();
        // Elena authors the repeated water fill by `until`, without `product`.
        if facts.text("item") == "bucket_empty" && facts.wants("bucket_water") {
            effect = exchange(&[("bucket_empty", 1)], "bucket_water");
        }
        // quest_elena/mud_patch.rs2:38-41 is the reverse repeated swap.
        if facts.text("item") == "bucket_water"
            && facts.target.and_then(|v| v.get("loc")).and_then(|v| v.as_str()) == Some("plaguemudpatch1")
        {
            effect = exchange(&[("bucket_water", 1)], "bucket_empty");
        }
    effect
}

/// NPC item-use receipts: the item used and the NPC it is used on.
fn npc_receipt(facts: &Facts<'_>) -> Option<Effects> {
        match (
            facts.text("item"),
            facts.target.and_then(|v| v.get("npc")).and_then(|v| v.as_str()),
        ) {
            ("tbwt_monkey_corpse", Some("tbwt_tamayu")) => {
                Some(Effects {
                    inputs: &[("tbwt_monkey_corpse", 1)],
                    additional: &[("tbwt_monkey_skin", 1), ("mm_normal_monkey_bones", 1)],
                    ..Effects::default()
                })
            }
            ("tbwt_karambwan_vessel", Some("tbwt_tinsay")) => {
                Some(Effects {
                    inputs: &[("tbwt_karambwan_vessel", 1)],
                    additional: &[("tbwt_crafting_manual", 1)],
                    ..Effects::default()
                })
            }
            ("tbwt_karambwan_vessel_loaded_with_karambwanji", Some("tbwt_tiadeche"))
                if facts.step.id.0.as_ref() == "give-loaded-vessel" =>
            {
                Some(Effects {
                    inputs: &[("tbwt_karambwan_vessel_loaded_with_karambwanji", 1)],
                    additional: &[("tbwt_raw_karambwan", 1)],
                    ..Effects::default()
                })
            }
            ("thminebarrel_empty", Some("ana")) => {
                Some(Effects {
                    inputs: &[("thminebarrel_empty", 1)],
                    outputs: &[("thanainabarrel", 1)],
                    ..Effects::default()
                })
            }
            ("digplainletter", Some("curator")) => {
                Some(Effects {
                    inputs: &[("digplainletter", 1)],
                    outputs: &[("recommendedletter", 1)],
                    ..Effects::default()
                })
            }
            ("scorpioncageempty", Some("questscorpiona")) => {
                Some(Effects {
                    inputs: &[("scorpioncageempty", 1)],
                    outputs: &[("scorpioncagea", 1)],
                    ..Effects::default()
                })
            }
            ("scorpioncagea", Some("questscorpionb")) => {
                Some(Effects {
                    inputs: &[("scorpioncagea", 1)],
                    outputs: &[("scorpioncageab", 1)],
                    ..Effects::default()
                })
            }
            ("scorpioncageab", Some("questscorpionc")) => {
                Some(Effects {
                    inputs: &[("scorpioncageab", 1)],
                    outputs: &[("scorpioncagefull", 1)],
                    ..Effects::default()
                })
            }
            _ => None,
        }
}
