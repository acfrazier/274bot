//! Cooking, smelting, crafting and dye receipts.
use super::super::{exchange, Effects, Facts, Receipt};

pub(super) const RECEIPTS: &[(&str, Receipt)] = &[
    ("tinderbox", tinderbox),
    ("copper_ore", copper_ore),
    ("seaweed", seaweed),
    ("molten_glass", molten_glass),
    ("bronze_bar", bronze_bar),
    ("wool", wool),
    ("pastry_dough", pastry_dough),
    ("redberries", redberries),
    ("reddye", reddye),
    ("yellowdye", reddye),
    ("orangedye", orangedye),
    ("bluedye", bluedye),
    ("clay", clay),
    ("pot_flour", pot_flour),
    ("chest_key", chest_key),
    ("chocolate_dust", chocolate_dust),
    ("snape_grass", snape_grass),
    ("raw_bear_meat", raw_bear_meat),
    ("raw_rat_meat", raw_rat_meat),
    ("raw_chicken", raw_chicken),
    ("raw_beef", raw_beef),
    ("vodka", vodka),
    ("eadgar_alco_chunks", eadgar_alco_chunks),
    ("raw_lava_eel", raw_lava_eel),
    ("cooked_meat", cooked_meat),
    ("uncooked_redberry_pie", uncooked_redberry_pie),
];


/// Receipt for tinderbox.
fn tinderbox(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // light_source.rs2:7-8; smelting.rs2:191-197,221-224;
            // cooking.rs2:165-185; glass.rs2:12-20; quest_itgronigen.rs2:174-185.
            ("tinderbox", "unlit_black_candle", _) => {
                exchange(&[("unlit_black_candle", 1)], "lit_black_candle")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for copper ore.
fn copper_ore(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("copper_ore", _, _) if facts.wants("bronze_bar") || facts.text("product") == "bronze_bar" => {
                exchange(&[("copper_ore", 1), ("tin_ore", 1)], "bronze_bar")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for seaweed.
fn seaweed(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("seaweed", _, "soda_ash") => exchange(&[("seaweed", 1)], "soda_ash"),
            ("seaweed", "tbwt_monkey_skin", _) => exchange(
                &[("seaweed", 1), ("tbwt_monkey_skin", 1)],
                "tbwt_seaweed_in_monkey_skin_sandwich",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for molten glass.
fn molten_glass(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("molten_glass", "lens_mould", _) => exchange(&[("molten_glass", 1)], "lens"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bronze bar.
fn bronze_bar(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_desertrescue.rs2:612-631,670-672; knife is retained
            // for cutting_fruit.rs2:78-85 (dicing gives one chunk item).
            ("bronze_bar", _, _) if facts.wants("thprotodarttip") => {
                exchange(&[("bronze_bar", 1)], "thprotodarttip")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for wool.
fn wool(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("wool", _, "ball_of_wool") => exchange(&[("wool", 1)], "ball_of_wool"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for pastry dough.
fn pastry_dough(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // pies.rs2:39-61 and dye_cape.rs2:137-149: both ingredients are consumed.
            ("pastry_dough", "piedish", _) => {
                exchange(&[("pastry_dough", 1), ("piedish", 1)], "pie_shell")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for redberries.
fn redberries(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("redberries", "pie_shell", _) => exchange(
                &[("redberries", 1), ("pie_shell", 1)],
                "uncooked_redberry_pie",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for reddye.
fn reddye(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("reddye", "yellowdye", _) | ("yellowdye", "reddye", _) => {
                exchange(&[("reddye", 1), ("yellowdye", 1)], "orangedye")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for orangedye.
fn orangedye(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_gobdip/goblin_mail.rs2:8-12.
            ("orangedye", "goblin_armour", _) => exchange(
                &[("orangedye", 1), ("goblin_armour", 1)],
                "goblin_armour_orange",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for bluedye.
fn bluedye(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("bluedye", "goblin_armour", _) => exchange(
                &[("bluedye", 1), ("goblin_armour", 1)],
                "goblin_armour_darkblue",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for clay.
fn clay(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // pottery.rs2:47-55; glass.rs2:42-46 return the empty container.
            ("clay", "jug_water", "softclay") => Effects {
                additional: &[("jug_empty", 1)],
                ..exchange(&[("clay", 1), ("jug_water", 1)], "softclay")
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for pot flour.
fn pot_flour(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("pot_flour", "murderweapon", "murderweapondust") => Effects {
                additional: &[("pot_empty", 1)],
                ..exchange(&[("pot_flour", 1), ("murderweapon", 1)], "murderweapondust")
            },
            // dough.rs2:18-22 guards BEFORE the deletes at 43-44; 46-50 returns both containers.
            ("pot_flour", "bucket_water", "pastry_dough") => Effects {
                inputs: &[("pot_flour", 1), ("bucket_water", 1)],
                additional: &[("pot_empty", 1), ("bucket_empty", 1)],
                repeated_output: Some(("pastry_dough", 1)),
                minimum_free: 1,
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for chest key.
fn chest_key(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // 289 quest_hunt/pirate_message.rs2:20-21; cooking_inv/cakes/cakes.rs2:133-142.
            ("chest_key", _, "piratemessage") => exchange(&[("chest_key", 1)], "piratemessage"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for chocolate dust.
fn chocolate_dust(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("chocolate_dust", "bucket_milk", "chocolaty_milk") => exchange(
                &[("chocolate_dust", 1), ("bucket_milk", 1)],
                "chocolaty_milk",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for snape grass.
fn snape_grass(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("snape_grass", "chocolaty_milk", "hangover_cure") => exchange(
                &[("snape_grass", 1), ("chocolaty_milk", 1)],
                "hangover_cure",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for raw bear meat.
fn raw_bear_meat(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // quest_druid.rs2:14-35; quest_fluffs.rs2:195-209.
            ("raw_bear_meat", _, "enchanted_bear_meat") => {
                exchange(&[("raw_bear_meat", 1)], "enchanted_bear_meat")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for raw rat meat.
fn raw_rat_meat(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("raw_rat_meat", _, "enchanted_rat_meat") => {
                exchange(&[("raw_rat_meat", 1)], "enchanted_rat_meat")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for raw chicken.
fn raw_chicken(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("raw_chicken", _, "enchanted_chicken") => {
                exchange(&[("raw_chicken", 1)], "enchanted_chicken")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for raw beef.
fn raw_beef(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("raw_beef", _, "enchanted_beef") => exchange(&[("raw_beef", 1)], "enchanted_beef"),
            ("raw_beef", _, _) => Effects {
                inputs: &[("raw_beef", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for vodka.
fn vodka(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // eadgar_zoo_keeper_aviary.rs2:44-55,82-102.
            ("vodka", "pineapple_chunks", "eadgar_alco_chunks") => exchange(
                &[("vodka", 1), ("pineapple_chunks", 1)],
                "eadgar_alco_chunks",
            ),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for eadgar alco chunks.
fn eadgar_alco_chunks(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("eadgar_alco_chunks", _, "eadgar_drunk_parrot") => {
                exchange(&[("eadgar_alco_chunks", 1)], "eadgar_drunk_parrot")
            }
        _ => return None,
    };
    Some(effect)
}

/// Receipt for raw lava eel.
fn raw_lava_eel(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            // Cooking consumes before producing either the success OR burnt alternative.
            // skill_cooking/scripts/cooking.rs2:165-185 (377), no pre-delete guard.
            ("raw_lava_eel", _, "lava_eel") => exchange(&[("raw_lava_eel", 1)], "lava_eel"),
        _ => return None,
    };
    Some(effect)
}

/// Receipt for cooked meat.
fn cooked_meat(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("cooked_meat", _, _) => Effects {
                inputs: &[("cooked_meat", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}

/// Receipt for uncooked redberry pie.
fn uncooked_redberry_pie(facts: &Facts<'_>) -> Option<Effects> {
    let effect = match (facts.text("item"), facts.item_target, facts.text("product")) {
            ("uncooked_redberry_pie", _, _) => Effects {
                inputs: &[("uncooked_redberry_pie", 1)],
                ..Effects::default()
            },
        _ => return None,
    };
    Some(effect)
}
