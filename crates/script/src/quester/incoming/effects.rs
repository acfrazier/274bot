//! Engine effects of shipped 289/377 actions, including branch-specific
//! stage-only receipts. Unlisted actions receive no consumption credit.
use crate::quester::path::{PredicateDocument, StepDocument};

#[derive(Default)]
pub(super) struct Effects {
    pub inputs: &'static [(&'static str, i32)],
    pub outputs: &'static [(&'static str, i32)],
    pub additional: &'static [(&'static str, i32)],
    pub early_outputs: &'static [(&'static str, i32)],
    pub late_inputs: &'static [&'static str],
    pub repeated_output: Option<(&'static str, i32)>,
    pub minimum_free: i32,
    pub free_after: i32,
    pub partial_inputs: bool,
    pub precheck_excess: &'static [&'static str],
}

fn exchange(inputs: &'static [(&'static str, i32)], output: &'static str) -> Effects {
    Effects {
        inputs,
        repeated_output: Some((output, 1)),
        ..Effects::default()
    }
}

fn expects(predicate: &PredicateDocument, alias: &str) -> bool {
    match predicate {
        PredicateDocument::Fact { kind, args, .. } => {
            matches!(kind.as_str(), "has_item" | "item_count_at_least")
                && args.get("obj").and_then(|v| v.as_str()) == Some(alias)
        }
        PredicateDocument::All(items) | PredicateDocument::Any(items) => {
            items.iter().any(|item| expects(item, alias))
        }
        PredicateDocument::Not(_) => false,
    }
}

pub(super) fn for_step(step: &StepDocument) -> Effects {
    let args = &step.args;
    let text = |key| args.get(key).and_then(|v| v.as_str()).unwrap_or("");
    let target = args.get("target");
    let item_target = target
        .and_then(|v| v.get("item"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let held = target
        .and_then(|v| v.get("held"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let wants = |alias| expects(&step.settle, alias);
    if step.kind == "talk" {
        // area_draynor/traiborn.rs2:192-210 consumes partial deliveries too.
        // area_varrock/sir_prysin.rs2:64-76 deletes all keys before its add.
        return match text("npc") {
            // ned.rs2:70-71,117-119; lady_keli.rs2:100-101.
            "ned" if step.id.0.as_ref() == "wig-ned" => Effects {
                inputs: &[("ball_of_wool", 3)],
                ..Effects::default()
            },
            "ned" if matches!(step.id.0.as_ref(), "rope-ned-1" | "rope-ned-2") => Effects {
                inputs: &[("coins", 15)],
                ..Effects::default()
            },
            // leela.rs2:11-28 adds the key before any replacement payment.
            "leela" if step.id.0.as_ref() == "key-leela-advice-or-replacement" => Effects {
                outputs: &[("princeskey", 1)],
                ..Effects::default()
            },
            "lady_keli" if wants("keyprint") => Effects {
                inputs: &[("softclay", 1)],
                ..Effects::default()
            },
            // aggie.rs2:143-153 consumes one of two water containers, plus
            // these three unconditional inputs. No containers are returned.
            "aggie" if wants("skinpaste") => Effects {
                inputs: &[("redberries", 1), ("pot_flour", 1), ("ashes", 1)],
                ..Effects::default()
            },
            // curator.rs2:18-20 awards two certificates after both shield parts.
            "curator" if wants("arravcertificate") => Effects {
                inputs: &[("arravshield1", 1), ("arravshield2", 1)],
                additional: &[("arravcertificate", 2)],
                ..Effects::default()
            },
            // candle_maker.rs2:10-11 retains no empty wax bucket.
            "candle_maker" if wants("unlit_black_candle") => Effects {
                inputs: &[("bucket_wax", 1)],
                ..Effects::default()
            },
            // flower_girl.rs2:25-26; area_varrock/bartender.rs2:16-17;
            // area_brimhaven/bartender.rs2:28-29 all delete payment first.
            "misc_flowergirl" if wants("flowers_waterfall_quest_mixed") => Effects {
                inputs: &[("coins", 15)],
                ..Effects::default()
            },
            "jollyboar_bartender" if wants("beer") => Effects {
                inputs: &[("coins", 2)],
                ..Effects::default()
            },
            "deadmans_bartender" if wants("karamja_rum") => Effects {
                inputs: &[("coins", 27)],
                ..Effects::default()
            },
            // death_sherpa.rs2:18-24 spends the final coin stack before boots.
            "death_sherpa" if step.id.0.as_ref() == "buy-climbing-boots" => Effects {
                inputs: &[("coins", 12)],
                ..Effects::default()
            },
            // radimus_erkle.rs2:238-250: the starting notes are stage-only.
            "radimus_erkle" if step.id.0.as_ref() == "accept-quest" => Effects {
                outputs: &[("thkaramjamap", 1)],
                ..Effects::default()
            },
            // Stage-only gifts/reissues: death_sherpa.rs2:161-175;
            // al_shabim.rs2:117-151; crest_caleb.rs2:64-80,99-126.
            "death_sherpa"
                if step.id.0.as_ref() == "ask-tenzing"
                    && matches!(&step.settle, PredicateDocument::Fact { args, .. }
                        if args.get("quest").and_then(|v| v.as_str()) == Some("death")) =>
            {
                Effects {
                    outputs: &[("death_climbingboots", 1)],
                    ..Effects::default()
                }
            }
            "al_shabim" if step.id.0.as_ref() == "ask-shabim-pineapple" => Effects {
                outputs: &[("thbedobinkey", 1)],
                ..Effects::default()
            },
            "caleb_fitzharmon" if step.id.0.as_ref() == "give-fish" => Effects {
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
            "caleb_fitzharmon" if step.id.0.as_ref() == "ask-about-avan" => Effects {
                outputs: &[("avan_crest", 1)],
                ..Effects::default()
            },
            // khazard_barman.rs2:28-38; khazard_guard.rs2:70-83,110-124.
            "khazard_barman" if wants("khali_brew") => Effects {
                inputs: &[("coins", 5)],
                ..Effects::default()
            },
            "arena_guard2" if step.id.0.as_ref() == "give-brew" => Effects {
                inputs: &[("khali_brew", 1)],
                outputs: &[("khazard_cellkeys", 1)],
                ..Effects::default()
            },
            // Initial card/vessel/anthem/poison/spell/papers receipts have
            // stage-only settles: their source still adds a real inventory item.
            "barbguard1" if step.id.0.as_ref() == "request-barcrawl-card" => Effects {
                outputs: &[("barcrawl_card", 1)],
                ..Effects::default()
            },
            "tbwt_lubufu" if step.id.0.as_ref() == "become-apprentice" => Effects {
                outputs: &[("tbwt_karambwan_vessel", 1)],
                ..Effects::default()
            },
            "misc_prince_brand" if step.id.0.as_ref() == "request-anthem" => Effects {
                outputs: &[("misc_awful_anthem", 1)],
                ..Effects::default()
            },
            "councillor_halgrive" if step.id.0.as_ref() == "accept-task" => Effects {
                outputs: &[("poisoned_feed", 1)],
                ..Effects::default()
            },
            "filliman_tarlock_spirit" if step.id.0.as_ref() == "offer-help" => Effects {
                outputs: &[("bloom_spell", 1)],
                ..Effects::default()
            },
            "trobert" if step.id.0.as_ref() == "blackarm-trobert" => Effects {
                outputs: &[("id_papers", 1)],
                ..Effects::default()
            },
            "grip" if step.id.0.as_ref() == "blackarm-grip" => Effects {
                inputs: &[("id_papers", 1)],
                outputs: &[("misc_key", 1)],
                ..Effects::default()
            },
            // Authored Guidor choice keeps the sample: chemist.rs2:43-56,70-84.
            "chemist" if step.id.0.as_ref() == "speak-chemist" => Effects {
                outputs: &[("touch_paper", 1)],
                ..Effects::default()
            },
            "ladyofthelake" if step.id.0.as_ref() == "reissue-excalibur" => Effects {
                inputs: &[("coins", 500)],
                ..Effects::default()
            },
            // al_shabim.rs2:50-74: plans precede darts; key/prototype follow.
            "al_shabim" if step.id.0.as_ref() == "deliver-dart-shabim" => Effects {
                inputs: &[("thcaptplans", 1), ("thbedobinkey", 1), ("thprotodart", 1)],
                early_outputs: &[("bronze_dart", 1)],
                late_inputs: &["thbedobinkey", "thprotodart"],
                additional: &[("tentipineapple", 1)],
                partial_inputs: true,
                ..Effects::default()
            },
            // lawgof2.rs2:31-68 grants six railings on acceptance.
            "lawgof2" if step.id.0.as_ref() == "start-commander" => Effects {
                additional: &[("mcannonrailing1_obj", 6)],
                ..Effects::default()
            },
            // doctor_orbon.rs2:47-59: both garments arrive after payment.
            "doctor_orbon" if step.id.0.as_ref() == "buy-protection" => Effects {
                inputs: &[("coins", 100)],
                additional: &[("plague_jacket", 1), ("plague_trousers", 1)],
                ..Effects::default()
            },
            "traiborn" if wants("silverlight_key_1") => Effects {
                inputs: &[("bones", 25)],
                partial_inputs: true,
                ..Effects::default()
            },
            "sir_prysin" if wants("silverlight") || step.id.0.as_ref() == "receive-silverlight" => {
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
            // quest_doric.rs2:84-100; quest_squire.rs2:192-200;
            // area_varrock/apothecary.rs2:84-97 (377).
            "doric" if wants("coins") || step.id.0.as_ref() == "hand-in-ores" => Effects {
                inputs: &[("clay", 6), ("copper_ore", 4), ("iron_ore", 2)],
                outputs: &[("coins", 180)],
                ..Effects::default()
            },
            "thurgo" if wants("faladian_sword") => Effects {
                inputs: &[("blurite_ore", 1), ("iron_bar", 2)],
                ..Effects::default()
            },
            "apothecary" if wants("cadava") => Effects {
                inputs: &[("cadavaberries", 1)],
                ..Effects::default()
            },
            // sedridor.rs2:98-134,140-180; harlow.rs2:34-52;
            // area_port_sarim/bartender.rs2:31-41 (377).
            "head_wizard"
                if wants("research_package") && step.id.0.as_ref() == "deliver-talisman" =>
            {
                Effects {
                    inputs: &[("air_talisman", 1)],
                    ..Effects::default()
                }
            }
            "head_wizard" if step.id.0.as_ref() == "deliver-notes" => Effects {
                inputs: &[("research_notes", 1)],
                outputs: &[("air_talisman", 1)],
                ..Effects::default()
            },
            "dr_harlow" if wants("stake") => Effects {
                inputs: &[("beer", 1)],
                ..Effects::default()
            },
            "rustyanchor_bartender" if wants("beer") => Effects {
                inputs: &[("coins", 2)],
                ..Effects::default()
            },
            // duke_horacio.rs2:22-35; juliet.rs2:59-75: stage-only receipts.
            "duke_of_lumbridge" if step.id.0.as_ref() == "start-duke" => Effects {
                outputs: &[("air_talisman", 1)],
                ..Effects::default()
            },
            "juliet" | "juliet_multi_visible" if step.id.0.as_ref() == "talk-juliet-message" => {
                Effects {
                    outputs: &[("julietmessage", 1)],
                    ..Effects::default()
                }
            }
            // wizard_mizgog.rs2:8-19; quest_imp.rs2:1-6.
            "wizard_mizgog" if matches!(step.id.0.as_ref(), "hand-in" | "hand-in-first") => {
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
            // area_ardougne_east/elena.rs2:80-94 leaves one spare slot after
            // its four unconditional additions; reissues at 36-52 add only missing samples.
            "elena2" if step.id.0.as_ref() == "return-distillator" => Effects {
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
            "elena2" if step.id.0.as_ref() == "replace-lost-samples" => Effects {
                outputs: &[
                    ("liquid_honey", 1),
                    ("ethenea", 1),
                    ("sulphuric_broline", 1),
                    ("plaguesample", 1),
                ],
                ..Effects::default()
            },
            // 377 quest_sheep.rs2:1-4; quest_gobdip.rs2:49-63. A queued
            // completion can add its reward after the hand-in already ended.
            "fred_the_farmer"
                if matches!(
                    step.id.0.as_ref(),
                    "hand-held" | "hand-in" | "hand-in-enough"
                ) =>
            {
                Effects {
                    inputs: &[("ball_of_wool", 1)],
                    outputs: &[("coins", 60)],
                    ..Effects::default()
                }
            }
            "general_wartface" if step.id.0.as_ref() == "hand-brown" => Effects {
                inputs: &[("goblin_armour", 1)],
                outputs: &[("gold_bar", 1)],
                ..Effects::default()
            },
            "general_wartface" if step.id.0.as_ref() == "finish-queue" => Effects {
                outputs: &[("gold_bar", 1)],
                ..Effects::default()
            },
            // 289 quest_hunt/redbeard_frank.rs2:36-47; quest_elena/alrena.rs2:14-28.
            "redbeard_frank" if wants("chest_key") => Effects {
                inputs: &[("karamja_rum", 1)],
                ..Effects::default()
            },
            "alrena" if wants("gasmask") => Effects {
                inputs: &[("dwellberries", 1)],
                ..Effects::default()
            },
            "bravek" if wants("warrant") => Effects {
                inputs: &[("hangover_cure", 1)],
                ..Effects::default()
            },
            // 289 quest_death/death_smithy.rs2:130-132; death_sherpa.rs2:140-142,186.
            "death_smithy" if wants("death_spikedboots") => Effects {
                inputs: &[("iron_bar", 1), ("death_climbingboots", 1)],
                ..Effects::default()
            },
            "death_sherpa" if step.id.0.as_ref() == "give-supplies-tenzing" => Effects {
                inputs: &[("trout", 10), ("bread", 10), ("death_spikedboots", 1)],
                ..Effects::default()
            },
            // 289 quest_misc: queen_sigrid.rs2:31-32, advisor_ghrim.rs2:16-17, derrik.rs2:40-41.
            "misc_queen_sigrid" if wants("misc_treaty") || step.id.0.as_ref() == "show-anthem" => {
                Effects {
                    inputs: &[("misc_good_anthem", i32::MAX)],
                    outputs: &[("misc_treaty", 1)],
                    ..Effects::default()
                }
            }
            "misc_advisor_ghrim" if wants("misc_good_anthem") => Effects {
                inputs: &[("misc_awful_anthem", i32::MAX)],
                ..Effects::default()
            },
            "misc_smithy" if wants("misc_giant_nib") => Effects {
                inputs: &[("iron_bar", 1)],
                ..Effects::default()
            },
            // 289 quest_dragon/wormbrain.rs2:70-71; quest_itwatchtower: toban.rs2:39-40, og.rs2:48-49, grew.rs2:76-81.
            "wormbrain" if wants("mappart2") => Effects {
                inputs: &[("coins", 10_000)],
                ..Effects::default()
            },
            "toban" if wants("relicpart3") => Effects {
                inputs: &[("dragon_bones", 1)],
                ..Effects::default()
            },
            "og" if wants("relicpart1") => Effects {
                inputs: &[("stolen_gold", 1)],
                ..Effects::default()
            },
            "grew" if wants("relicpart2") => Effects {
                inputs: &[("ogretooth", 1)],
                additional: &[("powering_crystal1", 1)],
                ..Effects::default()
            },
            // 377 aggie.rs2:158-198; wyson_the_gardener.rs2:42-53.
            "aggie" if wants("reddye") => Effects {
                inputs: &[("coins", 5), ("redberries", 3)],
                ..Effects::default()
            },
            "aggie" if wants("yellowdye") => Effects {
                inputs: &[("coins", 5), ("onion", 2)],
                ..Effects::default()
            },
            "aggie" if wants("bluedye") => Effects {
                inputs: &[("coins", 5), ("woadleaf", 2)],
                ..Effects::default()
            },
            "wyson" if wants("woadleaf") => Effects {
                inputs: &[("coins", 20)],
                outputs: &[("woadleaf", 2)],
                ..Effects::default()
            },
            _ => Effects::default(),
        };
    }
    if step.kind == "make" && text("product") == "bronze_bar" {
        // skill_smithing/scripts/smelting/smelting.rs2:191-197,221-224.
        return exchange(&[("copper_ore", 1), ("tin_ore", 1)], "bronze_bar");
    }
    if step.kind == "make" && text("product") == "ball_of_wool" {
        // 289 skill_crafting/scripts/spinning/spinning.rs2:74-79.
        return exchange(&[("wool", 1)], "ball_of_wool");
    }
    if step.kind == "use_on" {
        // quest_tbwt/scripts/tbwt_tamayu.rs2:38-54, tbwt_tinsay.rs2:53-60,
        // tbwt_tiadeche.rs2:65-95: selected NPC item-use receipts.
        match (
            text("item"),
            target.and_then(|v| v.get("npc")).and_then(|v| v.as_str()),
        ) {
            ("tbwt_monkey_corpse", Some("tbwt_tamayu")) => {
                return Effects {
                    inputs: &[("tbwt_monkey_corpse", 1)],
                    additional: &[("tbwt_monkey_skin", 1), ("mm_normal_monkey_bones", 1)],
                    ..Effects::default()
                };
            }
            ("tbwt_karambwan_vessel", Some("tbwt_tinsay")) => {
                return Effects {
                    inputs: &[("tbwt_karambwan_vessel", 1)],
                    additional: &[("tbwt_crafting_manual", 1)],
                    ..Effects::default()
                };
            }
            ("tbwt_karambwan_vessel_loaded_with_karambwanji", Some("tbwt_tiadeche"))
                if step.id.0.as_ref() == "give-loaded-vessel" =>
            {
                return Effects {
                    inputs: &[("tbwt_karambwan_vessel_loaded_with_karambwanji", 1)],
                    additional: &[("tbwt_raw_karambwan", 1)],
                    ..Effects::default()
                };
            }
            ("thminebarrel_empty", Some("ana")) => {
                return Effects {
                    inputs: &[("thminebarrel_empty", 1)],
                    outputs: &[("thanainabarrel", 1)],
                    ..Effects::default()
                };
            }
            ("digplainletter", Some("curator")) => {
                return Effects {
                    inputs: &[("digplainletter", 1)],
                    outputs: &[("recommendedletter", 1)],
                    ..Effects::default()
                };
            }
            ("scorpioncageempty", Some("questscorpiona")) => {
                return Effects {
                    inputs: &[("scorpioncageempty", 1)],
                    outputs: &[("scorpioncagea", 1)],
                    ..Effects::default()
                };
            }
            ("scorpioncagea", Some("questscorpionb")) => {
                return Effects {
                    inputs: &[("scorpioncagea", 1)],
                    outputs: &[("scorpioncageab", 1)],
                    ..Effects::default()
                };
            }
            ("scorpioncageab", Some("questscorpionc")) => {
                return Effects {
                    inputs: &[("scorpioncageab", 1)],
                    outputs: &[("scorpioncagefull", 1)],
                    ..Effects::default()
                };
            }
            _ => {}
        }
        // general_use/water_sources.rs2:91-98, cow_milking.rs2:49-57;
        // quest_demon/demon_slayer.rs2:22-40; spinning.rs2:74-79.
        let mut effect = match (text("item"), item_target, text("product")) {
            // light_source.rs2:7-8; smelting.rs2:191-197,221-224;
            // cooking.rs2:165-185; glass.rs2:12-20; quest_itgronigen.rs2:174-185.
            ("tinderbox", "unlit_black_candle", _) => {
                exchange(&[("unlit_black_candle", 1)], "lit_black_candle")
            }
            ("copper_ore", _, _) if wants("bronze_bar") || text("product") == "bronze_bar" => {
                exchange(&[("copper_ore", 1), ("tin_ore", 1)], "bronze_bar")
            }
            ("seaweed", _, "soda_ash") => exchange(&[("seaweed", 1)], "soda_ash"),
            ("bucket_empty", _, "bucket_sand") => exchange(&[("bucket_empty", 1)], "bucket_sand"),
            ("molten_glass", "lens_mould", _) => exchange(&[("molten_glass", 1)], "lens"),
            // herblore.rs2:10-14,32-33 deletes both potion ingredients, or
            // just the grindable; the pestle and mortar is retained.
            ("harralander", "vial_water", _) => {
                exchange(&[("harralander", 1), ("vial_water", 1)], "harralandervial")
            }
            ("blamish_snail_slime", "harralandervial", _) => exchange(
                &[("blamish_snail_slime", 1), ("harralandervial", 1)],
                "blamish_oil",
            ),
            ("tarromin", "vial_water", _) => {
                exchange(&[("tarromin", 1), ("vial_water", 1)], "tarrominvial")
            }
            ("ashes", "tarrominvial", _) => {
                exchange(&[("ashes", 1), ("tarrominvial", 1)], "mort_serum3")
            }
            ("ranarr_weed", "vial_water", _) => {
                exchange(&[("ranarr_weed", 1), ("vial_water", 1)], "ranarrvial")
            }
            ("eadgar_troll_thistle", _, _) => {
                exchange(&[("eadgar_troll_thistle", 1)], "eadgar_dried_troll_thistle")
            }
            ("pestle_and_mortar", "eadgar_dried_troll_thistle", _) => exchange(
                &[("eadgar_dried_troll_thistle", 1)],
                "eadgar_ground_troll_thistle",
            ),
            ("eadgar_ground_troll_thistle", "ranarrvial", _) => exchange(
                &[("eadgar_ground_troll_thistle", 1), ("ranarrvial", 1)],
                "eadgar_ground_troll_thistle_potion",
            ),
            // misc_quest.rs2:8-16; weapon_poison.rs2:122-134.
            ("logs", "misc_giant_nib", _) => {
                exchange(&[("logs", 1), ("misc_giant_nib", 1)], "misc_giant_pen")
            }
            ("tbwt_poisonous_karambwan_paste", "iron_spear", _) => exchange(
                &[("tbwt_poisonous_karambwan_paste", 1), ("iron_spear", 1)],
                "tbwt_iron_spear_kp",
            ),
            // quest_desertrescue.rs2:612-631,670-672; knife is retained
            // for cutting_fruit.rs2:78-85 (dicing gives one chunk item).
            ("bronze_bar", _, _) if wants("thprotodarttip") => {
                exchange(&[("bronze_bar", 1)], "thprotodarttip")
            }
            ("feather", "thprotodarttip", _) => {
                exchange(&[("feather", 10), ("thprotodarttip", 1)], "thprotodart")
            }
            ("knife", "pineapple", "pineapple_chunks") => {
                exchange(&[("pineapple", 1)], "pineapple_chunks")
            }
            // quest_haunted.rs2:75-79.
            ("poison", "fish_food", _) => {
                exchange(&[("poison", 1), ("fish_food", 1)], "poisoned_fish_food")
            }
            ("bucket_empty", _, "bucket_water") => exchange(&[("bucket_empty", 1)], "bucket_water"),
            ("jug_empty", _, "jug_water") => exchange(&[("jug_empty", 1)], "jug_water"),
            ("vial_empty", _, "vial_water") => exchange(&[("vial_empty", 1)], "vial_water"),
            ("bucket_empty", _, "bucket_milk") => exchange(&[("bucket_empty", 1)], "bucket_milk"),
            ("bucket_water", _, "bucket_empty") => exchange(&[("bucket_water", 1)], "bucket_empty"),
            ("wool", _, "ball_of_wool") => exchange(&[("wool", 1)], "ball_of_wool"),
            // pies.rs2:39-61 and dye_cape.rs2:137-149: both ingredients are consumed.
            ("pastry_dough", "piedish", _) => {
                exchange(&[("pastry_dough", 1), ("piedish", 1)], "pie_shell")
            }
            ("redberries", "pie_shell", _) => exchange(
                &[("redberries", 1), ("pie_shell", 1)],
                "uncooked_redberry_pie",
            ),
            ("reddye", "yellowdye", _) | ("yellowdye", "reddye", _) => {
                exchange(&[("reddye", 1), ("yellowdye", 1)], "orangedye")
            }
            // quest_gobdip/goblin_mail.rs2:8-12.
            ("orangedye", "goblin_armour", _) => exchange(
                &[("orangedye", 1), ("goblin_armour", 1)],
                "goblin_armour_orange",
            ),
            ("bluedye", "goblin_armour", _) => exchange(
                &[("bluedye", 1), ("goblin_armour", 1)],
                "goblin_armour_darkblue",
            ),
            // pottery.rs2:47-55; glass.rs2:42-46 return the empty container.
            ("clay", "jug_water", "softclay") => Effects {
                additional: &[("jug_empty", 1)],
                ..exchange(&[("clay", 1), ("jug_water", 1)], "softclay")
            },
            ("bucket_sand", _, "molten_glass") => Effects {
                additional: &[("bucket_empty", 1)],
                ..exchange(&[("bucket_sand", 1), ("soda_ash", 1)], "molten_glass")
            },
            // oily_fishing_rod.rs2:4-12; quest_murder.rs2:310-314.
            ("blamish_oil", "fishing_rod", "oily_fishing_rod") => Effects {
                additional: &[("vial_empty", 1)],
                ..exchange(
                    &[("blamish_oil", 1), ("fishing_rod", 1)],
                    "oily_fishing_rod",
                )
            },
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
            // quest_upass/upass_bridge.rs2:14-20,26-30 checks only the
            // source arrow stack, not additional cloths or the retained tinderbox.
            ("bronze_arrow", "damp_cloth", "unlitarrow") => Effects {
                precheck_excess: &["bronze_arrow"],
                ..exchange(&[("bronze_arrow", 1), ("damp_cloth", 1)], "unlitarrow")
            },
            ("unlitarrow", "tinderbox", "litarrow") => Effects {
                precheck_excess: &["unlitarrow"],
                ..exchange(&[("unlitarrow", 1)], "litarrow")
            },
            // 289 quest_hunt/pirate_message.rs2:20-21; cooking_inv/cakes/cakes.rs2:133-142.
            ("chest_key", _, "piratemessage") => exchange(&[("chest_key", 1)], "piratemessage"),
            ("chocolate_dust", "bucket_milk", "chocolaty_milk") => exchange(
                &[("chocolate_dust", 1), ("bucket_milk", 1)],
                "chocolaty_milk",
            ),
            ("snape_grass", "chocolaty_milk", "hangover_cure") => exchange(
                &[("snape_grass", 1), ("chocolaty_milk", 1)],
                "hangover_cure",
            ),
            // quest_druid.rs2:14-35; quest_fluffs.rs2:195-209.
            ("raw_bear_meat", _, "enchanted_bear_meat") => {
                exchange(&[("raw_bear_meat", 1)], "enchanted_bear_meat")
            }
            ("raw_rat_meat", _, "enchanted_rat_meat") => {
                exchange(&[("raw_rat_meat", 1)], "enchanted_rat_meat")
            }
            ("raw_chicken", _, "enchanted_chicken") => {
                exchange(&[("raw_chicken", 1)], "enchanted_chicken")
            }
            ("raw_beef", _, "enchanted_beef") => exchange(&[("raw_beef", 1)], "enchanted_beef"),
            ("bucket_milk", _, "bucket_empty") => exchange(&[("bucket_milk", 1)], "bucket_empty"),
            // quest_seaslug.rs2:29-40; quest_zanaris.rs2:71-87: tools remain.
            ("broken_glass", "damp_sticks", "dry_sticks") => {
                exchange(&[("damp_sticks", 1)], "dry_sticks")
            }
            ("knife", "dramen_branch", "dramen_staff") => {
                exchange(&[("dramen_branch", 1)], "dramen_staff")
            }
            // quest_elemental_workshop.rs2:150-153,210-213,235-241,261-265.
            ("elemental_workshop_lava_bowl", _, "elemental_workshop_lava_bowl_full") => exchange(
                &[("elemental_workshop_lava_bowl", 1)],
                "elemental_workshop_lava_bowl_full",
            ),
            ("elemental_workshop_lava_bowl_full", _, _) => Effects {
                inputs: &[("elemental_workshop_lava_bowl_full", 1)],
                outputs: &[("elemental_workshop_lava_bowl", 1)],
                ..Effects::default()
            },
            ("elemental_workshop_ore", _, "elemental_workshop_bar") => exchange(
                &[("elemental_workshop_ore", 1), ("coal", 4)],
                "elemental_workshop_bar",
            ),
            ("elemental_workshop_bar", _, "elemental_shield") => {
                exchange(&[("elemental_workshop_bar", 1)], "elemental_shield")
            }
            // area_seers/bees.rs2:32-34.
            ("bucket_empty", _, "bucket_wax") => exchange(&[("bucket_empty", 1)], "bucket_wax"),
            // ogre_arrows.rs2:34-36,60-62: random output is bounded by six.
            ("knife", "achey_tree_logs", _) => Effects {
                inputs: &[("achey_tree_logs", 1)],
                additional: &[("ogre_arrow_shaft", 6)],
                ..Effects::default()
            },
            ("chisel", "wolf_bones", _) => Effects {
                inputs: &[("wolf_bones", 1)],
                additional: &[("wolfbone_arrowheads", 6)],
                ..Effects::default()
            },
            // ogre_arrows.rs2:88-105 guards before deletion only with excess inputs.
            ("feather", "ogre_arrow_shaft", _) => Effects {
                inputs: &[("feather", 4), ("ogre_arrow_shaft", 1)],
                repeated_output: Some(("ogre_headless_arrow", 1)),
                precheck_excess: &["feather", "ogre_arrow_shaft"],
                ..Effects::default()
            },
            ("wolfbone_arrowheads", "ogre_headless_arrow", _) => exchange(
                &[("wolfbone_arrowheads", 1), ("ogre_headless_arrow", 1)],
                "ogre_arrow",
            ),
            // quest_chompybird.rs2:38-39; swamp_toad.rs2:4-8,42,56-67.
            ("empty_ogre_bellows", _, "filled_ogre_bellow3") => {
                exchange(&[("empty_ogre_bellows", 1)], "filled_ogre_bellow3")
            }
            ("filled_ogre_bellow3", _, "bloated_toad") => Effects {
                inputs: &[("filled_ogre_bellow3", 1)],
                additional: &[("filled_ogre_bellow2", 1)],
                minimum_free: 1,
                ..Effects::default()
            },
            // quest_zombiequeen.rs2:1249-1295: the chisel is not consumed.
            ("chisel", "zqbevsword", "zqbonebeads") => {
                exchange(&[("zqbevsword", 1)], "zqbonebeads")
            }
            ("bronzecraftwire", "zqbonebeads", "zqdeadbeads") => {
                exchange(&[("bronzecraftwire", 1), ("zqbonebeads", 1)], "zqdeadbeads")
            }
            ("chisel", "zqboneshard", "zqbonekey") => exchange(&[("zqboneshard", 1)], "zqbonekey"),
            // quest_tbwt.rs2:32-56,136-155,171-207.
            ("tbwt_raw_karambwanji", "tbwt_karambwan_vessel", _) => exchange(
                &[("tbwt_raw_karambwanji", 1), ("tbwt_karambwan_vessel", 1)],
                "tbwt_karambwan_vessel_loaded_with_karambwanji",
            ),
            ("pestle_and_mortar", "tbwt_poorly_cooked_karambwan", _) => exchange(
                &[("tbwt_poorly_cooked_karambwan", 1)],
                "tbwt_poisonous_karambwan_paste",
            ),
            ("pestle_and_mortar", "tbwt_raw_karambwanji", _) => {
                exchange(&[("tbwt_raw_karambwanji", 1)], "tbwt_raw_karambwanji_paste")
            }
            ("seaweed", "tbwt_monkey_skin", _) => exchange(
                &[("seaweed", 1), ("tbwt_monkey_skin", 1)],
                "tbwt_seaweed_in_monkey_skin_sandwich",
            ),
            ("knife", "banana", "tbwt_sliced_banana") => {
                exchange(&[("banana", 1)], "tbwt_sliced_banana")
            }
            ("tbwt_sliced_banana", "karamja_rum", _) => exchange(
                &[("tbwt_sliced_banana", 1), ("karamja_rum", 1)],
                "tbwt_sliced_banana_in_karamja_rum",
            ),
            ("tbwt_jogre_bones", _, "tbwt_burnt_jogre_bones") => {
                exchange(&[("tbwt_jogre_bones", 1)], "tbwt_burnt_jogre_bones")
            }
            ("tbwt_raw_karambwanji_paste", "tbwt_burnt_jogre_bones", _) => exchange(
                &[
                    ("tbwt_raw_karambwanji_paste", 1),
                    ("tbwt_burnt_jogre_bones", 1),
                ],
                "tbwt_burnt_jogre_bones_in_raw_karambwanji_paste",
            ),
            (
                "tbwt_burnt_jogre_bones_in_raw_karambwanji_paste",
                _,
                "tbwt_burnt_jogre_bones_marinated_in_karambwanji",
            ) => exchange(
                &[("tbwt_burnt_jogre_bones_in_raw_karambwanji_paste", 1)],
                "tbwt_burnt_jogre_bones_marinated_in_karambwanji",
            ),
            // eadgar_zoo_keeper_aviary.rs2:44-55,82-102.
            ("vodka", "pineapple_chunks", "eadgar_alco_chunks") => exchange(
                &[("vodka", 1), ("pineapple_chunks", 1)],
                "eadgar_alco_chunks",
            ),
            ("eadgar_alco_chunks", _, "eadgar_drunk_parrot") => {
                exchange(&[("eadgar_alco_chunks", 1)], "eadgar_drunk_parrot")
            }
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
            // quest_troll_love.rs2:79-82,94-97: wax consumes a tin; sled returns one.
            ("bucket_wax", "swamp_tar", _) => exchange(
                &[("bucket_wax", 1), ("swamp_tar", 1), ("cake_tin", 1)],
                "trollromance_wax",
            ),
            ("trollromance_wax", "trollromance_toboggon", _) => Effects {
                inputs: &[("trollromance_wax", 1), ("trollromance_toboggon", 1)],
                additional: &[("cake_tin", 1)],
                ..Effects::default()
            },
            // Cooking consumes before producing either the success OR burnt alternative.
            // skill_cooking/scripts/cooking.rs2:165-185 (377), no pre-delete guard.
            ("raw_lava_eel", _, "lava_eel") => exchange(&[("raw_lava_eel", 1)], "lava_eel"),
            ("raw_beef", _, _) => Effects {
                inputs: &[("raw_beef", 1)],
                ..Effects::default()
            },
            ("cooked_meat", _, _) => Effects {
                inputs: &[("cooked_meat", 1)],
                ..Effects::default()
            },
            ("uncooked_redberry_pie", _, _) => Effects {
                inputs: &[("uncooked_redberry_pie", 1)],
                ..Effects::default()
            },
            // 289 quest_priestperil/trapped_drezel.rs2:147-153.
            ("bucket_murkywater", _, "bucket_blessedwater") => {
                exchange(&[("bucket_murkywater", 1)], "bucket_blessedwater")
            }
            _ => Effects::default(),
        };
        // Elena authors the repeated water fill by `until`, without `product`.
        if text("item") == "bucket_empty" && wants("bucket_water") {
            effect = exchange(&[("bucket_empty", 1)], "bucket_water");
        }
        // quest_elena/mud_patch.rs2:38-41 is the reverse repeated swap.
        if text("item") == "bucket_water"
            && target.and_then(|v| v.get("loc")).and_then(|v| v.as_str()) == Some("plaguemudpatch1")
        {
            effect = exchange(&[("bucket_water", 1)], "bucket_empty");
        }
        return effect;
    }
    // quest_druidspirit/filliman.rs2:165-195: one sickle becomes two items.
    if step.kind == "interact"
        && step.id.0.as_ref() == "bless-sickle"
        && target.and_then(|v| v.get("loc")).and_then(|v| v.as_str())
            == Some("druidic_spirit_grotto")
    {
        return Effects {
            inputs: &[("silver_sickle", 1)],
            additional: &[("silver_sickle_blessed", 1), ("druid_pouch_empty", 1)],
            ..Effects::default()
        };
    }
    if step.kind == "interact" {
        // identify_herb uses inv_setslot (herblore.rs2:1-7), not a new slot.
        if text("op") == "Identify" {
            return match held {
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
            };
        }
        // quest_death.rs2:32-33; quest_zombiequeen.rs2:969-970.
        if held == "death_iou" && wants("death_combination") {
            return exchange(&[("death_iou", 1)], "death_combination");
        }
        if held == "zqzadimusbones" && wants("zqboneshard") {
            return exchange(&[("zqzadimusbones", 1)], "zqboneshard");
        }
        // The dry sticks remain; the torch changes (quest_seaslug.rs2:52-57).
        if held == "dry_sticks" && wants("torch_lit") {
            return exchange(&[("torch_unlit", 1)], "torch_lit");
        }
        // anti_poison.rs2:7-8 replaces the consumed dose in its slot.
        if held == "3doseantipoison" && text("op") == "Drink" {
            return exchange(&[("3doseantipoison", 1)], "2doseantipoison");
        }
        // area_digsite.rs2:41-68 replaces the tray and can add one random
        // find. The maximum receipt needs one free slot; do not credit the tray
        // and then forget the gem/sample/shell/nugget/coin alternative.
        if held == "tray_mud" && text("op") == "Search" {
            return Effects {
                inputs: &[("tray_mud", 1)],
                additional: &[("tray_empty", 1)],
                minimum_free: 1,
                ..Effects::default()
            };
        }
        // Burnt pie is emptied in place (pies.rs2:34-37). Millbase uses one
        // pot before adding flour (general_use/windmills.rs2:112-125).
        if held == "burnt_pie" && wants("piedish") {
            return exchange(&[("burnt_pie", 1)], "piedish");
        }
        if wants("pot_flour") {
            return exchange(&[("pot_empty", 1)], "pot_flour");
        }
    }
    Effects::default()
}
