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
    assert_eq!(std::env::var("LIVE").as_deref(), Ok("1"));
    true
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
    quest_id: &str,
    visited: &mut std::collections::HashSet<String>,
    out: &mut Vec<String>,
) {
    let Some(doc) = script::quester_v2::registry::bundled_quest(quest_id) else {
        return;
    };
    for prereq in &doc.prereqs {
        if visited.insert(prereq.clone()) {
            collect_prereq_cheats(prereq, visited, out);
            if let Some(pdoc) = script::quester_v2::registry::bundled_quest(prereq) {
                let val = pdoc.complete_bit.map_or(pdoc.complete, |bit| 1i32 << bit);
                out.push(format!("setvar {} {val}", pdoc.varp));
            }
        }
    }
}

fn doc_has_fight(doc: &script::quester_v2::schema::QuestDoc) -> bool {
    for seq in &doc.sequences {
        if seq
            .steps
            .iter()
            .any(|step| matches!(step, script::quester_v2::schema::QuestStep::Combat { .. }))
        {
            return true;
        }
    }
    false
}

fn build_sweep_cheats(doc: &script::quester_v2::schema::QuestDoc) -> Vec<String> {
    let mut cheats = Vec::new();
    let mut visited = std::collections::HashSet::new();
    collect_prereq_cheats(&doc.id, &mut visited, &mut cheats);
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
    for (skill, lvl) in levels {
        cheats.push(format!("setstat {skill} {lvl}"));
    }
    cheats
}

fn splice_post_relog_cheats(scenario: &mut scenario::Scenario, cheats: Vec<String>) {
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
                arm: scenario::Proof::Stat { id: 16, min: 0 },
                budget_ticks: 40,
            },
        },
    );
}

fn build_sweep_items(doc: &script::quester_v2::schema::QuestDoc) -> &'static [(&'static str, i32)] {
    let coins_override = std::env::var("QUESTER_V2_COINS")
        .ok()
        .and_then(|s| s.parse::<i32>().ok());
    let coins = coins_override
        .unwrap_or_else(|| i32::try_from(doc.extra_coins.max(500)).unwrap_or(i32::MAX));
    let mut items: Vec<(&'static str, i32)> = vec![("coins", coins)];
    if doc_has_fight(doc) {
        items.extend_from_slice(&[
            ("rune_scimitar", 1),
            ("rune_chainbody", 1),
            ("adamant_platelegs", 1),
            ("swordfish", 12),
        ]);
    }
    Box::leak(items.into_boxed_slice())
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
    let display_static = leak_str(&doc.display);
    let quest_static = leak_str(&doc.id);
    let mut scenario = scenario::quester_stage_with_watch(
        scenario::QuesterStageSpec {
            name: leak_str(&format!("qv2-sweep-{quest_id}")),
            quest_display: display_static,
            varp: leak_str(&doc.varp),
            value: 0,
            items: build_sweep_items(&doc),
            stand: WorldTile {
                x: 3222,
                z: 3218,
                level: 0,
            },
        },
        5400,
    );
    splice_pre_start_cheats(&mut scenario, build_sweep_cheats(&doc));
    if doc.min_qp > 0 {
        splice_post_relog_cheats(&mut scenario, vec![format!("setvar qp {}", doc.min_qp)]);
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
    let receipt = quester_live::run_family(
        Cell {
            quest: quest_static,
            display: display_static,
            label: format!("v2-sweep-{quest_id}"),
            scenario,
            start_settings: serde_json::from_value(json!({"quests": [quest_static]})).unwrap(),
            mode: Mode::Clean,
            observe_start: None,
        },
        start_fn,
        Box::new(move |snapshot, _status, _lifecycle| {
            if is_quest_complete(snapshot, display_static) {
                return Ok(Some(json!({"quest": quest_static, "complete": true})));
            }
            Ok(None)
        }),
    )
    .unwrap_or_else(|err| panic!("Quester v2 `{quest_id}` failed: {err}"));
    assert_eq!(receipt["family_receipt"]["complete"], json!(true));
}
