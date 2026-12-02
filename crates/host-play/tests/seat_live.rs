#![cfg(feature = "test-support")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api::interact::{self, Interactions};
use api::snapshot::{GameSnapshot, QuestListStatus, WorldTile};
use client::client::Client;
use host_play::{mint_live_entries, mint_live_names, run_with_template, Play, ProfileOptions};
use script::native::{ScriptStatus, StatusValue};
use serde_json::{json, Map, Value};
use vault::{Profile, ProfileSettings};

const TREE_TILE: WorldTile = WorldTile {
    x: 3190,
    z: 3245,
    level: 0,
};
const AXE: i32 = 1351;
static NEXT_UID: AtomicI32 = AtomicI32::new(274_279_104);

#[derive(Clone, Copy)]
enum FixtureTrigger {
    Maze,
}

#[derive(Default)]
struct Fixture {
    phase: u8,
    ready: bool,
    error: Option<String>,
    tutorial_reseed: Option<scenario::tutorial::PostRelogTutorial>,
    trigger: Option<FixtureTrigger>,
}

struct LiveCell {
    play: Play,
    account: String,
    fixture: Arc<Mutex<Fixture>>,
}

fn evidence_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("BOT_EVIDENCE_DIR").expect("BOT_EVIDENCE_DIR"))
}

fn cheat(client: &mut Client, command: &str) -> Result<(), String> {
    if interact::cheat(client, command).is_sent() {
        Ok(())
    } else {
        Err(format!("fixture cheat refused: {command}"))
    }
}

fn logout(client: &mut Client) -> Result<(), String> {
    let ifaces = Arc::clone(&client.ifaces);
    if interact::logout(client, &ifaces) {
        Ok(())
    } else {
        Err("fixture logout unavailable".into())
    }
}

fn chat_has(snapshot: &GameSnapshot, needle: &str) -> bool {
    snapshot
        .chat_lines()
        .iter()
        .any(|line| line.text.contains(needle))
        || snapshot
            .chat_modal_texts()
            .iter()
            .any(|line| line.contains(needle))
}

fn fixture_frame(client: &mut Client, hold: bool, shared: &Mutex<Fixture>) {
    let mut state = shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut snapshot = GameSnapshot::new();
    snapshot.rebuild(client);

    if state.ready {
        if let Some(FixtureTrigger::Maze) = state.trigger {
            if !hold
                && client.ingame
                && client.scene_state == 2
                && interact::cheat(client, "~maze").is_sent()
            {
                state.trigger = None;
            }
        }
        return;
    }

    // Match the existing local-289 script API fixture: complete the tutorial
    // through a real relog before equipping the axe and entering the tree site.
    if !client.ingame && state.phase == 3 {
        state.phase = 4;
        return;
    }
    if hold || state.ready {
        return;
    }

    let result = (|| -> Result<(), String> {
        match state.phase {
            0 if client.ingame && client.scene_state == 2 => {
                interact::mainland_hop(client);
                state.phase = 1;
            }
            1 => {
                cheat(client, "getvar tutorial")?;
                state.phase = 2;
            }
            2 if chat_has(&snapshot, "get tutorial: 1000") => {
                logout(client)?;
                state.phase = 3;
            }
            4 if client.ingame
                && client.scene_state == 2
                && snapshot
                    .side_tabs()
                    .iter()
                    .any(|tab| tab.index == 3 && tab.available) =>
            {
                let baseline = scenario::tutorial::chat_baseline(&snapshot);
                state.tutorial_reseed = Some(scenario::tutorial::PostRelogTutorial::new(baseline));
                cheat(client, "setvar tutorial 1000")?;
                cheat(client, "setstat woodcutting 1")?;
                cheat(client, "setstat attack 1")?;
                cheat(client, "setstat strength 1")?;
                cheat(client, "setstat defence 98")?;
                cheat(client, "setstat hitpoints 99")?;
                state.phase = 5;
            }
            5 => {
                cheat(client, "getvar tutorial")?;
                state.phase = 6;
            }
            6 => {
                let confirmed = match state.tutorial_reseed.as_ref() {
                    Some(reseed) => reseed.check(&snapshot)?,
                    None => false,
                };
                if confirmed {
                    cheat(client, "give bronze_axe 1")?;
                    state.phase = 7;
                }
            }
            7 if snapshot
                .inventory()
                .iter()
                .any(|item| item.def.id == AXE && item.count > 0) =>
            {
                if !matches!(
                    Interactions::new(&snapshot, client).wear(AXE),
                    api::interact::SendResult::Sent { .. }
                ) {
                    return Err("fixture bronze axe Wield refused".into());
                }
                state.phase = 8;
            }
            8 if snapshot
                .equipment()
                .iter()
                .any(|item| item.def.id == AXE && item.count == 1) =>
            {
                cheat(
                    client,
                    &interact::tele_args(TREE_TILE.level, TREE_TILE.x, TREE_TILE.z),
                )?;
                state.phase = 9;
            }
            9 => {
                let wielded = snapshot
                    .equipment()
                    .iter()
                    .any(|item| item.def.id == AXE && item.count == 1);
                let level_one = snapshot
                    .stats()
                    .iter()
                    .any(|stat| stat.name.eq_ignore_ascii_case("woodcutting") && stat.base == 1);
                let here = snapshot.tile() == Some((TREE_TILE.x, TREE_TILE.z, TREE_TILE.level));
                let cook_red = snapshot.quest_statuses().iter().any(|row| {
                    row.name == "Cook's Assistant" && row.status() == QuestListStatus::NotStarted
                });
                if client.ingame
                    && client.scene_state == 2
                    && wielded
                    && level_one
                    && here
                    && cook_red
                {
                    state.ready = true;
                }
            }
            _ => {}
        }
        Ok(())
    })();
    if let Err(error) = result {
        state.error = Some(error);
    }
}

fn start_fixture(random_events: bool) -> LiveCell {
    assert_eq!(
        std::env::var("LIVE").as_deref(),
        Ok("1"),
        "ignored live cells require LIVE=1"
    );
    let evidence = evidence_dir();
    std::fs::create_dir_all(&evidence).expect("create BOT_EVIDENCE_DIR");
    let home = PathBuf::from(std::env::var_os("HOME").expect("throwaway HOME"));
    assert!(
        home.starts_with(&evidence),
        "HOME must be under BOT_EVIDENCE_DIR"
    );

    let http_port = std::env::var("BOT_HTTP_PORT")
        .expect("BOT_HTTP_PORT")
        .parse()
        .expect("numeric BOT_HTTP_PORT");
    let options = ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(host_play::live_ports::game_port()),
        http_port: Some(http_port),
        cache_dir: Some(PathBuf::from(
            std::env::var_os("BOT_CACHE_DIR").expect("copied BOT_CACHE_DIR"),
        )),
        unpack_dir: Some(home.join(".274bot/unpack-289")),
        vault_path: Some(home.join("vault")),
        nav_pack: Some(PathBuf::from(
            std::env::var_os("WORLD_NAV_PACK").expect("WORLD_NAV_PACK"),
        )),
        engine_dir: Some(PathBuf::from(
            std::env::var_os("WORLD_ENGINE_DIR").expect("WORLD_ENGINE_DIR"),
        )),
        ..ProfileOptions::default()
    };
    let template = options
        .resolve_preset(None)
        .expect("local 289 profile")
        .prepare_template()
        .expect("cached client template");
    let names = mint_live_names(1);
    let entries = mint_live_entries(&names);
    let account = entries[0].0.clone();
    let fixture = Arc::new(Mutex::new(Fixture::default()));
    let frame_fixture = Arc::clone(&fixture);
    let frame_account = account.clone();
    let mut play = run_with_template(
        template,
        false,
        vec![],
        |_| (None, None),
        move |client, name, input| {
            if name == frame_account {
                fixture_frame(client, input.hold, &frame_fixture);
            }
        },
    )
    .expect("start public Play");
    play.try_spawn_slot(
        Profile {
            username: account.clone(),
            password: entries[0].1.clone().into(),
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            settings: ProfileSettings {
                random_events,
                ..ProfileSettings::default()
            },
        },
        None,
        None,
        None,
    )
    .expect("spawn fresh Engine A fixture account");
    let live = LiveCell {
        play,
        account,
        fixture,
    };
    // The fixture logs its bot out to complete the tutorial (phase 3). Post a
    // real one-shot Login once after that logout; an unlatched slot with
    // auto-login would also reconnect by itself.
    let mut login_posted = false;
    wait_until(&live, "fixture ready", Duration::from_secs(240), |live| {
        let state = live
            .fixture
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.phase >= 3 && !login_posted {
            login_posted = true;
            if let Some(arm) = live.play.arm(&live.account) {
                arm.arm_explicit_login();
            }
        }
        state.ready
    });
    live
}

fn wait_until(
    live: &LiveCell,
    label: &str,
    timeout: Duration,
    mut ready: impl FnMut(&LiveCell) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let state = live
            .fixture
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(
            state.error.is_none(),
            "{label}: fixture error={:?}, phase={}",
            state.error,
            state.phase
        );
        drop(state);
        if ready(live) {
            return;
        }
        let phase = live
            .fixture
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .phase;
        assert!(
            Instant::now() < deadline,
            "timeout waiting for {label}: account={}, phase={phase}, script={:?}, last_error={:?}, native={:?}, guardian={:?}, seat={:?}",
            live.account,
            live.play.script_state(&live.account),
            live.play.script_last_error(&live.account),
            live.play.script_native_status(&live.account),
            live.play
                .statuses()
                .into_iter()
                .find(|status| status.username == live.account)
                .map(|status| (status.random, status.tile_x, status.tile_z, status.tile_level)),
            live.play.script_seat_probe(&live.account)
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn status_field(status: &ScriptStatus, key: &str) -> i64 {
    status
        .fields
        .iter()
        .find_map(|field| match (&field.value, field.key == key) {
            (StatusValue::Integer(value), true) => Some(*value),
            _ => None,
        })
        .unwrap_or(0)
}

fn status_text(status: &ScriptStatus, key: &str) -> Option<String> {
    status
        .fields
        .iter()
        .find_map(|field| match (&field.value, field.key == key) {
            (StatusValue::Text(value), true) => Some(value.to_string()),
            _ => None,
        })
}

fn seat_json(probe: script::slot::SeatProbe) -> Value {
    json!({
        "held": probe.held,
        "dropped": probe.dropped,
        "late_controls": probe.late_controls,
        "live": probe.live,
        "results": probe.results,
        "reserved_releases": probe.reserved_releases,
        "mirror_revokes_consumed": probe.mirror_revokes_consumed,
    })
}

fn save_receipt(name: &str, receipt: &Value) {
    let path = evidence_dir().join(name);
    std::fs::write(&path, serde_json::to_vec_pretty(receipt).unwrap())
        .unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
    println!("seat-live-receipt={}\n{receipt}", path.display());
}

const GATHER_SETTINGS_JSON: &str = r#"{"skill":"Woodcutting","woodcuttingResources":["normal"],"location":"Custom","customTile":{"x":3190,"z":3245,"level":0},"disposition":"Power","radius":12}"#;

fn run_native_cell() {
    let live = start_fixture(false);
    let settings: Map<String, Value> =
        serde_json::from_str(GATHER_SETTINGS_JSON).expect("Gatherer settings");
    live.play
        .script_start(&live.account, script::CompiledId("Gatherer"), settings)
        .expect("start compiled Gatherer card");
    let mut yielded = 0;
    let mut phases = Vec::new();
    let mut active_seat = None;
    wait_until(
        &live,
        "compiled Gatherer seat action",
        Duration::from_secs(300),
        |live| {
            if let Some(status) = live.play.script_native_status(&live.account) {
                yielded = yielded.max(status_field(&status, "yielded"));
                if let Some(phase) = status_text(&status, "phase") {
                    if phases.last() != Some(&phase) {
                        phases.push(phase);
                    }
                }
                if yielded > 0 {
                    active_seat = live.play.script_seat_probe(&live.account);
                }
            }
            yielded > 0 && active_seat.is_some()
        },
    );
    let status = live
        .play
        .script_native_status(&live.account)
        .expect("compiled card status");
    let seat = active_seat.expect("compiled card gameplay seat");
    assert_eq!(status.card, script::CompiledId("Gatherer"));
    assert!(
        yielded > 0,
        "native card must produce a real gathering result"
    );
    assert!(
        seat.live > 0 || seat.results > 0,
        "compiled action must be visible in the seat"
    );
    assert!(
        seat.reserved_releases <= 1,
        "the first completed native walk must free its seat release slot before the return walk"
    );
    let before_stop = seat_json(seat);
    live.play.script_stop(&live.account);
    wait_until(
        &live,
        "compiled card Stop",
        Duration::from_secs(30),
        |live| live.play.script_state(&live.account) == script::RunState::Idle,
    );
    assert!(live.play.script_seat_probe(&live.account).is_none());
    save_receipt(
        "seat-live-native-card.json",
        &json!({
            "cell":"seat_live_native_card",
            "account":live.account,
            "host":format!("127.0.0.1:{}", host_play::live_ports::game_port()),
            "card":format!("{:?}", status.card),
            "phase":status_text(&status, "phase"),
            "phases":phases,
            "yielded":yielded,
            "seat_during_run":before_stop,
            "seat_after_stop":null,
        }),
    );
}

/// A compiled card installed while the Guardian's Maze hold stands must wait
/// for the release (`SlotScript::admit_waiting_compiled_owner`), not panic.
fn run_native_under_guardian_hold_cell() {
    let live = start_fixture(true);
    live.fixture
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .trigger = Some(FixtureTrigger::Maze);
    // The hold stands: the Guardian is the one hold reason and the Maze
    // event owns the slot.
    wait_until(
        &live,
        "Maze Guardian hold",
        Duration::from_secs(90),
        |live| {
            let status = live
                .play
                .statuses()
                .into_iter()
                .find(|status| status.username == live.account)
                .expect("slot status");
            status.random.kind == Some(api::random::RandomKind::Maze)
                && status.random.hold
                && live
                    .play
                    .arm(&live.account)
                    .map(|arm| arm.session_hold_reasons())
                    .unwrap_or_default()
                    == [api::lifecycle::HoldReason::Guardian]
        },
    );
    let settings: Map<String, Value> =
        serde_json::from_str(GATHER_SETTINGS_JSON).expect("Gatherer settings");
    live.play
        .script_start(&live.account, script::CompiledId("Gatherer"), settings)
        .expect("start compiled Gatherer card under the Guardian hold");
    let mut installed_seat = None;
    wait_until(
        &live,
        "compiled Gatherer installs",
        Duration::from_secs(60),
        |live| {
            installed_seat = live.play.script_seat_probe(&live.account);
            installed_seat.is_some()
        },
    );
    let install = installed_seat.expect("seat armed by the install");
    // Release, then the owner runs the card: the Gatherer yields a result.
    let mut yielded = 0;
    wait_until(
        &live,
        "compiled Gatherer runs after the Guardian hold releases",
        Duration::from_secs(420),
        |live| {
            assert_ne!(
                live.play.script_state(&live.account),
                script::RunState::Error,
                "the install under the hold must not fail the run: {:?}",
                live.play.script_last_error(&live.account)
            );
            if let Some(status) = live.play.script_native_status(&live.account) {
                yielded = yielded.max(status_field(&status, "yielded"));
            }
            yielded > 0
        },
    );
    let after = live.play.script_seat_probe(&live.account);
    live.play.script_stop(&live.account);
    wait_until(
        &live,
        "compiled card Stop",
        Duration::from_secs(30),
        |live| live.play.script_state(&live.account) == script::RunState::Idle,
    );
    assert!(live.play.script_seat_probe(&live.account).is_none());
    save_receipt(
        "seat-live-native-card-under-guardian-hold.json",
        &json!({
            "cell":"seat_live_native_card_started_under_guardian_hold",
            "account":live.account,
            "host":format!("127.0.0.1:{}", host_play::live_ports::game_port()),
            "held_at_install": install.held,
            "seat_at_install":seat_json(install),
            "yielded":yielded,
            "seat_after_release":after.map(seat_json),
        }),
    );
}

#[test]
#[ignore = "requires LIVE=1, a local 289 engine at WORLD_GAME_PORT (Engine A 127.0.0.1:44594 by default) and BOT_HTTP_PORT, which is required and has no default (Engine A 127.0.0.1:1080), disposable HOME/cache, and real R289 assets"]
fn seat_live_native_card() {
    run_native_cell();
}

#[test]
#[ignore = "requires LIVE=1, a local 289 engine at WORLD_GAME_PORT (Engine A 127.0.0.1:44594 by default) and BOT_HTTP_PORT, which is required and has no default (Engine A 127.0.0.1:1080), disposable HOME/cache, and real R289 assets"]
fn seat_live_native_card_started_under_guardian_hold() {
    run_native_under_guardian_hold_cell();
}
