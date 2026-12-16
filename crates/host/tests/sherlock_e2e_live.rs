//! Real-content end-to-end Sherlock suite for five medium-to-hard R289 clue families.
#![cfg(all(feature = "live-harness", feature = "test-support"))]

#[path = "common/quester_live.rs"]
mod quester_live;

use api::interact::{Interactions, SendResult};
use api::snapshot::{GameSnapshot, WorldTile};
use quester_live::{Cell, Mode};
use scenario::{Proof, Step, StepKind, Wait};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

// 289 content/scripts/minigames/game_trail/configs/trail_medium.obj:379-393,573-588;
// content/scripts/areas/area_lumbridge/scripts/cook.rs2:3-5,33-40;
// content/scripts/minigames/game_trail/scripts/medium/trail_clue_medium.rs2:189-202.
const CHALLENGE_CLUE: i32 = 2843;
const CHALLENGE_SCROLL: i32 = 2844;
const CHALLENGE_ORIGIN: WorldTile = WorldTile {
    x: 3222,
    z: 3218,
    level: 0,
};

// 289 content/scripts/minigames/game_trail/configs/trail_hard.obj:236-254;
// content/scripts/general_use/scripts/spade.rs2:26-68;
// content/scripts/minigames/game_trail/scripts/hard/zamorak_wizard.rs2:1-101;
// observatory_professor.rs2:137-138,211-247; murphy.rs2:2-20; brother_kojo.rs2:2-15.
const COORD_WIZARD_CLUE: i32 = 2745;
const COORD_WIZARD_CASKET: i32 = 2746;
const COORD_ORIGIN: WorldTile = WorldTile {
    x: 2442,
    z: 3186,
    level: 0,
};
const SPADE: i32 = 952;
const SEXTANT: i32 = 2574;
const WATCH: i32 = 2575;
const CHART: i32 = 2576;
const RUNE_SCIMITAR: i32 = 1333;
const LOBSTER: i32 = 379;
const PRAYER_POT: i32 = 2434;
const LAW_RUNE: i32 = 563;
const AIR_RUNE: i32 = 556;
const WATER_RUNE: i32 = 555;

// 289 content/scripts/minigames/game_trail/configs/trail_hard.obj:557-571;
// content/scripts/minigames/game_trail/configs/trail.obj:780-794;
// content/scripts/areas/area_falador/scripts/goblin_village/general_bentnoze.rs2:4-22;
// content/scripts/minigames/game_trail/scripts/trail_puzzle.rs2:1-351.
const PUZZLE_CLUE: i32 = 2799;
const PUZZLE_BOX: i32 = 2800;
const PUZZLE_ORIGIN: WorldTile = WorldTile {
    x: 2956,
    z: 3490,
    level: 0,
};

// 289 content/scripts/minigames/game_trail/configs/trail_hard.obj:403-419;
// content/scripts/general_use/scripts/crates.rs2:17-24;
// content/maps/m49_51.jm2 (2 30 45: loc 355 = crate3, all.loc:1502-1507).
const MULTILEVEL_CLUE: i32 = 2785;
const MULTILEVEL_ORIGIN: WorldTile = WorldTile {
    x: 3165,
    z: 3295,
    level: 0,
};

// 289 content/scripts/minigames/game_trail/configs/trail_hard.obj:1596-1612;
// content/scripts/areas/area_port_sarim/scripts/monk_of_entrana.rs2:1-53;
// content/scripts/general_use/scripts/drawers.rs2:43-50.
const ENTRANA_CLUE: i32 = 3579;
const ENTRANA_ORIGIN: WorldTile = WorldTile {
    x: 3092,
    z: 3242,
    level: 0,
};
const BRONZE_SWORD: i32 = 1277;
const BRONZE_MED_HELM: i32 = 1139;
const IRON_DAGGER: i32 = 1203;
const LEATHER_BODY: i32 = 1129;

const TRAIL_COMPLETE_CHAT: &str = "Well done you've completed the Treasure Trail!";
const DEATH_CHAT: &str = "Oh dear, you are dead!";
const STEP_BUDGET: u32 = 200;

struct RunTracker {
    scenario: &'static str,
    clue_id: i32,
    start_tile: Option<(i32, i32, i32)>,
    start_tick: Option<u32>,
    inv_before: Vec<Value>,
    deaths: u32,
    death_seq: i32,
    steps: Vec<String>,
    board_layout: Vec<i32>,
}

impl RunTracker {
    fn new(scenario: &'static str, clue_id: i32) -> Self {
        Self {
            scenario,
            clue_id,
            start_tile: None,
            start_tick: None,
            inv_before: Vec::new(),
            deaths: 0,
            death_seq: 0,
            steps: Vec::new(),
            board_layout: Vec::new(),
        }
    }

    fn record_start(&mut self, snapshot: &GameSnapshot) {
        self.start_tile = snapshot.tile();
        self.start_tick = Some(snapshot.tick());
        self.inv_before = snapshot_inv_json(snapshot);
        self.death_seq = snapshot
            .chat_lines()
            .iter()
            .map(|line| line.sequence)
            .max()
            .unwrap_or(0);
    }

    fn observe_deaths(&mut self, snapshot: &GameSnapshot) {
        for line in snapshot.chat_lines() {
            if line.sequence > self.death_seq {
                self.death_seq = line.sequence;
                if line.type_ == 0 && line.username.is_none() && line.text == DEATH_CHAT {
                    self.deaths += 1;
                }
            }
        }
    }

    fn mark(&mut self, step: &str) {
        if !self.steps.iter().any(|seen| seen == step) {
            self.steps.push(step.to_owned());
        }
    }

    fn has(&self, step: &str) -> bool {
        self.steps.iter().any(|seen| seen == step)
    }

    fn receipt(&self, snapshot: &GameSnapshot, outcome: &str) -> Value {
        let elapsed = snapshot
            .tick()
            .saturating_sub(self.start_tick.unwrap_or(snapshot.tick()));
        json!({
            "scenario": self.scenario,
            "clue_id": self.clue_id,
            "outcome": outcome,
            "start_tile": tile_json(self.start_tile),
            "end_tile": tile_json(snapshot.tile()),
            "elapsed_ticks": elapsed,
            "deaths": self.deaths,
            "steps_observed": self.steps,
            "inv_before": self.inv_before,
            "inv_after": snapshot_inv_json(snapshot),
            "pass": true,
        })
    }
}

fn tile_json(tile: Option<(i32, i32, i32)>) -> Value {
    match tile {
        Some((x, z, level)) => json!({ "x": x, "z": z, "level": level }),
        None => Value::Null,
    }
}

fn snapshot_inv_json(snapshot: &GameSnapshot) -> Vec<Value> {
    snapshot
        .inventory()
        .iter()
        .filter(|item| item.count > 0)
        .map(|item| {
            json!({
                "id": item.def.id,
                "count": item.count,
                "name": item.def.name,
            })
        })
        .collect()
}

fn held(snapshot: &GameSnapshot, id: i32) -> i32 {
    snapshot.inv_count(id)
}

fn wearing(snapshot: &GameSnapshot, id: i32) -> bool {
    snapshot.equipment().iter().any(|item| item.def.id == id)
}

fn trail_item_outcome(snapshot: &GameSnapshot, seeded: i32) -> Option<&'static str> {
    snapshot.inventory().iter().find_map(|item| {
        if item.count <= 0 || item.def.id == seeded {
            return None;
        }
        match item.def.name.as_deref() {
            Some("Clue scroll") => Some("next_clue"),
            Some("Casket") => Some("casket"),
            _ => None,
        }
    })
}

fn trail_completion_chat(snapshot: &GameSnapshot) -> bool {
    snapshot
        .chat_lines()
        .iter()
        .any(|line| line.type_ == 0 && line.username.is_none() && line.text == TRAIL_COMPLETE_CHAT)
}

fn clue_outcome(
    snapshot: &GameSnapshot,
    seeded: i32,
    same_clue_modal: &str,
) -> Option<&'static str> {
    if !snapshot.ingame() || snapshot.scene_state() != 2 || !snapshot.inventory_ready() {
        return None;
    }
    if held(snapshot, seeded) != 0 {
        let redrawn = snapshot
            .chat_modal_texts()
            .iter()
            .any(|text| text.contains(same_clue_modal));
        return redrawn.then_some("next_clue");
    }
    trail_item_outcome(snapshot, seeded)
        .or_else(|| trail_completion_chat(snapshot).then_some("trail_completed"))
}

fn send_cheats(client: &mut client_adapter::Client, commands: &[&str]) -> bool {
    commands
        .iter()
        .all(|cmd| api::interact::cheat(client, cmd) == client_adapter::CheatSend::Sent)
}

fn reseed_after_relog(fixture: &mut scenario::Scenario) {
    let after = fixture
        .steps
        .iter()
        .position(|step| matches!(step.kind, StepKind::Relog))
        .expect("relog step missing")
        + 1;
    fixture.steps.insert(
        after,
        Step {
            name: "restore tutorial completion after fresh-account relog",
            kind: StepKind::Perform {
                send: Box::new(|client, _| {
                    send_cheats(client, &["setvar tutorial 1000", "getvar tutorial"])
                }),
            },
            wait: Wait {
                arm: Proof::FreshTutorial,
                budget_ticks: STEP_BUDGET,
            },
        },
    );
}

fn stat_step(name: &'static str, skill: &'static str, stat_id: i32, level: i32) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |client, _| {
                api::interact::cheat(client, &format!("setstat {skill} {level}")).is_sent()
            }),
        },
        wait: Wait {
            arm: Proof::Stat {
                id: stat_id,
                min: level,
            },
            budget_ticks: STEP_BUDGET,
        },
    }
}

fn wear_step(name: &'static str, id: i32) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |client, snapshot| {
                matches!(
                    Interactions::new(snapshot, client).wear(id),
                    SendResult::Sent { .. }
                )
            }),
        },
        wait: Wait {
            arm: Proof::EquipmentId { id },
            budget_ticks: STEP_BUDGET,
        },
    }
}

fn base_fixture(
    name: &'static str,
    seed_commands: &'static [&'static str],
    clue_id: i32,
    pre_stand_steps: Vec<Step>,
    origin: WorldTile,
    deadline_secs: u64,
) -> scenario::Scenario {
    let mut fixture = scenario::get("sherlock_talk").expect("sherlock_talk fixture missing");
    fixture.name = name;
    fixture.settings.deadline = Duration::from_secs(deadline_secs);
    reseed_after_relog(&mut fixture);
    let seed = fixture
        .steps
        .iter_mut()
        .find(|step| step.name == "seed the Sherlock talk pack")
        .expect("seed step missing");
    seed.kind = StepKind::Perform {
        send: Box::new(move |client, _| send_cheats(client, seed_commands)),
    };
    seed.wait.arm = Proof::ItemId {
        id: clue_id,
        count: 1,
    };
    let stand_idx = fixture
        .steps
        .iter()
        .position(|step| step.name == "teleport next to the first clue step")
        .expect("stand step missing");
    let pre_len = pre_stand_steps.len();
    for (offset, step) in pre_stand_steps.into_iter().enumerate() {
        fixture.steps.insert(stand_idx + offset, step);
    }
    let stand = &mut fixture.steps[stand_idx + pre_len];
    stand.kind = StepKind::Perform {
        send: Box::new(move |client, _| {
            api::interact::seed_at(client, origin.level, origin.x, origin.z);
            true
        }),
    };
    stand.wait.arm = Proof::Arrived {
        x: origin.x,
        z: origin.z,
        level: origin.level,
    };
    let watch = fixture.steps.last_mut().expect("watch step missing");
    watch.wait.arm = Proof::IngameScene2;
    watch.wait.budget_ticks = 3000;
    fixture.proof = Proof::IngameScene2;
    fixture
}

struct E2eSpec {
    name: &'static str,
    display: &'static str,
    clue_id: i32,
    fixture: scenario::Scenario,
    settings: Map<String, Value>,
}

fn write_receipt(scenario_name: &str, receipt: &Value) -> PathBuf {
    let root = PathBuf::from(
        std::env::var("LIVE_EVIDENCE_DIR").expect("LIVE_EVIDENCE_DIR required for E2E receipt"),
    );
    let dir = root.join(scenario_name);
    std::fs::create_dir_all(&dir).expect("create E2E receipt directory");
    let path = dir.join("sherlock-e2e-receipt.json");
    let body = serde_json::to_vec_pretty(receipt).expect("serialize E2E receipt");
    std::fs::write(&path, body).expect("write sherlock-e2e-receipt.json");
    path
}

fn make_start_observer(
    name: &'static str,
    clue_id: i32,
    tracker: Arc<Mutex<RunTracker>>,
    verify_start: impl Fn(&GameSnapshot) -> Result<(), String> + Send + 'static,
) -> quester_live::ObserveStart {
    Box::new(move |snapshot| {
        verify_start(snapshot)?;
        let mut state = tracker.lock().expect("tracker lock");
        state.record_start(snapshot);
        Ok(json!({
            "scenario": name,
            "clue_id": clue_id,
            "start_tile": tile_json(state.start_tile),
            "inv_before": state.inv_before,
        }))
    })
}

fn make_poll_observer(
    tracker: Arc<Mutex<RunTracker>>,
    saved: Arc<Mutex<Option<Value>>>,
    mut observe_step: impl FnMut(&GameSnapshot, &mut RunTracker) -> Option<&'static str>
        + Send
        + 'static,
) -> quester_live::ObserveFamily {
    Box::new(move |snapshot, _, _| {
        let mut state = tracker.lock().expect("tracker lock");
        state.observe_deaths(snapshot);
        if let Some(outcome) = observe_step(snapshot, &mut state) {
            let receipt = state.receipt(snapshot, outcome);
            *saved.lock().expect("receipt lock") = Some(receipt.clone());
            return Ok(Some(receipt));
        }
        Ok(None)
    })
}

fn run_e2e_scenario(
    spec: E2eSpec,
    verify_start: impl Fn(&GameSnapshot) -> Result<(), String> + Send + 'static,
    observe_step: impl FnMut(&GameSnapshot, &mut RunTracker) -> Option<&'static str> + Send + 'static,
) {
    assert!(std::env::var_os("QUESTER_TICK_MS").is_none());
    let tracker = Arc::new(Mutex::new(RunTracker::new(spec.name, spec.clue_id)));
    let saved = Arc::new(Mutex::new(None::<Value>));
    let start_settings = spec.settings.clone();
    let cell = Cell {
        quest: "sherlock-e2e",
        display: spec.display,
        label: spec.name.into(),
        scenario: spec.fixture,
        start_settings: spec.settings,
        mode: Mode::Clean,
        observe_start: Some(make_start_observer(
            spec.name,
            spec.clue_id,
            Arc::clone(&tracker),
            verify_start,
        )),
    };
    let starter: quester_live::StartFamily = Box::new(move |handle, account, _| {
        handle.start_compiled(
            account,
            script::CompiledId("Sherlock"),
            start_settings.clone(),
        )
    });
    let poller = make_poll_observer(tracker, Arc::clone(&saved), observe_step);
    quester_live::run_family(cell, starter, poller)
        .unwrap_or_else(|err| panic!("{} failed: {err}", spec.name));
    let receipt = saved
        .lock()
        .expect("receipt lock")
        .clone()
        .expect("E2E observer must produce a receipt before pass");
    let path = write_receipt(spec.name, &receipt);
    println!("SHERLOCK_E2E_RECEIPT {} {}", spec.name, path.display());
}

#[test]
#[ignore = "requires LIVE=1, Engine A paths, CPU rendering and isolated HOME"]
fn sherlock_e2e_challenge_talk() {
    let fixture = base_fixture(
        "sherlock_e2e_challenge_talk",
        &["~clearinv", "give trail_clue_medium_anagram002 1"],
        CHALLENGE_CLUE,
        Vec::new(),
        CHALLENGE_ORIGIN,
        600,
    );
    run_e2e_scenario(
        E2eSpec {
            name: "sherlock_e2e_challenge_talk",
            display: "Sherlock E2E challenge talk",
            clue_id: CHALLENGE_CLUE,
            fixture,
            settings: Map::new(),
        },
        |snap| {
            if snap.tile() != Some((CHALLENGE_ORIGIN.x, CHALLENGE_ORIGIN.z, 0))
                || held(snap, CHALLENGE_CLUE) != 1
                || held(snap, CHALLENGE_SCROLL) != 0
            {
                return Err("Start requires only clue 2843 outside Lumbridge Castle".into());
            }
            Ok(())
        },
        |snap, state| {
            if held(snap, CHALLENGE_SCROLL) > 0 {
                state.mark("challenge_scroll_received");
            }
            if snap.count_dialog_open() {
                state.mark("count_dialog_opened");
            }
            if state.has("challenge_scroll_received") && held(snap, CHALLENGE_SCROLL) == 0 {
                state.mark("challenge_scroll_consumed");
            }
            if !state.has("challenge_scroll_consumed") {
                return None;
            }
            let outcome = clue_outcome(snap, CHALLENGE_CLUE, "another clue scroll!")?;
            state.mark("clue_advanced");
            Some(outcome)
        },
    );
}

#[test]
#[ignore = "requires LIVE=1, Engine A paths, CPU rendering and isolated HOME"]
fn sherlock_e2e_coordinate_wizard_combat() {
    // Sherlock explicitly declares bank loadout provisioning out of scope
    // (crates/script/src/clue/sherlock.rs:55-56); acquire.rs instead acquires
    // the coordinate trio live from Observatory Professor, Murphy, and Kojo.
    let pre_stand = vec![
        stat_step("set attack 50", "attack", 0, 50),
        stat_step("set strength 50", "strength", 2, 50),
        stat_step("set defence 50", "defence", 1, 50),
        stat_step("set hitpoints 50", "hitpoints", 3, 50),
        stat_step("set prayer 43", "prayer", 5, 43),
        stat_step("set magic 37", "magic", 6, 37),
        wear_step("wield rune scimitar", RUNE_SCIMITAR),
    ];
    let mut fixture = base_fixture(
        "sherlock_e2e_coordinate_wizard_combat",
        &[
            "~clearinv",
            "give trail_clue_hard_sextant012 1",
            "give spade 1",
            "give rune_scimitar 1",
            "give lobster 10",
            "give 4doseprayerrestore 1",
            "give lawrune 2",
            "give airrune 6",
            "give waterrune 2",
        ],
        COORD_WIZARD_CLUE,
        pre_stand,
        COORD_ORIGIN,
        1200,
    );
    fixture.settings.nav.allow_danger_zones = true;
    let mut settings = Map::new();
    settings.insert("allow_wilderness".into(), json!(true));
    settings.insert("allow_teleports".into(), json!(true));
    settings.insert("allow_danger_zones".into(), json!(true));
    run_e2e_scenario(
        E2eSpec {
            name: "sherlock_e2e_coordinate_wizard_combat",
            display: "Sherlock E2E coordinate wizard combat",
            clue_id: COORD_WIZARD_CLUE,
            fixture,
            settings,
        },
        |snap| {
            let ready = snap.tile() == Some((COORD_ORIGIN.x, COORD_ORIGIN.z, 0))
                && held(snap, COORD_WIZARD_CLUE) == 1
                && held(snap, SPADE) == 1
                && held(snap, SEXTANT) == 0
                && held(snap, WATCH) == 0
                && held(snap, CHART) == 0
                && held(snap, LOBSTER) == 10
                && held(snap, PRAYER_POT) == 1
                && held(snap, LAW_RUNE) == 2
                && held(snap, AIR_RUNE) == 6
                && held(snap, WATER_RUNE) == 2
                && wearing(snap, RUNE_SCIMITAR);
            if !ready {
                return Err(
                    "Start requires clue 2745, combat kit, spade, and zero trio tools".into(),
                );
            }
            Ok(())
        },
        |snap, state| {
            if held(snap, SEXTANT) > 0 {
                state.mark("trio_sextant_acquired");
            }
            if held(snap, WATCH) > 0 {
                state.mark("trio_watch_acquired");
            }
            if held(snap, CHART) > 0 {
                state.mark("trio_chart_acquired");
            }
            let wizard_present = snap.npcs().iter().any(|npc| {
                npc.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case("Zamorak Wizard"))
            });
            if wizard_present {
                state.mark("wizard_spawned");
            } else if state.has("wizard_spawned") {
                state.mark("wizard_defeated");
            }
            if held(snap, COORD_WIZARD_CASKET) > 0 {
                state.mark("casket_obtained");
            }
            let trio_ready = state.has("trio_sextant_acquired")
                && state.has("trio_watch_acquired")
                && state.has("trio_chart_acquired");
            if !trio_ready || !state.has("wizard_spawned") || held(snap, COORD_WIZARD_CASKET) > 0 {
                return None;
            }
            let outcome = clue_outcome(snap, COORD_WIZARD_CLUE, "another clue scroll!")?;
            if outcome == "casket" {
                return None;
            }
            state.mark("casket_opened_and_advanced");
            Some(outcome)
        },
    );
}

#[test]
#[ignore = "requires LIVE=1, Engine A paths, CPU rendering and isolated HOME"]
fn sherlock_e2e_slider_puzzle() {
    let fixture = base_fixture(
        "sherlock_e2e_slider_puzzle",
        &["~clearinv", "give trail_clue_hard_riddle017 1"],
        PUZZLE_CLUE,
        vec![stat_step(
            "set defence 15 for goblin village",
            "defence",
            1,
            15,
        )],
        PUZZLE_ORIGIN,
        900,
    );
    run_e2e_scenario(
        E2eSpec {
            name: "sherlock_e2e_slider_puzzle",
            display: "Sherlock E2E slider puzzle",
            clue_id: PUZZLE_CLUE,
            fixture,
            settings: Map::new(),
        },
        |snap| {
            if snap.tile() != Some((PUZZLE_ORIGIN.x, PUZZLE_ORIGIN.z, 0))
                || held(snap, PUZZLE_CLUE) != 1
                || held(snap, PUZZLE_BOX) != 0
            {
                return Err("Start requires only clue 2799 south of Goblin Village".into());
            }
            Ok(())
        },
        |snap, state| {
            if held(snap, PUZZLE_BOX) > 0 {
                state.mark("puzzle_box_received");
            }
            let board = snap.puzzle_board();
            if board.component_id >= 0 && board.size == 25 && !board.items.is_empty() {
                state.mark("puzzle_board_opened");
                let layout: Vec<i32> = board.items.iter().map(|item| item.def.id).collect();
                if state.board_layout.is_empty() {
                    state.board_layout = layout;
                } else if state.board_layout != layout {
                    state.mark("puzzle_moves_observed");
                    state.board_layout = layout;
                }
            }
            if state.has("puzzle_box_received") && held(snap, PUZZLE_BOX) == 0 {
                state.mark("puzzle_box_handed_in");
            }
            if !state.has("puzzle_board_opened") || !state.has("puzzle_box_handed_in") {
                return None;
            }
            let outcome = clue_outcome(snap, PUZZLE_CLUE, "another clue scroll!")?;
            state.mark("clue_advanced");
            Some(outcome)
        },
    );
}

#[test]
#[ignore = "requires LIVE=1, Engine A paths, CPU rendering and isolated HOME"]
fn sherlock_e2e_multilevel_or_key_search() {
    let fixture = base_fixture(
        "sherlock_e2e_multilevel_or_key_search",
        &["~clearinv", "give trail_clue_hard_riddle008 1"],
        MULTILEVEL_CLUE,
        vec![stat_step(
            "set defence 8 above spider hunt",
            "defence",
            1,
            8,
        )],
        MULTILEVEL_ORIGIN,
        600,
    );
    run_e2e_scenario(
        E2eSpec {
            name: "sherlock_e2e_multilevel_or_key_search",
            display: "Sherlock E2E multilevel windmill search",
            clue_id: MULTILEVEL_CLUE,
            fixture,
            settings: Map::new(),
        },
        |snap| {
            if snap.tile() != Some((MULTILEVEL_ORIGIN.x, MULTILEVEL_ORIGIN.z, 0))
                || held(snap, MULTILEVEL_CLUE) != 1
            {
                return Err("Start requires clue 2785 outside Lumbridge Windmill".into());
            }
            Ok(())
        },
        |snap, state| {
            if let Some((_, _, level)) = snap.tile() {
                if level == 1 {
                    state.mark("climbed_to_plane_1");
                } else if level == 2 {
                    state.mark("climbed_to_plane_2");
                }
            }
            if !state.has("climbed_to_plane_1") || !state.has("climbed_to_plane_2") {
                return None;
            }
            let outcome = clue_outcome(snap, MULTILEVEL_CLUE, "another clue scroll!")?;
            state.mark("searched_crate_plane_2");
            Some(outcome)
        },
    );
}

#[test]
#[ignore = "requires LIVE=1, Engine A paths, CPU rendering and isolated HOME"]
fn sherlock_e2e_entrana_dirty_gear() {
    let pre_stand = vec![
        wear_step("wield bronze sword", BRONZE_SWORD),
        wear_step("wear bronze med helm", BRONZE_MED_HELM),
    ];
    let fixture = base_fixture(
        "sherlock_e2e_entrana_dirty_gear",
        &[
            "~clearinv",
            "give trail_clue_hard_riddle027 1",
            "give bronze_sword 1",
            "give bronze_med_helm 1",
            "give iron_dagger 1",
            "give leather_armour 1",
            "give spade 1",
        ],
        ENTRANA_CLUE,
        pre_stand,
        ENTRANA_ORIGIN,
        900,
    );
    run_e2e_scenario(
        E2eSpec {
            name: "sherlock_e2e_entrana_dirty_gear",
            display: "Sherlock E2E Entrana dirty gear",
            clue_id: ENTRANA_CLUE,
            fixture,
            settings: Map::new(),
        },
        |snap| {
            let ready = snap.tile() == Some((ENTRANA_ORIGIN.x, ENTRANA_ORIGIN.z, 0))
                && held(snap, ENTRANA_CLUE) == 1
                && wearing(snap, BRONZE_SWORD)
                && wearing(snap, BRONZE_MED_HELM)
                && held(snap, IRON_DAGGER) == 1
                && held(snap, LEATHER_BODY) == 1
                && held(snap, SPADE) == 1;
            if !ready {
                return Err(
                    "Start requires worn sword/helm plus carried dagger/body/clue/spade".into(),
                );
            }
            Ok(())
        },
        |snap, state| {
            if snap.equipment_posted()
                && !wearing(snap, BRONZE_SWORD)
                && !wearing(snap, BRONZE_MED_HELM)
            {
                state.mark("worn_gear_unequipped");
            }
            let banned_cleared = [BRONZE_SWORD, BRONZE_MED_HELM, IRON_DAGGER, LEATHER_BODY]
                .iter()
                .all(|&id| held(snap, id) == 0);
            if state.has("worn_gear_unequipped") && banned_cleared && held(snap, ENTRANA_CLUE) == 1
            {
                state.mark("prohibited_gear_banked");
            }
            if snap.tile().is_some_and(|(x, z, level)| {
                (2802..=2878).contains(&x) && (3329..=3393).contains(&z) && (0..=1).contains(&level)
            }) {
                state.mark("sailed_to_entrana");
            }
            if !state.has("prohibited_gear_banked") || !state.has("sailed_to_entrana") {
                return None;
            }
            let outcome = clue_outcome(snap, ENTRANA_CLUE, "another clue scroll!")?;
            state.mark("entrana_drawers_searched");
            Some(outcome)
        },
    );
}
