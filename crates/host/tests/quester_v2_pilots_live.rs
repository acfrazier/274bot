//! Bare-minimum live Engine Q pilots for Quester v2.
//!
//! Proves:
//! 1. Honest upfront preflight block on missing coins (`live_v2_pilot_hunt_shortage_block`).
//! 2. Bare-minimum Cook's Assistant with 0 coins & empty pack (`live_v2_pilot_cook_bare_minimum`).
//! 3. Bare-minimum Pirate's Treasure with only 100 coins (`live_v2_pilot_hunt_bare_minimum`).
//! 4. Bare-minimum Elemental Workshop (`live_v2_pilot_elemental_workshop_bare_minimum`).
//! 5. Bare-minimum Dragon Slayer with Neural PvE default (`live_v2_pilot_dragon_bare_minimum_neural`).

#![cfg(all(feature = "live-harness", feature = "test-support"))]

#[path = "common/quester_live.rs"]
mod quester_live;

use api::snapshot::{GameSnapshot, QuestListStatus, WorldTile};
use quester_live::{Cell, Mode};
use script::native::NativePhase;
use serde_json::json;
use std::time::Duration;

fn is_quest_complete(snapshot: &GameSnapshot, display: &str) -> bool {
    snapshot.quest_statuses().iter().any(|row| {
        row.name.trim().eq_ignore_ascii_case(display) && row.status() == QuestListStatus::Complete
    })
}

fn require_live_env() -> bool {
    if !api::test_support::game_data_available() {
        return false;
    }
    std::env::var("LIVE").as_deref() == Ok("1")
}

fn start_v2(quest: &'static str) -> quester_live::StartFamily {
    Box::new(move |handle, account, _| {
        handle.start_compiled(
            account,
            script::CompiledId("Quester"),
            serde_json::from_value(json!({
                "quests": [quest],
                "allow_wilderness": false,
                "allow_teleports": true,
                "allow_bank_fetch": true
            }))
            .expect("valid v2 settings"),
        )
    })
}

#[test]
#[ignore = "requires LIVE=1 and Engine Q (44694/1180)"]
fn live_v2_pilot_hunt_shortage_block() {
    if !require_live_env() {
        return;
    }
    let mut scenario = scenario::quester_stage(
        "qv2-hunt-shortage",
        "Pirate's Treasure",
        "hunt",
        0,
        &[],
        WorldTile {
            x: 3208,
            z: 3220,
            level: 2,
        },
    );
    scenario.settings.deadline = Duration::from_secs(180);
    let receipt = quester_live::run_family_expected_blocked(
        Cell {
            quest: "hunt",
            display: "Pirate's Treasure",
            label: "v2-hunt-shortage".into(),
            scenario,
            start_settings: serde_json::from_value(json!({"quests":["hunt"]})).unwrap(),
            mode: Mode::ExpectedNamedStop {
                reason: "preflight-shortage".into(),
            },
            observe_start: None,
        },
        start_v2("hunt"),
        Box::new(|_snapshot, status, _lifecycle| {
            let Some(status) = status else {
                return Ok(None);
            };
            if status.phase == NativePhase::Blocked {
                let failure = status.failure.as_ref().ok_or("blocked without failure")?;
                if failure.code.as_ref() != "preflight-shortage" {
                    return Err(format!("expected preflight-shortage, got {}", failure.code));
                }
                return Ok(Some(json!({
                    "blocked": true,
                    "code": failure.code.as_ref(),
                    "message": failure.message.as_ref(),
                })));
            }
            Ok(None)
        }),
    )
    .expect("Pirate's Treasure with 0 coins must block upfront on preflight-shortage");
    assert_eq!(receipt["family_receipt"]["blocked"], json!(true));
}

#[test]
#[ignore = "requires LIVE=1 and Engine Q (44694/1180)"]
fn live_v2_pilot_cook_bare_minimum() {
    if !require_live_env() {
        return;
    }
    let mut scenario = scenario::quester_stage(
        "qv2-cook-bare",
        "Cook's Assistant",
        "cookquest",
        0,
        &[],
        WorldTile {
            x: 3209,
            z: 3215,
            level: 0,
        },
    );
    scenario.settings.deadline = Duration::from_secs(840);
    let receipt = quester_live::run_family(
        Cell {
            quest: "cook",
            display: "Cook's Assistant",
            label: "v2-cook-bare".into(),
            scenario,
            start_settings: serde_json::from_value(json!({"quests":["cook"]})).unwrap(),
            mode: Mode::Clean,
            observe_start: None,
        },
        start_v2("cook"),
        Box::new(|snapshot, _status, _lifecycle| {
            if is_quest_complete(snapshot, "Cook's Assistant") {
                return Ok(Some(json!({"quest": "cook", "complete": true})));
            }
            Ok(None)
        }),
    )
    .expect("Cook's Assistant bare minimum must complete cleanly");
    assert_eq!(receipt["family_receipt"]["complete"], json!(true));
}

#[test]
#[ignore = "requires LIVE=1 and Engine Q (44694/1180)"]
fn live_v2_pilot_hunt_bare_minimum() {
    if !require_live_env() {
        return;
    }
    let mut scenario = scenario::quester_stage(
        "qv2-hunt-bare",
        "Pirate's Treasure",
        "hunt",
        0,
        &[("coins", 100)],
        WorldTile {
            x: 3053,
            z: 3253,
            level: 0,
        },
    );
    scenario.settings.deadline = Duration::from_secs(840);
    let receipt = quester_live::run_family(
        Cell {
            quest: "hunt",
            display: "Pirate's Treasure",
            label: "v2-hunt-bare".into(),
            scenario,
            start_settings: serde_json::from_value(json!({"quests":["hunt"]})).unwrap(),
            mode: Mode::Clean,
            observe_start: None,
        },
        start_v2("hunt"),
        Box::new(|snapshot, _status, _lifecycle| {
            if is_quest_complete(snapshot, "Pirate's Treasure") {
                return Ok(Some(json!({"quest": "hunt", "complete": true})));
            }
            Ok(None)
        }),
    )
    .expect("Pirate's Treasure bare minimum (100 coins) must complete cleanly");
    assert_eq!(receipt["family_receipt"]["complete"], json!(true));
}

fn splice_pre_start_cheats(scenario: &mut scenario::Scenario, cheats: Vec<String>) {
    let idx = scenario
        .steps
        .iter()
        .position(|step| step.name == "reset quest stage")
        .expect("quester_stage has reset quest stage step");
    let step = scenario::Step {
        name: "seed bare-minimum pilot stats & prerequisites",
        kind: scenario::StepKind::Perform {
            send: Box::new(move |client, _| {
                for cmd in &cheats {
                    let _ = api::interact::cheat(client, cmd);
                }
                true
            }),
        },
        wait: scenario::Wait {
            arm: scenario::Proof::Stat { id: 16, min: 0 },
            budget_ticks: 80,
        },
    };
    scenario.steps.insert(idx, step);
}

#[test]
#[ignore = "requires LIVE=1 and Engine Q (44694/1180)"]
fn live_v2_pilot_elemental_workshop_bare_minimum() {
    if !require_live_env() {
        return;
    }
    let mut scenario = scenario::quester_stage(
        "qv2-elem-bare",
        "Elemental Workshop",
        "elemental_workshop_bits",
        0,
        &[
            ("knife", 1),
            ("hammer", 1),
            ("thread", 1),
            ("coal", 4),
            ("bronze_pickaxe", 1),
            ("iron_scimitar", 1),
            ("lobster", 8),
        ],
        WorldTile {
            x: 2716,
            z: 3482,
            level: 0,
        },
    );
    splice_pre_start_cheats(
        &mut scenario,
        vec![
            "setstat mining 20".into(),
            "setstat smithing 20".into(),
            "setstat crafting 20".into(),
            "setstat attack 30".into(),
            "setstat strength 30".into(),
            "setstat defence 30".into(),
            "setstat hitpoints 30".into(),
        ],
    );
    scenario.settings.deadline = Duration::from_secs(840);
    let receipt = quester_live::run_family(
        Cell {
            quest: "elemental_workshop",
            display: "Elemental Workshop",
            label: "v2-elem-bare".into(),
            scenario,
            start_settings: serde_json::from_value(json!({"quests":["elemental_workshop"]}))
                .unwrap(),
            mode: Mode::Clean,
            observe_start: None,
        },
        start_v2("elemental_workshop"),
        Box::new(|snapshot, _status, _lifecycle| {
            if is_quest_complete(snapshot, "Elemental Workshop") {
                return Ok(Some(
                    json!({"quest": "elemental_workshop", "complete": true}),
                ));
            }
            Ok(None)
        }),
    )
    .expect("Elemental Workshop bare minimum must complete cleanly");
    assert_eq!(receipt["family_receipt"]["complete"], json!(true));
}

#[test]
#[ignore = "requires LIVE=1 and Engine Q (44694/1180)"]
fn live_v2_pilot_dragon_bare_minimum_neural() {
    if !require_live_env() {
        return;
    }
    let mut scenario = scenario::quester_stage_with_watch(
        scenario::QuesterStageSpec {
            name: "qv2-dragon-neural",
            quest_display: "Dragon Slayer",
            varp: "dragonquest",
            value: 0,
            items: &[
                ("coins", 12_500),
                ("silk", 1),
                ("lobster_pot", 1),
                ("wizards_mind_bomb", 1),
                ("bowl_unfired", 1),
                ("rune_scimitar", 1),
                ("rune_chainbody", 1),
                ("adamant_platelegs", 1),
                ("swordfish", 14),
            ],
            stand: WorldTile {
                x: 3191,
                z: 3362,
                level: 0,
            },
        },
        5400,
    );
    splice_pre_start_cheats(
        &mut scenario,
        vec![
            "setvar arthur 7".into(),
            "setvar rjquest 100".into(),
            "setvar goblinquest 6".into(),
            "setvar grandtree 160".into(),
            "setvar upass 10".into(),
            "setvar haunted 3".into(),
            "setvar druidquest 4".into(),
            "setvar qp 34".into(),
            "givebank hammer 1".into(),
            "givebank woodplank 3".into(),
            "givebank nails 12".into(),
            "givebank rune_full_helm 1".into(),
            "givebank rune_platelegs 1".into(),
            "givebank amulet_of_power 1".into(),
            "givebank swordfish 35".into(),
            "setstat attack 50".into(),
            "setstat strength 50".into(),
            "setstat defence 50".into(),
            "setstat hitpoints 55".into(),
        ],
    );
    scenario.settings.deadline = Duration::from_secs(1800);
    let receipt = quester_live::run_family(
        Cell {
            quest: "dragon",
            display: "Dragon Slayer",
            label: "v2-dragon-neural".into(),
            scenario,
            start_settings: serde_json::from_value(json!({"quests":["dragon"]})).unwrap(),
            mode: Mode::Clean,
            observe_start: None,
        },
        start_v2("dragon"),
        Box::new(|snapshot, _status, _lifecycle| {
            if is_quest_complete(snapshot, "Dragon Slayer") {
                return Ok(Some(json!({"quest": "dragon", "complete": true})));
            }
            Ok(None)
        }),
    )
    .expect("Dragon Slayer bare minimum with Neural PvE default must complete cleanly");
    assert_eq!(receipt["family_receipt"]["complete"], json!(true));
}

#[test]
#[ignore = "requires LIVE=1 and Engine Q (44694/1180)"]
fn live_v2_pilot_upass_grid() {
    if !require_live_env() {
        return;
    }
    let mut scenario = scenario::quester_stage(
        "qv2-upass-grid",
        "Underground Pass",
        "upass",
        3,
        &[
            ("rope", 1),
            ("spade", 1),
            ("tinderbox", 1),
            ("woodplank", 1),
            ("bucket_empty", 1),
            ("shortbow", 1),
            ("bronze_arrow", 20),
            ("lobster", 14),
        ],
        WorldTile {
            x: 2477,
            z: 9677,
            level: 0,
        },
    );
    splice_pre_start_cheats(
        &mut scenario,
        vec![
            "setvar biohazard 16".into(),
            "setstat ranged 25".into(),
            "setstat agility 25".into(),
            "setstat hitpoints 45".into(),
        ],
    );
    scenario.settings.deadline = Duration::from_secs(240);
    let receipt = quester_live::run_family(
        Cell {
            quest: "upass",
            display: "Underground Pass",
            label: "v2-upass-grid".into(),
            scenario,
            start_settings: serde_json::from_value(json!({"quests":["upass"]})).unwrap(),
            mode: Mode::Clean,
            observe_start: None,
        },
        start_v2("upass"),
        Box::new(|snapshot, _status, _lifecycle| {
            let Some(here) = snapshot.local_player().map(|p| p.player.actor.tile) else {
                return Ok(None);
            };
            if here.level == 0 && here.x <= 2466 && (9673..=9683).contains(&here.z) {
                return Ok(Some(json!({
                    "grid_crossed": true,
                    "tile": [here.x, here.z, here.level],
                })));
            }
            Ok(None)
        }),
    )
    .expect("Underground Pass custom upass_grid handler must cross floor grid cleanly");
    assert_eq!(receipt["family_receipt"]["grid_crossed"], json!(true));
}

#[test]
#[ignore = "requires LIVE=1 and Engine Q (44694/1180)"]
fn live_v2_wave1_queue_runemysteries_doric() {
    if !require_live_env() {
        return;
    }
    let mut scenario = scenario::quester_stage(
        "qv2-w1-rm-doric",
        "Rune Mysteries Quest",
        "runemysteries",
        0,
        &[("coins", 10)],
        WorldTile {
            x: 3222,
            z: 3218,
            level: 0,
        },
    );
    splice_pre_start_cheats(&mut scenario, vec!["setstat mining 15".into()]);
    scenario.settings.deadline = Duration::from_secs(900);
    let start_queue: quester_live::StartFamily = Box::new(|handle, account, _| {
        handle.start_compiled(
            account,
            script::CompiledId("Quester"),
            serde_json::from_value(json!({
                "quests": ["runemysteries", "doric"],
                "allow_wilderness": false,
                "allow_teleports": true,
                "allow_bank_fetch": true
            }))
            .expect("valid v2 queue settings"),
        )
    });
    let receipt = quester_live::run_family(
        Cell {
            quest: "runemysteries",
            display: "Rune Mysteries Quest",
            label: "v2-w1-rm-doric".into(),
            scenario,
            start_settings: serde_json::from_value(json!({"quests":["runemysteries","doric"]}))
                .unwrap(),
            mode: Mode::Clean,
            observe_start: None,
        },
        start_queue,
        Box::new(|snapshot, _status, _lifecycle| {
            let rm_done = is_quest_complete(snapshot, "Rune Mysteries Quest");
            let doric_done = is_quest_complete(snapshot, "Doric's Quest");
            if rm_done && doric_done {
                return Ok(Some(json!({
                    "runemysteries": true,
                    "doric": true,
                })));
            }
            Ok(None)
        }),
    )
    .expect("Wave 1 F2P 2-quest queue (Rune Mysteries -> Doric's Quest) must complete cleanly");
    assert_eq!(receipt["family_receipt"]["runemysteries"], json!(true));
    assert_eq!(receipt["family_receipt"]["doric"], json!(true));
}

fn leak_str(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

fn collect_prereq_cheats(
    root_quest_id: &str,
    quest_id: &str,
    visited: &mut std::collections::HashSet<String>,
    out: &mut Vec<String>,
) {
    let Some(doc) = script::quester_v2::registry::bundled_quest(quest_id) else {
        return;
    };
    for prereq in &doc.prereqs {
        if visited.insert(prereq.clone()) {
            collect_prereq_cheats(root_quest_id, prereq, visited, out);
            if let Some(pdoc) = script::quester_v2::registry::bundled_quest(prereq) {
                let mut val = pdoc.complete_bit.map_or(pdoc.complete, |bit| 1i32 << bit);
                if pdoc.id == "priestperil" {
                    val = val.max(61);
                }
                out.push(format!("setvar {} {val}", pdoc.varp));
                if pdoc.id == "death" {
                    out.push("setvar death_map 7".to_owned());
                }
                if pdoc.id == "troll" {
                    out.push("setvar troll_varbit 63".to_owned());
                }
                if pdoc.id == "upass" {
                    out.push("setvar ibanmulti 510432".to_owned());
                }
                if pdoc.id == "upass" && root_quest_id != "regicide" {
                    out.push("setvar regicide_quest 1".to_owned());
                }
            }
        }
    }
}

fn doc_has_fight(doc: &script::quester_v2::schema::QuestDoc) -> bool {
    if doc.food_hp.is_some_and(|hp| hp > 0) {
        return true;
    }
    for seq in &doc.sequences {
        if seq.steps.iter().any(|step| {
            matches!(
                step,
                script::quester_v2::schema::QuestStep::Combat { .. }
                    | script::quester_v2::schema::QuestStep::Equip {
                        food_hp: Some(1..),
                        ..
                    }
            )
        }) {
            return true;
        }
    }
    false
}

fn sweep_stat_levels(
    doc: &script::quester_v2::schema::QuestDoc,
) -> std::collections::BTreeMap<String, i32> {
    let mut levels: std::collections::BTreeMap<String, i32> = std::collections::BTreeMap::new();
    if doc_has_fight(doc) {
        for (skill, lvl) in [
            ("attack", 40),
            ("strength", 40),
            ("defence", 40),
            ("hitpoints", 40),
            ("prayer", 43),
            ("ranged", 40),
            ("magic", 40),
        ] {
            levels.insert(skill.to_owned(), lvl);
        }
    }
    for req in &doc.skills {
        let key = req.skill.to_ascii_lowercase();
        let entry = levels.entry(key).or_insert(1);
        *entry = (*entry).max(req.level);
    }
    levels
}

const QP_FILLER_QUESTS: [(&str, i32, i32); 37] = [
    ("runemysteries", 6, 1),
    ("doricquest", 100, 1),
    ("cookquest", 2, 1),
    ("rjquest", 100, 5),
    ("hetty", 3, 1),
    ("chompybird", 65, 2),
    ("prieststart", 5, 1),
    ("squire", 7, 1),
    ("imp", 2, 1),
    ("goblinquest", 6, 5),
    ("sheep", 22, 1),
    ("fluffs", 6, 1),
    ("demonstart", 30, 3),
    ("princequest", 110, 3),
    ("spy", 4, 3),
    ("haunted", 3, 4),
    ("hunt", 4, 2),
    ("drunkmonkquest", 80, 1),
    ("vampire", 3, 3),
    ("totemquest", 5, 1),
    ("fishingcompo", 5, 1),
    ("scorpcatcher", 6, 1),
    ("seaslugquest", 12, 1),
    ("treequest", 9, 2),
    ("grail", 10, 2),
    ("ballquest", 7, 4),
    ("murderquest", 2, 3),
    ("hazeelcultquest", 9, 1),
    ("itgronigen", 7, 2),
    ("arenaquest", 14, 2),
    ("ikov", 80, 1),
    ("sheepherderquest", 3, 4),
    ("mcannon", 11, 1),
    ("grandtree", 160, 5),
    ("itexamlevel", 9, 2),
    ("desertrescue", 30, 2),
    ("misc_quest", 100, 1),
];

fn build_sweep_cheats(doc: &script::quester_v2::schema::QuestDoc) -> Vec<String> {
    let mut cheats = Vec::new();
    let mut visited = std::collections::HashSet::new();
    collect_prereq_cheats(&doc.id, &doc.id, &mut visited, &mut cheats);
    if doc.min_qp > 0 {
        let mut seeded: std::collections::HashSet<String> = cheats
            .iter()
            .filter_map(|c| c.strip_prefix("setvar "))
            .filter_map(|rest| rest.split_whitespace().next())
            .map(str::to_owned)
            .collect();
        seeded.insert(doc.varp.clone());
        let mut filler_qp = 0;
        for &(varp, val, qp) in &QP_FILLER_QUESTS {
            if filler_qp >= doc.min_qp {
                break;
            }
            if seeded.insert(varp.to_owned()) {
                cheats.push(format!("setvar {varp} {val}"));
                filler_qp += qp;
            }
        }
    }
    for (skill, lvl) in sweep_stat_levels(doc) {
        cheats.push(format!("setstat {skill} {lvl}"));
    }
    cheats
}

fn splice_post_relog_cheats(scenario: &mut scenario::Scenario, cheats: Vec<String>, min_qp: i32) {
    if cheats.is_empty() {
        return;
    }
    let idx = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
        .expect("quester_stage has StartScript step");
    scenario.steps.insert(
        idx,
        scenario::Step {
            name: "seed post-relog quest points",
            kind: scenario::StepKind::Perform {
                send: Box::new(move |client, _| {
                    for cmd in &cheats {
                        let _ = api::interact::cheat(client, cmd);
                    }
                    true
                }),
            },
            wait: scenario::Wait {
                arm: scenario::Proof::Varp {
                    id: 101,
                    min: min_qp,
                },
                budget_ticks: 40,
            },
        },
    );
}

struct SweepPrereqs;

impl script::acquire::dag::QuestProgress for SweepPrereqs {
    fn complete(&self, _quest: &str) -> Option<bool> {
        Some(true)
    }
}

#[derive(Debug)]
struct SweepWilderness;

impl script::native::WildernessLevels for SweepWilderness {
    fn level(&self, tile: WorldTile) -> i32 {
        if tile.level == 0 && tile.z >= 3525 {
            ((tile.z - 3520) / 8) + 1
        } else {
            0
        }
    }
}

fn resolve_sweep_alias(
    data: &api::game_data::SelectedGameData,
    doc: &script::quester_v2::schema::QuestDoc,
    name: &str,
    already_seeded: &[(String, i32)],
) -> Option<String> {
    let trimmed = name.trim();
    if let Some(req) = doc
        .items
        .iter()
        .find(|it| {
            (it.item.eq_ignore_ascii_case(trimmed)
                || data
                    .item_by_alias(&it.item)
                    .and_then(|row| row.name.as_deref())
                    .is_some_and(|n| n.eq_ignore_ascii_case(trimmed)))
                && !already_seeded.iter().any(|(a, _)| a == &it.item)
        })
        .or_else(|| {
            doc.items.iter().find(|it| {
                it.item.eq_ignore_ascii_case(trimmed)
                    || data
                        .item_by_alias(&it.item)
                        .and_then(|row| row.name.as_deref())
                        .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
            })
        })
    {
        if data.item_by_alias(&req.item).is_some() {
            return Some(req.item.clone());
        }
    }
    if let Some(row) = data.item_by_alias(trimmed) {
        return row.alias.clone();
    }
    data.items()
        .iter()
        .find(|item| {
            item.certificate_template == -1
                && !item.stack_variant
                && item
                    .name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
                && !item
                    .alias
                    .as_deref()
                    .is_some_and(|al| already_seeded.iter().any(|(a, _)| a == al))
        })
        .and_then(|row| row.alias.clone())
}

fn build_sweep_pack_views(
    data: &api::game_data::SelectedGameData,
    items: &[(&str, i32)],
) -> Vec<api::snapshot::ItemView> {
    let mut views = Vec::new();
    let mut slot = 0_i32;
    for &(alias, qty) in items {
        let Some(row) = data.item_by_alias(alias) else {
            continue;
        };
        let copies = if row.stackable { 1 } else { qty.max(1) };
        let count = if row.stackable { qty.max(1) } else { 1 };
        for _ in 0..copies {
            views.push(api::snapshot::ItemView {
                def: api::obj_names::ItemDefView {
                    id: row.id,
                    name: row.name.clone(),
                    stackable: row.stackable,
                    members: row.members,
                    base_value: row.cost,
                    noted: false,
                    certificate_link: -1,
                    certificate_template: -1,
                },
                container: api::snapshot::ItemContainer::Inventory,
                action_family: api::snapshot::ItemActionFamily::Held,
                slot,
                count,
                actions: Vec::new(),
                component_id: -1,
            });
            slot += 1;
        }
    }
    views
}

fn build_sweep_stats(doc: &script::quester_v2::schema::QuestDoc) -> Vec<api::snapshot::StatView> {
    let levels = sweep_stat_levels(doc);
    let mut stats = Vec::new();
    for (idx, name) in [
        "Attack",
        "Defence",
        "Strength",
        "Hitpoints",
        "Ranged",
        "Prayer",
        "Magic",
        "Cooking",
        "Woodcutting",
        "Fletching",
        "Fishing",
        "Firemaking",
        "Crafting",
        "Smithing",
        "Mining",
        "Herblore",
        "Agility",
        "Thieving",
        "Runecraft",
    ]
    .iter()
    .enumerate()
    {
        let default_lvl = if *name == "Hitpoints" { 10 } else { 1 };
        let base = levels
            .get(&name.to_ascii_lowercase())
            .copied()
            .unwrap_or(default_lvl)
            .max(default_lvl);
        stats.push(api::snapshot::StatView {
            index: idx as i32,
            name: (*name).to_owned(),
            effective: base,
            base,
            xp: 0,
            used: true,
        });
    }
    stats
}

struct SweepSeedPlan {
    coins: i32,
    bank_items: Vec<(String, i32)>,
}

fn build_sweep_bank_views(
    data: &api::game_data::SelectedGameData,
    items: &[(&str, i32)],
) -> api::bank_memory::BankMemory {
    let mut views = Vec::new();
    for (slot, &(alias, qty)) in items.iter().enumerate() {
        let Some(row) = data.item_by_alias(alias) else {
            continue;
        };
        views.push(api::snapshot::ItemView {
            def: api::obj_names::ItemDefView {
                id: row.id,
                name: row.name.clone(),
                stackable: true,
                members: row.members,
                base_value: row.cost,
                noted: false,
                certificate_link: -1,
                certificate_template: -1,
            },
            container: api::snapshot::ItemContainer::Bank,
            action_family: api::snapshot::ItemActionFamily::Held,
            slot: slot as i32,
            count: qty.max(1),
            actions: Vec::new(),
            component_id: -1,
        });
    }
    let mut bank = api::bank_memory::BankMemory::default();
    bank.observe(
        &views,
        views.len() as i32,
        api::bank_memory::ObservedAt {
            unix_secs: 1,
            tick: 1,
            bank_session: 1,
        },
    );
    bank
}

fn build_sweep_seed_plan(
    doc: &script::quester_v2::schema::QuestDoc,
    allow_wilderness: bool,
    coins_override: Option<i32>,
) -> SweepSeedPlan {
    let mut coins = coins_override
        .unwrap_or_else(|| i32::try_from(doc.extra_coins.max(500)).unwrap_or(i32::MAX));
    let mut bank_items: Vec<(String, i32)> = Vec::new();
    let has_fight = doc_has_fight(doc);
    if has_fight {
        for (alias, qty) in [
            ("rune_scimitar", 1),
            ("rune_full_helm", 1),
            ("rune_chainbody", 1),
            ("rune_platelegs", 1),
            ("rune_kiteshield", 1),
            ("amulet_of_power", 1),
        ] {
            bank_items.push((alias.to_owned(), qty));
        }
    }
    let equip_food_sum: i32 = doc
        .sequences
        .iter()
        .flat_map(|seq| seq.steps.iter())
        .filter_map(|step| match step {
            script::quester_v2::schema::QuestStep::Equip { food_hp, .. } => *food_hp,
            _ => None,
        })
        .fold(0i32, i32::saturating_add)
        .min(800);
    let need_hp = doc
        .food_hp
        .unwrap_or(0)
        .max(equip_food_sum)
        .max(if has_fight { 168 } else { 0 });
    let mut shark_qty = if need_hp > 0 {
        ((need_hp + 19) / 20).max(28)
    } else {
        0
    };
    if let Ok(data) = api::game_data::for_revision(client_adapter::io::ClientRevision::R289) {
        for req in &doc.items {
            if req.item.eq_ignore_ascii_case("coins") {
                continue;
            }
            if let Some(alias) = resolve_sweep_alias(&data, doc, &req.item, &bank_items) {
                let want = req.qty.max(1);
                if let Some(existing) = bank_items.iter_mut().find(|(a, _)| a == &alias) {
                    existing.1 = existing.1.max(want);
                } else {
                    bank_items.push((alias, want));
                }
            }
        }
        let stats = build_sweep_stats(doc);
        let spec = doc.to_preflight_spec(&data);
        let mut bank_refs: Vec<(&str, i32)> =
            bank_items.iter().map(|(a, q)| (a.as_str(), *q)).collect();
        if shark_qty > 0 {
            bank_refs.push(("shark", shark_qty));
        }
        let bank = build_sweep_bank_views(&data, &bank_refs);
        let pack = build_sweep_pack_views(&data, &[("coins", coins)]);
        let stock = api::stock::Stock {
            pack: Some(&pack),
            capacity: Some(28),
            worn: Some(&[]),
            bank: Some(&bank),
        };
        let world = script::prep::preflight::PreflightWorld {
            data: &data,
            recipes: None,
            gather: None,
            stats: &stats,
            quests: Some(&SweepPrereqs),
            quest_points: Some(doc.min_qp),
            members: true,
            allow_wilderness,
            wilderness: Some(&SweepWilderness),
            walk: script::native::WalkOptions::default(),
            evidence: api::quest_progress::EvidenceStamp {
                run: api::selected::RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 1,
                sequence: 1,
            },
        };
        if let script::prep::preflight::PreflightVerdict::Blocked { shortages } =
            script::prep::preflight::evaluate(&spec, &stock, world)
        {
            for shortage in shortages {
                match shortage {
                    script::prep::preflight::PreflightShortage::Item { item, qty, .. } => {
                        if let Some(alias) = resolve_sweep_alias(&data, doc, &item, &bank_items) {
                            if let Some(existing) = bank_items.iter_mut().find(|(a, _)| a == &alias)
                            {
                                existing.1 = existing.1.max(qty);
                            } else {
                                bank_items.push((alias, qty));
                            }
                        }
                    }
                    script::prep::preflight::PreflightShortage::LockedGear { item, .. } => {
                        if let Some(alias) = resolve_sweep_alias(&data, doc, &item, &bank_items) {
                            if !bank_items.iter().any(|(a, _)| a == &alias) {
                                bank_items.push((alias, 1));
                            }
                        }
                    }
                    script::prep::preflight::PreflightShortage::Coins { need, .. } => {
                        if coins_override.is_none() {
                            coins = coins.max(i32::try_from(need).unwrap_or(i32::MAX));
                        }
                    }
                    script::prep::preflight::PreflightShortage::Food { need_hp, .. } => {
                        shark_qty = shark_qty.max(((need_hp + 19) / 20 + 6).min(60));
                    }
                    _ => {}
                }
            }
        }
    }
    if coins_override.is_none() {
        coins = coins.saturating_add(500);
    }
    if shark_qty > 0 {
        bank_items.push(("shark".to_owned(), shark_qty));
    }
    SweepSeedPlan { coins, bank_items }
}

#[test]
fn sweep_preflight_passes_for_every_bundled_quest() {
    let Ok(data) = api::game_data::for_revision(client_adapter::io::ClientRevision::R289) else {
        return;
    };
    let mut failures = Vec::new();
    for (quest_id, _) in script::quester_v2::registry::bundled_quest_list() {
        let doc = script::quester_v2::registry::bundled_quest(&quest_id)
            .unwrap_or_else(|| panic!("missing bundled quest {quest_id}"));
        let plan = build_sweep_seed_plan(&doc, false, None);
        let bank_refs: Vec<(&str, i32)> = plan
            .bank_items
            .iter()
            .map(|(a, q)| (a.as_str(), *q))
            .collect();
        let bank = build_sweep_bank_views(&data, &bank_refs);
        let pack = build_sweep_pack_views(&data, &[("coins", plan.coins)]);
        let stats = build_sweep_stats(&doc);
        let spec = doc.to_preflight_spec(&data);
        let stock = api::stock::Stock {
            pack: Some(&pack),
            capacity: Some(28),
            worn: Some(&[]),
            bank: Some(&bank),
        };
        let world = script::prep::preflight::PreflightWorld {
            data: &data,
            recipes: None,
            gather: None,
            stats: &stats,
            quests: Some(&SweepPrereqs),
            quest_points: Some(doc.min_qp),
            members: true,
            allow_wilderness: false,
            wilderness: Some(&SweepWilderness),
            walk: script::native::WalkOptions::default(),
            evidence: api::quest_progress::EvidenceStamp {
                run: api::selected::RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 1,
                sequence: 1,
            },
        };
        if let script::prep::preflight::PreflightVerdict::Blocked { shortages } =
            script::prep::preflight::evaluate(&spec, &stock, world)
        {
            failures.push(format!("{quest_id}: {shortages:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "quests still blocked in sweep preflight:\n{}",
        failures.join("\n")
    );
}

#[test]
#[ignore = "requires LIVE=1, QUESTER_V2_QUEST=<id>, and Engine Q (44694/1180)"]
fn live_v2_quest_by_env() {
    if !require_live_env() {
        return;
    }
    let quest_id =
        std::env::var("QUESTER_V2_QUEST").expect("set QUESTER_V2_QUEST=<bundled quest id>");
    let doc = script::quester_v2::registry::bundled_quest(&quest_id)
        .unwrap_or_else(|| panic!("unknown bundled Quester v2 quest `{quest_id}`"));
    let deadline_secs = std::env::var("QUESTER_V2_DEADLINE_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(900);
    let allow_wilderness = std::env::var("QUESTER_V2_ALLOW_WILDY").as_deref() == Ok("1");
    let coins_override = std::env::var("QUESTER_V2_COINS")
        .ok()
        .and_then(|s| s.parse::<i32>().ok());
    let seed_plan = build_sweep_seed_plan(&doc, allow_wilderness, coins_override);
    let display_static = leak_str(&doc.display);
    let quest_static = leak_str(&doc.id);
    let pack_items: &'static [(&'static str, i32)] =
        Box::leak(vec![("coins", seed_plan.coins)].into_boxed_slice());
    let watch_ticks = if matches!(quest_id.as_str(), "legends" | "mm") {
        20_000
    } else {
        10_000
    };
    let mut scenario = scenario::quester_stage_with_watch(
        scenario::QuesterStageSpec {
            name: leak_str(&format!("qv2-sweep-{quest_id}")),
            quest_display: display_static,
            varp: leak_str(&doc.varp),
            value: 0,
            items: pack_items,
            stand: WorldTile {
                x: 3222,
                z: 3218,
                level: 0,
            },
        },
        watch_ticks,
    );
    let mut cheats = build_sweep_cheats(&doc);
    for (alias, qty) in &seed_plan.bank_items {
        cheats.push(format!("givebank {alias} {qty}"));
    }
    splice_pre_start_cheats(&mut scenario, cheats);
    if doc.min_qp > 0 {
        splice_post_relog_cheats(
            &mut scenario,
            vec![format!("setvar qp {}", doc.min_qp)],
            doc.min_qp,
        );
    }
    scenario.settings.deadline = Duration::from_secs(deadline_secs);
    let start_fn: quester_live::StartFamily = Box::new(move |handle, account, _| {
        handle.start_compiled(
            account,
            script::CompiledId("Quester"),
            serde_json::from_value(json!({
                "quests": [quest_static],
                "allow_wilderness": allow_wilderness,
                "allow_teleports": true,
                "allow_bank_fetch": true
            }))
            .expect("valid v2 settings"),
        )
    });
    let primary_cell = Cell {
        quest: quest_static,
        display: display_static,
        label: format!("v2-sweep-{quest_id}"),
        scenario,
        start_settings: serde_json::from_value(json!({"quests": [quest_static]})).unwrap(),
        mode: Mode::Clean,
        observe_start: None,
    };
    let receipt = if quest_id == "hero" {
        let (partner_cell, partner_tick) =
            build_hero_black_arm_partner_cell(display_static, deadline_secs);
        quester_live::run_family_with_partner(
            primary_cell,
            partner_cell,
            start_fn,
            partner_tick,
            Box::new(move |snapshots| {
                if is_quest_complete(snapshots[0], display_static) {
                    return Ok(Some(json!({"quest": quest_static, "complete": true})));
                }
                Ok(None)
            }),
        )
    } else {
        quester_live::run_family(
            primary_cell,
            start_fn,
            Box::new(move |snapshot, _status, lifecycle| {
                if is_quest_complete(snapshot, display_static) {
                    return Ok(Some(json!({"quest": quest_static, "complete": true})));
                }
                let listed_in_tab = snapshot
                    .quest_statuses()
                    .iter()
                    .any(|row| row.name.trim().eq_ignore_ascii_case(display_static));
                if !listed_in_tab
                    && !snapshot.quest_statuses().is_empty()
                    && lifecycle.is_some_and(|l| l.state == script::ScriptTerminalState::Completed)
                {
                    return Ok(Some(json!({"quest": quest_static, "complete": true})));
                }
                Ok(None)
            }),
        )
    }
    .unwrap_or_else(|err| panic!("Quester v2 `{quest_id}` failed: {err}"));
    let receipt_key = if quest_id == "hero" {
        "pair_receipt"
    } else {
        "family_receipt"
    };
    assert_eq!(receipt[receipt_key]["complete"], json!(true));
}

fn build_hero_black_arm_partner_cell(
    display: &'static str,
    deadline_secs: u64,
) -> (Cell, quester_live::PartnerTick) {
    let mut partner_scenario = scenario::quester_stage_with_watch(
        scenario::QuesterStageSpec {
            name: "qv2-sweep-hero-partner",
            quest_display: display,
            varp: "heroquest",
            value: 11,
            items: &[("coins", 100)],
            stand: WorldTile {
                x: 2775,
                z: 3197,
                level: 0,
            },
        },
        10_000,
    );
    splice_pre_start_cheats(
        &mut partner_scenario,
        vec![
            "setvar blackarmgang 4".to_owned(),
            "setvar heroquest 11".to_owned(),
        ],
    );
    partner_scenario.settings.start_script = None;
    partner_scenario.settings.deadline = Duration::from_secs(deadline_secs);
    let mut last_action_tick: u64 = 0;
    let mut logged_start = false;
    let mut last_diag_tick: u64 = 0;
    let partner_tick: quester_live::PartnerTick = Box::new(move |client, snapshot| {
        let tick = snapshot.tick() as u64;
        if tick == last_action_tick {
            return;
        }
        if !logged_start {
            logged_start = true;
            eprintln!(
                "hero partner active tick={tick} players={} npcs={} locs={}",
                snapshot.players().len(),
                snapshot.npcs().len(),
                snapshot.locs().len(),
            );
        }
        let mut ix = api::interact::Interactions::new(snapshot, client);
        if snapshot.chat_continue_component_id() >= 0 {
            if matches!(
                ix.continue_dialog(None),
                api::interact::SendResult::Sent { .. }
            ) {
                last_action_tick = tick;
            }
            return;
        }
        if let Some((idx, _)) = snapshot
            .chat_options()
            .iter()
            .enumerate()
            .find(|(_, opt)| opt.text.contains("quick look"))
        {
            if matches!(
                ix.answer_choice((idx + 1) as i32),
                api::interact::SendResult::Sent { .. }
            ) {
                last_action_tick = tick;
            }
            return;
        }
        let in_alcove = |t: WorldTile| {
            t.level == 0 && (2780..=2782).contains(&t.x) && (3197..=3199).contains(&t.z)
        };
        let at_window = snapshot
            .players()
            .iter()
            .any(|p| in_alcove(p.network) || in_alcove(p.actor.tile));
        let grip = snapshot
            .npcs()
            .iter()
            .find(|npc| npc.r#type == Some(792) || npc.name.as_deref() == Some("Grip"));
        let cupboard = snapshot
            .locs()
            .iter()
            .find(|loc| loc.id == 2635 || loc.id == 2636);
        if at_window && tick >= last_diag_tick.saturating_add(50) {
            last_diag_tick = tick;
            let alcove_player = snapshot
                .players()
                .iter()
                .find(|p| in_alcove(p.network) || in_alcove(p.actor.tile))
                .map(|p| (p.network, p.actor.tile));
            eprintln!(
                "hero partner diag tick={tick} at_window={at_window} alcove={alcove_player:?} grip={:?} cupboard={:?}",
                grip.map(|g| (g.r#type, g.tile, g.in_combat)),
                cupboard.map(|c| (c.id, c.tile)),
            );
        }
        if !at_window {
            return;
        }
        let Some(grip) = grip else {
            return;
        };
        // summon_grip walks Grip to (2777, 3198) for p_delay(6) after the last dialogue page.
        // Both (2777, 3198) and (2777, 3197) have unobstructed LOS from (2780, 3198) past
        // barrel 362 at (2779, 3197). Skip summoning while another NPC (e.g. a Pirate Guard)
        // stands in the doorway at (2777, 3197..=3198), because cupboard dialogue freezes the
        // guard in place and body-blocks Grip at (2777, 3196).
        let doorway_blocked = snapshot.npcs().iter().any(|npc| {
            npc.r#type != Some(792)
                && npc.tile.level == 0
                && npc.tile.x == 2777
                && (3197..=3198).contains(&npc.tile.z)
        });
        let grip_at_window =
            grip.tile.level == 0 && grip.tile.x == 2777 && (3197..=3198).contains(&grip.tile.z);
        if doorway_blocked
            || grip_at_window
            || grip.in_combat
            || tick <= last_action_tick.saturating_add(10)
        {
            return;
        }
        if let Some(cupboard) = cupboard {
            let result = ix.interact(
                api::interact::OpTarget::Loc(cupboard),
                api::interact::ActionSpec::Operation(1),
            );
            match result {
                api::interact::SendResult::Sent { .. } => {
                    eprintln!(
                        "hero partner tick={tick} Grip={:?} sent cupboard id={} op1",
                        grip.tile, cupboard.id
                    );
                    last_action_tick = tick;
                }
                api::interact::SendResult::Refused { reason, .. } => {
                    eprintln!(
                        "hero partner tick={tick} Grip={:?} cupboard refused: {reason:?}",
                        grip.tile
                    );
                }
            }
        }
    });
    let cell = Cell {
        quest: "hero",
        display,
        label: "v2-sweep-hero-partner".to_owned(),
        scenario: partner_scenario,
        start_settings: serde_json::Map::new(),
        mode: Mode::Clean,
        observe_start: None,
    };
    (cell, partner_tick)
}
