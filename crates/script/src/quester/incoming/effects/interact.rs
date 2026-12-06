//! Receipts of interact steps: sickle blessing, the Identify op, then held items.
use super::{exchange, Effects, Facts};

pub(super) fn effects(facts: &Facts<'_>) -> Effects {
    bless_sickle(facts)
        .or_else(|| identify(facts))
        .or_else(|| held_quest_items(facts))
        .or_else(|| held_consumables(facts))
        .unwrap_or_default()
}

/// One sickle becomes two items when blessed at the druid spirit grotto.
fn bless_sickle(facts: &Facts<'_>) -> Option<Effects> {
    // quest_druidspirit/filliman.rs2:165-195: one sickle becomes two items.
    if facts.step.id.0.as_ref() == "bless-sickle"
        && facts.target.and_then(|v| v.get("loc")).and_then(|v| v.as_str())
            == Some("druidic_spirit_grotto")
    {
        return Some(Effects {
            inputs: &[("silver_sickle", 1)],
            additional: &[("silver_sickle_blessed", 1), ("druid_pouch_empty", 1)],
            ..Effects::default()
        });
    }
    None
}

/// Identify op: each unidentified herb becomes its identified form.
fn identify(facts: &Facts<'_>) -> Option<Effects> {
    // identify_herb uses inv_setslot (herblore.rs2:1-7), not a new slot.
    if facts.text("op") != "Identify" {
        return None;
    }
    Some(match facts.held {
                "unidentified_tarromin" => exchange(&[("unidentified_tarromin", 1)], "tarromin"),
                "unidentified_ranarr" => exchange(&[("unidentified_ranarr", 1)], "ranarr_weed"),
                "unidentified_harralander" => {
                    exchange(&[("unidentified_harralander", 1)], "harralander")
                }
                "unidentified_snake_weed" => {
                    exchange(&[("unidentified_snake_weed", 1)], "snake_weed")
                }
                "unidentified_ardrigal" => exchange(&[("unidentified_ardrigal", 1)], "ardrigal"),
                "unidentified_sito_foil" => exchange(&[("unidentified_sito_foil", 1)], "sito_foil"),
                "unidentified_volencia_moss" => {
                    exchange(&[("unidentified_volencia_moss", 1)], "volencia_moss")
                }
                "unidentified_rogues_purse" => {
                    exchange(&[("unidentified_rogues_purse", 1)], "rogues_purse")
                }
                _ => Effects::default(),
    })
}

/// Quest items held by the player: their receipts.
fn held_quest_items(facts: &Facts<'_>) -> Option<Effects> {
        // quest_death.rs2:32-33; quest_zombiequeen.rs2:969-970.
        if facts.held == "death_iou" && facts.wants("death_combination") {
            return Some(exchange(&[("death_iou", 1)], "death_combination"));
        }
        if facts.held == "zqzadimusbones" && facts.wants("zqboneshard") {
            return Some(exchange(&[("zqzadimusbones", 1)], "zqboneshard"));
        }
        // The dry sticks remain; the torch changes (quest_seaslug.rs2:52-57).
        if facts.held == "dry_sticks" && facts.wants("torch_lit") {
            return Some(exchange(&[("torch_unlit", 1)], "torch_lit"));
        }
    None
}

/// Consumable and kitchen items held by the player: their receipts.
fn held_consumables(facts: &Facts<'_>) -> Option<Effects> {
        // anti_poison.rs2:7-8 replaces the consumed dose in its slot.
        if facts.held == "3doseantipoison" && facts.text("op") == "Drink" {
            return Some(exchange(&[("3doseantipoison", 1)], "2doseantipoison"));
        }
        // area_digsite.rs2:41-68 replaces the tray and can add one random
        // find. The maximum receipt needs one free slot; do not credit the tray
        // and then forget the gem/sample/shell/nugget/coin alternative.
        if facts.held == "tray_mud" && facts.text("op") == "Search" {
            return Some(Effects {
                inputs: &[("tray_mud", 1)],
                additional: &[("tray_empty", 1)],
                minimum_free: 1,
                ..Effects::default()
            });
        }
        // Burnt pie is emptied in place (pies.rs2:34-37). Millbase uses one
        // pot before adding flour (general_use/windmills.rs2:112-125).
        if facts.held == "burnt_pie" && facts.wants("piedish") {
            return Some(exchange(&[("burnt_pie", 1)], "piedish"));
        }
        if facts.wants("pot_flour") {
            return Some(exchange(&[("pot_empty", 1)], "pot_flour"));
        }
    None
}
