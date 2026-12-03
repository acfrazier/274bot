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
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(receipt).expect("serialize seat receipt"),
    )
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

/// A Luau Gather session. The seat admits it as a live session, the row the
/// world switch must not carry across the session fence. Both generations of
/// the cell run this source, so the fresh one repeats the same request.
#[cfg(feature = "luau")]
const WORLD_SWITCH_GATHER_SOURCE: &str = r#"
local started = false
return {
    tick = function(api)
        if started then return end
        started = true
        api.log("__LABEL__-start", api.status.tick())
        local outcome = api.gather.run({
            skill = "Woodcutting",
            woodcuttingResources = { "normal" },
            location = "Custom",
            customTile = { x = __X__, z = __Z__, level = __LEVEL__ },
            disposition = "Power",
            radius = 12,
        })
        api.log("__LABEL__-outcome", outcome.kind, tostring(outcome.reason))
    end,
}
"#;

#[cfg(feature = "luau")]
fn world_switch_gather_source(label: &str) -> String {
    WORLD_SWITCH_GATHER_SOURCE
        .replace("__LABEL__", label)
        .replace("__X__", &TREE_TILE.x.to_string())
        .replace("__Z__", &TREE_TILE.z.to_string())
        .replace("__LEVEL__", &TREE_TILE.level.to_string())
}

#[cfg(feature = "luau")]
fn take_logs(live: &LiveCell, logs: &mut Vec<String>) {
    logs.extend(live.play.script_take_pending_logs(&live.account));
}

/// Every `label<TAB>field...` line the script logged, as its fields.
#[cfg(feature = "luau")]
fn log_rows(logs: &[String], label: &str) -> Vec<Vec<String>> {
    let prefix = format!("{label}\t");
    logs.iter()
        .filter_map(|line| line.strip_prefix(&prefix))
        .map(|fields| fields.split('\t').map(str::to_owned).collect())
        .collect()
}

#[cfg(feature = "luau")]
fn seat_probe(live: &LiveCell) -> script::slot::SeatProbe {
    live.play
        .script_seat_probe(&live.account)
        .expect("real slot-owned gameplay seat")
}

/// The public Gather page the slot publishes for its running session.
#[cfg(feature = "luau")]
fn gather_page(live: &LiveCell) -> Value {
    live.play.script_api_live_probe(&live.account)["gather"].clone()
}

/// A deliberate world switch with an admitted Gather session in the seat. The
/// seat's non-kept session reset must not carry the live session, a completed
/// result or a reserved release across the new session fence, and a fresh
/// script generation must then run the same Gather request to a real yield.
#[cfg(feature = "luau")]
fn run_world_switch_restart_cell() {
    let live = start_fixture(false);
    live.play
        .script_start_luau(&live.account, world_switch_gather_source("seat-g1"), None)
        .expect("start first Luau Gather generation");
    let mut first_logs = Vec::new();
    wait_until(
        &live,
        "pre-switch admitted Gather session",
        Duration::from_secs(120),
        |live| {
            take_logs(live, &mut first_logs);
            gather_page(live)["phase"] == "running"
                && live
                    .play
                    .script_seat_probe(&live.account)
                    .is_some_and(|seat| seat.live > 0)
        },
    );
    let before = seat_probe(&live);
    let before_page = gather_page(&live);
    let first_generation = live
        .play
        .script_runtime_generation(&live.account)
        .expect("active first Luau generation");
    let arm = live.play.arm(&live.account).expect("real owner arm");
    let first_session = arm.session_key().expect("first real session");

    // Local Engine A has one fixed endpoint. SwitchWorld(1) exercises the
    // deliberate owner turnover and the seat's non-kept session reset.
    arm.switch_world(1);
    live.play.wake(&live.account);
    wait_until(
        &live,
        "world-switch turnover",
        Duration::from_secs(90),
        |live| {
            arm.session_key()
                .is_some_and(|session| session != first_session)
                && live.play.statuses().into_iter().any(|status| {
                    status.username == live.account
                        && status.connected
                        && status.ingame
                        && status.scene_state == 2
                })
        },
    );
    let second_session = arm.session_key().expect("replacement session");
    let reset = seat_probe(&live);
    assert_eq!(
        reset.live, 0,
        "old Session survived deliberate world turnover"
    );
    assert_eq!(reset.results, 0, "old result survived non-kept reset");
    assert_eq!(
        reset.reserved_releases, 0,
        "old release crossed the session fence"
    );
    assert!(
        gather_page(&live).is_null(),
        "the old Gather page survived deliberate world turnover"
    );

    live.play.script_stop(&live.account);
    wait_until(
        &live,
        "first generation stopped",
        Duration::from_secs(30),
        |live| live.play.script_state(&live.account) == script::RunState::Idle,
    );
    assert!(live.play.script_seat_probe(&live.account).is_none());
    // Idle is the product's signal that the first VM retired: its staged
    // lines can still arrive on a later read, always before the fresh
    // generation's, which log under their own label.
    take_logs(&live, &mut first_logs);

    live.play
        .script_start_luau(&live.account, world_switch_gather_source("seat-g2"), None)
        .expect("start second Luau Gather generation");
    let second_generation = live
        .play
        .script_runtime_generation(&live.account)
        .expect("fresh Luau generation");
    assert_ne!(first_generation, second_generation);
    let mut second_page = Value::Null;
    wait_until(
        &live,
        "post-switch fresh Gather yield",
        Duration::from_secs(420),
        |live| {
            assert_ne!(
                live.play.script_state(&live.account),
                script::RunState::Error,
                "the fresh generation must not fail: {:?}",
                live.play.script_last_error(&live.account)
            );
            let page = gather_page(live);
            let yielded = page["status"]["yielded"].as_i64().unwrap_or(0);
            if page["phase"] == "running" && yielded >= 1 {
                second_page = page;
                return true;
            }
            false
        },
    );
    let fresh = seat_probe(&live);
    assert!(
        fresh.live > 0,
        "the fresh generation's session is live in the seat"
    );
    let mut second_logs = Vec::new();
    take_logs(&live, &mut second_logs);
    let old_lines: Vec<String> = first_logs.iter().chain(&second_logs).cloned().collect();
    let first_outcome = log_rows(&old_lines, "seat-g1-outcome");
    assert_eq!(
        first_outcome,
        [["aborted", "reset"]],
        "the switched-out session settles as an aborted reset, never as a result: logs={old_lines:?}"
    );
    assert!(
        log_rows(&second_logs, "seat-g2-start").len() == 1
            && log_rows(&second_logs, "seat-g2-outcome").is_empty(),
        "the fresh generation started once and its request is still running: logs={second_logs:?}"
    );
    live.play.script_stop(&live.account);
    wait_until(
        &live,
        "second generation stopped",
        Duration::from_secs(30),
        |live| live.play.script_state(&live.account) == script::RunState::Idle,
    );
    assert!(live.play.script_seat_probe(&live.account).is_none());
    save_receipt(
        "seat-live-world-switch-restart.json",
        &json!({
            "cell":"seat_live_world_switch_restart",
            "account":live.account,
            "host":format!("127.0.0.1:{}", host_play::live_ports::game_port()),
            "sessions":[format!("{first_session:?}"),format!("{second_session:?}")],
            "generations":[first_generation, second_generation],
            "seat_before_world_switch":seat_json(before),
            "gather_before_world_switch":before_page,
            "seat_after_nonkept_reset":seat_json(reset),
            "first_generation_outcome":first_outcome,
            "fresh_gather":second_page,
            "fresh_seat":seat_json(fresh),
            "seat_after_second_stop":null,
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

#[cfg(feature = "luau")]
#[test]
#[ignore = "requires LIVE=1, a local 289 engine at WORLD_GAME_PORT (Engine A 127.0.0.1:44594 by default) and BOT_HTTP_PORT, which is required and has no default (Engine A 127.0.0.1:1080), disposable HOME/cache, and real R289 assets"]
fn seat_live_world_switch_restart() {
    run_world_switch_restart_cell();
}
