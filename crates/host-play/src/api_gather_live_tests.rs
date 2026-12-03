#![cfg(all(feature = "memory-profile", feature = "luau", feature = "test-support"))]

use super::*;
use api::snapshot::WorldTile;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vault::{Profile, ProfileSettings};

/// A gameplay row and the Gather start share the first tick's batch. The
/// session owns the foreground when that batch applies, so the seat must
/// reject the gameplay row and still deliver the non-gameplay start beside
/// it. The script then waits for the Gather terminal and logs it.
fn luau_gather_source(tile: WorldTile) -> String {
    format!(
        r#"
local started = false
return {{
    tick = function(api)
        if started then return end
        started = true
        api.interact.heldByName("Logs", "Drop")
        local outcome = api.gather.run({{
            skill = "Woodcutting",
            woodcuttingResources = {{ "normal" }},
            disposition = "Power",
            location = "Custom",
            customTile = {{ x = {}, z = {}, level = {} }},
        }})
        local value = outcome.value or {{}}
        local failure = value.failure or {{}}
        local counts = value.counts or {{}}
        api.log("gather-terminal", outcome.kind, tostring(value["end"]), tostring(value.token),
            tostring(failure.code), tostring(counts.yielded), tostring(counts.dropped))
    end,
}}
"#,
        tile.x, tile.z, tile.level
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeedPhase {
    WaitIngame,
    SkipTutorial,
    QueryTutorial,
    WaitTutorial,
    Logout,
    WaitRelog,
    ReseedTutorial,
    WaitReseedConfirm,
    SeedWoodcutting,
    SeedAttack,
    SeedDefence,
    SeedAxe,
    SeedHitpoints,
    SeedTeleport,
    WaitSeed,
    Ready,
}

struct LiveSetup {
    phase: SeedPhase,
    error: Option<String>,
    disconnect_requested: bool,
    disconnected: bool,
    reconnected: bool,
    tutorial_reseed: Option<scenario::tutorial::PostRelogTutorial>,
}

impl Default for LiveSetup {
    fn default() -> Self {
        Self {
            phase: SeedPhase::WaitIngame,
            error: None,
            disconnect_requested: false,
            disconnected: false,
            reconnected: false,
            tutorial_reseed: None,
        }
    }
}

struct ThrowawayHome {
    path: PathBuf,
    previous: Option<std::ffi::OsString>,
}

impl ThrowawayHome {
    fn enter(label: &str, evidence_dir: &Path) -> Self {
        let previous = std::env::var_os("HOME");
        let path = evidence_dir.join(format!(
            "274bot-api-gather-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |value| value.as_nanos())
        ));
        std::fs::create_dir_all(&path).expect("create throwaway HOME");
        std::env::set_var("HOME", &path);
        Self { path, previous }
    }
}

impl Drop for ThrowawayHome {
    fn drop(&mut self) {
        if let Some(previous) = &self.previous {
            std::env::set_var("HOME", previous);
        } else {
            std::env::remove_var("HOME");
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn live_options(home: &Path) -> Option<ProfileOptions> {
    if !api::test_support::game_data_available() {
        return None;
    }
    let port = std::env::var("BOT_GAME_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(45594);
    let http_port = std::env::var("BOT_HTTP_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2080);
    let nav_pack = api::test_support::local_asset_path(
        "GATHERER_NAV_PACK",
        "",
        "local R289 navigation pack for Gather API live proof",
    )?;
    let engine_dir = api::test_support::local_asset_path(
        "GATHERER_ENGINE_DIR",
        "",
        "local R289 engine content for Gather API live proof",
    )?;
    let cache_dir = api::test_support::local_asset_path(
        "BOT_CACHE_DIR",
        "",
        "copied local R289 cache snapshot for Gather API live proof",
    )?;
    assert!(
        nav_pack.is_absolute() && nav_pack.is_file(),
        "GATHERER_NAV_PACK must be an absolute file path: {}",
        nav_pack.display()
    );
    assert!(
        engine_dir.is_absolute() && engine_dir.is_dir(),
        "GATHERER_ENGINE_DIR must be an absolute directory path: {}",
        engine_dir.display()
    );
    assert!(
        cache_dir.is_absolute() && cache_dir.is_dir(),
        "BOT_CACHE_DIR must be an absolute directory path: {}",
        cache_dir.display()
    );
    Some(ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(port),
        http_port: Some(http_port),
        #[cfg(feature = "test-support")]
        vault_path: Some(home.join("vault")),
        cache_dir: Some(cache_dir),
        unpack_dir: Some(home.join("unpack")),
        nav_pack: Some(nav_pack),
        engine_dir: Some(engine_dir),
        ..ProfileOptions::default()
    })
}

fn tile_from_env() -> WorldTile {
    let value = std::env::var("GATHERER_WC_TILE")
        .expect("Gather API live proof requires GATHERER_WC_TILE=x,z,level");
    let mut parts = value.split(',');
    let parse = |part: Option<&str>| {
        part.and_then(|part| part.parse::<i32>().ok())
            .expect("GATHERER_WC_TILE must be x,z,level")
    };
    let tile = WorldTile {
        x: parse(parts.next()),
        z: parse(parts.next()),
        level: parse(parts.next()),
    };
    assert!(
        parts.next().is_none(),
        "GATHERER_WC_TILE must have exactly three values"
    );
    tile
}

fn send_cheat(client: &mut client::client::Client, command: &str) -> Result<(), String> {
    if api::interact::cheat(client, command).is_sent() {
        Ok(())
    } else {
        Err(format!("fixture command refused: {command}"))
    }
}

fn live_frame(
    client: &mut client::client::Client,
    username: &str,
    account: &str,
    tile: WorldTile,
    shared: &Arc<Mutex<LiveSetup>>,
    arm: &Arc<SlotArm>,
) {
    if username != account {
        return;
    }
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if state.disconnect_requested && !state.disconnected {
        client.lost_con();
        state.disconnected = true;
        return;
    }
    if state.disconnected && client.ingame && client.scene_state == 2 {
        state.reconnected = true;
    }
    if state.phase == SeedPhase::Ready || state.error.is_some() {
        return;
    }
    let mut snapshot = api::snapshot::GameSnapshot::new();
    snapshot.rebuild(client);
    let result = (|| -> Result<(), String> {
        match state.phase {
            SeedPhase::WaitIngame => {
                if snapshot.ingame() && snapshot.scene_state() == 2 {
                    state.phase = SeedPhase::SkipTutorial;
                }
                Ok(())
            }
            SeedPhase::SkipTutorial => {
                send_cheat(client, scenario::tutorial::TUTORIAL_SETVAR)?;
                state.phase = SeedPhase::QueryTutorial;
                Ok(())
            }
            SeedPhase::QueryTutorial => {
                send_cheat(client, scenario::tutorial::TUTORIAL_GETVAR)?;
                state.phase = SeedPhase::WaitTutorial;
                Ok(())
            }
            SeedPhase::WaitTutorial => {
                // Pre-relog proof (island exit); the durable post-relog proof
                // below uses a fresh same-session baseline.
                if scenario::tutorial::tutorial_confirmed(&snapshot, 0) {
                    state.phase = SeedPhase::Logout;
                }
                Ok(())
            }
            SeedPhase::Logout => {
                let ifaces = Arc::clone(&client.ifaces);
                if api::interact::logout(client, &ifaces) {
                    state.phase = SeedPhase::WaitRelog;
                    // The fixture's own logout consumed the login. Post a real
                    // one-shot Login before waiting for the new session; an unlatched
                    // slot with auto-login would also reconnect by itself.
                    arm.arm_explicit_login();
                    Ok(())
                } else {
                    Err("logout interface unavailable during Gather API setup".into())
                }
            }
            SeedPhase::WaitRelog => {
                if snapshot.ingame()
                    && snapshot.scene_state() == 2
                    && snapshot
                        .side_tabs()
                        .iter()
                        .any(|tab| tab.index == 3 && tab.available)
                {
                    state.phase = SeedPhase::ReseedTutorial;
                }
                Ok(())
            }
            SeedPhase::ReseedTutorial => {
                // Post-relog reseed after the kit-close queue has run.
                let baseline = scenario::tutorial::chat_baseline(&snapshot);
                send_cheat(client, scenario::tutorial::TUTORIAL_SETVAR)?;
                send_cheat(client, scenario::tutorial::TUTORIAL_GETVAR)?;
                state.tutorial_reseed = Some(scenario::tutorial::PostRelogTutorial::new(baseline));
                state.phase = SeedPhase::WaitReseedConfirm;
                Ok(())
            }
            SeedPhase::WaitReseedConfirm => {
                let reseed = state
                    .tutorial_reseed
                    .as_ref()
                    .expect("tutorial reseed armed");
                match reseed.check(&snapshot) {
                    Ok(true) => {
                        println!("{}", scenario::tutorial::confirmation_log());
                        state.phase = SeedPhase::SeedWoodcutting;
                    }
                    Ok(false) => {}
                    Err(error) => return Err(error),
                }
                Ok(())
            }
            SeedPhase::SeedWoodcutting => {
                send_cheat(client, "setstat woodcutting 1")?;
                state.phase = SeedPhase::SeedAttack;
                Ok(())
            }
            SeedPhase::SeedAttack => {
                send_cheat(client, "setstat attack 5")?;
                state.phase = SeedPhase::SeedDefence;
                Ok(())
            }
            SeedPhase::SeedDefence => {
                send_cheat(client, "setstat defence 99")?;
                state.phase = SeedPhase::SeedAxe;
                Ok(())
            }
            SeedPhase::SeedAxe => {
                send_cheat(client, "give bronze_axe 1")?;
                state.phase = SeedPhase::SeedHitpoints;
                Ok(())
            }
            SeedPhase::SeedHitpoints => {
                send_cheat(client, "setstat hitpoints 99")?;
                state.phase = SeedPhase::SeedTeleport;
                Ok(())
            }
            SeedPhase::SeedTeleport => {
                send_cheat(
                    client,
                    &api::interact::tele_args(tile.level, tile.x, tile.z),
                )?;
                state.phase = SeedPhase::WaitSeed;
                Ok(())
            }
            SeedPhase::WaitSeed => {
                let on_tile = snapshot.tile().is_some_and(|(x, z, level)| {
                    level == tile.level && x.abs_diff(tile.x) <= 6 && z.abs_diff(tile.z) <= 6
                });
                let has_axe = snapshot
                    .inventory()
                    .iter()
                    .any(|item| item.def.id == 1351 && item.count > 0);
                let has_skill = snapshot
                    .stats()
                    .iter()
                    .any(|stat| stat.name.eq_ignore_ascii_case("woodcutting") && stat.base >= 1);
                if snapshot.ingame()
                    && snapshot.scene_state() == 2
                    && on_tile
                    && has_axe
                    && has_skill
                {
                    state.phase = SeedPhase::Ready;
                }
                Ok(())
            }
            SeedPhase::Ready => Ok(()),
        }
    })();
    if let Err(error) = result {
        state.error = Some(error);
    }
}

fn wait_until(label: &str, timeout: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if ready() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{label} timed out after {timeout:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn run_session(session: &serde_json::Value) -> u64 {
    session["token"].as_u64().expect("Gather API token")
}

fn run_session_epoch(play: &Play, name: &str) -> u64 {
    script_slot(&play.scripting.scripts, name)
        .expect("live script slot")
        .lock()
        .expect("live script slot lock")
        .native_status()
        .expect("Gatherer status during live API session")
        .run
        .session
}

/// The seat's cumulative rejected-row counter.
///
/// `api::script_contract::dispatch_disposition` returns `Drop` for a gameplay
/// row with no captured session authority while the API owns the foreground,
/// and the seat counts that drop in `SlotMetrics::dropped` in the batch that
/// carries the row. The seat outlives the API session, so the count stays
/// readable after it ends.
fn live_rejected_rows(play: &Play, name: &str) -> u64 {
    play.script_slot_metrics(name)
        .expect("live script slot metrics")
        .dropped
}

fn api_owns_foreground(play: &Play, name: &str) -> bool {
    script_slot(&play.scripting.scripts, name)
        .expect("live script slot")
        .lock()
        .expect("live script slot lock")
        .api_owns_foreground()
}

/// A compat sender that owns the slot's foreground with an in-flight
/// `Quests.journal` read (a quest-progress API session), then, two ticks after
/// the read starts (one after the host admitted it), emits a gameplay row
/// (`Input.walk`) and a BroadcastChannel post in the same batch.
#[cfg(feature = "js")]
const COMPAT_FOREGROUND_SENDER_SOURCE: &str = r#"
import { reader } from '../../adapter/ClientAdapter.js';
import { Execution } from '../../api/execution/Execution.js';
import { Quests } from '../../api/ui/questlog/Quests.js';
import { Input } from '../../input/Input.js';
export default class ForegroundSender extends LoopingBot {
    started = false;
    async loop() {
        if (this.started || !reader.ingame() || reader.sceneState() !== 2) return;
        this.started = true;
        const channel = new BroadcastChannel(__CHANNEL__);
        await Execution.delayTicks(2);
        const read = Quests.journal('Romeo & Juliet');
        this.log('foreground-read-started');
        await Execution.delayTicks(2);
        const queued = Input.walk(1, 1);
        channel.postMessage({ proof: 'live' });
        this.log('foreground-rows-emitted ' + JSON.stringify({ gameplay_row_queued: queued }));
        const lines = await read;
        this.log('foreground-read-ended ' + JSON.stringify({ lines: lines.length }));
    }
}
"#;

#[cfg(feature = "js")]
const COMPAT_FOREGROUND_RECEIVER_SOURCE: &str = r#"
export default class ForegroundReceiver extends LoopingBot {
    started = false;
    async loop() {
        if (this.started) return;
        this.started = true;
        globalThis.__received = [];
        this.channel = new BroadcastChannel(__CHANNEL__);
        this.channel.onmessage = event => globalThis.__received.push(event.data);
    }
}
"#;

#[cfg(feature = "js")]
fn slot_probe(play: &Play, name: &str, expression: &str) -> serde_json::Value {
    script_slot(&play.scripting.scripts, name)
        .expect("live script slot")
        .lock()
        .expect("live script slot lock")
        .probe(expression)
        .expect("live compat probe")
}

/// The post-admission half of the shared slot admission proof, with compat
/// scripts. The Luau phase can only send its competing gameplay row in the
/// start batch, because `api.gather.run` suspends the coroutine. A plain
/// compat `Traversal.walkTo` does not own the foreground (only a
/// prerequisite-gated walk is handed to the slot), but an in-flight compat
/// `Quests.journal` read does, and its script can keep running. One batch
/// on the tick after admission carries both a gameplay row and a
/// BroadcastChannel post. The seat must reject the first (the counter moves
/// by exactly one, after admission) and the broker must still deliver the
/// second to the real receiver.
#[cfg(feature = "js")]
fn compat_foreground_witness(play: &Play, sender: &str, receiver: &str) -> serde_json::Value {
    use script::interact::InteractReq;
    use script_channels::BrokerWorld;

    let channel_name = format!("rs2b0t:kq:v1:{sender},{receiver},carol,dave");
    let literal = serde_json::to_string(&channel_name).expect("encode BroadcastChannel name");
    for (index, peer_name) in ["carol", "dave"].into_iter().enumerate() {
        let peer = play.scripting.channels.slot(peer_name);
        let _ = peer.pump(
            index as u64 + 1,
            BrokerWorld::Local,
            true,
            vec![InteractReq::ChannelOpen {
                channel_id: index as u64 + 1,
                name: channel_name.clone(),
            }],
        );
    }
    let start = |name: &str, label: &str, source: &str| {
        let prepared = script_js::prepare_raw_origin_for_test(
            label,
            &source.replace("__CHANNEL__", &literal),
            &[],
        )
        .expect("compat foreground fixture prepares");
        play.script_start_load(name, prepared.js, prepared.checked, None, vec![])
            .expect("start compat foreground fixture");
        wait_until(
            "compat foreground fixture Running",
            Duration::from_secs(30),
            || play.script_state(name) == script::RunState::Running,
        );
    };
    // The journal read needs the Romeo & Juliet rules to have a stage.
    play.cheat(sender, "setvar rjquest 30")
        .expect("seed the Romeo & Juliet stage");
    thread::sleep(Duration::from_secs(3));
    start(
        receiver,
        "gather-foreground-receiver.js",
        COMPAT_FOREGROUND_RECEIVER_SOURCE,
    );
    wait_until(
        "receiver channel is installed",
        Duration::from_secs(30),
        || slot_probe(play, receiver, "globalThis.__received") == serde_json::json!([]),
    );
    let rejected_before_read = live_rejected_rows(play, sender);
    start(
        sender,
        "gather-foreground-sender.js",
        COMPAT_FOREGROUND_SENDER_SOURCE,
    );
    let mut sender_logs = Vec::new();
    // Admission: the host owns the read and the slot's foreground is held,
    // before the sender emits anything on the next tick.
    wait_until(
        "compat journal read admitted and owning the foreground",
        Duration::from_secs(60),
        || {
            sender_logs.extend(play.script_take_pending_logs(sender));
            api_owns_foreground(play, sender)
        },
    );
    let rejected_at_admission = live_rejected_rows(play, sender);
    let emitted_before_admission = sender_logs
        .iter()
        .any(|line| line.contains("foreground-rows-emitted"));
    assert_eq!(
        slot_probe(play, receiver, "globalThis.__received"),
        serde_json::json!([]),
        "nothing was posted before the post-admission step"
    );
    let mut foreground_at_rejection = false;
    wait_until(
        "the post-admission gameplay row is rejected",
        Duration::from_secs(30),
        || {
            sender_logs.extend(play.script_take_pending_logs(sender));
            if live_rejected_rows(play, sender) > rejected_at_admission {
                foreground_at_rejection = api_owns_foreground(play, sender);
                return true;
            }
            false
        },
    );
    let rejected_after_post_admission = live_rejected_rows(play, sender);
    assert_eq!(
        rejected_after_post_admission,
        rejected_at_admission + 1,
        "exactly the post-admission gameplay row is rejected"
    );
    assert!(
        foreground_at_rejection,
        "the rejection happened while the admitted read still owned the foreground"
    );
    let expected_message = serde_json::json!([{"proof": "live"}]);
    wait_until(
        "the live BroadcastChannel post reaches the real receiver",
        Duration::from_secs(30),
        || {
            sender_logs.extend(play.script_take_pending_logs(sender));
            slot_probe(play, receiver, "globalThis.__received") == expected_message
        },
    );
    let received = slot_probe(play, receiver, "globalThis.__received");
    assert_eq!(
        received, expected_message,
        "the receiver got exactly the live post while gameplay rows were rejected"
    );
    wait_until(
        "the compat journal read finishes and releases the foreground",
        Duration::from_secs(30),
        || {
            sender_logs.extend(play.script_take_pending_logs(sender));
            !api_owns_foreground(play, sender)
                && sender_logs
                    .iter()
                    .any(|line| line.contains("foreground-read-ended"))
        },
    );
    assert!(
        sender_logs
            .iter()
            .any(|line| line.contains("foreground-rows-emitted")
                && line.contains("\"gameplay_row_queued\":true")),
        "the sender queued the gameplay row it expected to be rejected: {sender_logs:?}"
    );
    let rejected_after_read = live_rejected_rows(play, sender);
    play.script_stop(sender);
    play.script_stop(receiver);
    wait_until(
        "compat foreground scripts stopped",
        Duration::from_secs(30),
        || {
            play.script_state(sender) == script::RunState::Idle
                && play.script_state(receiver) == script::RunState::Idle
        },
    );
    serde_json::json!({
        "channel": channel_name,
        "sender": sender,
        "receiver": receiver,
        "foreground": "in-flight compat Quests.journal read",
        "rows_logged_before_admission_seen": emitted_before_admission,
        "foreground_at_rejection": foreground_at_rejection,
        "rejected_rows": {
            "before_read": rejected_before_read,
            "at_admission": rejected_at_admission,
            "after_post_admission": rejected_after_post_admission,
            "after_read": rejected_after_read,
        },
        "received": received,
        "sender_logs": sender_logs,
    })
}

#[test]
#[ignore = "requires LIVE=1 and local R289 Gatherer fixtures"]
fn live_gather_api_receipt_tracks_memory_and_reconnect() {
    assert!(
        std::env::var("LIVE").is_ok_and(|value| value == "1"),
        "run this ignored receipt only with LIVE=1"
    );
    let tile = tile_from_env();
    let evidence_dir = PathBuf::from(
        std::env::var_os("BOT_EVIDENCE_DIR").expect("LIVE receipt requires BOT_EVIDENCE_DIR"),
    );
    assert!(
        evidence_dir.is_absolute(),
        "BOT_EVIDENCE_DIR must be absolute"
    );
    std::fs::create_dir_all(&evidence_dir).expect("create receipt directory");
    api::hostlog::set_debug(true);
    let home = ThrowawayHome::enter("receipt", &evidence_dir);
    let Some(options) = live_options(&home.path) else {
        return;
    };
    let template = options
        .resolve_preset(None)
        .expect("resolve local-289 profile")
        .prepare_template()
        .expect("prepare cold local-289 template");
    // The compat phase needs a second real account for its channel receiver.
    let names = play_bootstrap::mint_live_names(if cfg!(feature = "js") { 2 } else { 1 });
    let credentials = mint_live_entries(&names);
    let account = names.first().expect("minted Gather account").clone();
    let setup = Arc::new(Mutex::new(LiveSetup::default()));
    let frame_setup = Arc::clone(&setup);
    let frame_account = account.clone();
    // The fixture relogs a scriptless bot before its script starts, so it
    // owns the arm that posts the operator Login after its own logout.
    let arm = SlotArm::new(274_279_003, true);
    let frame_arm = Arc::clone(&arm);
    let mut play = run_with_template(
        template,
        true,
        vec![],
        |_| (None, None),
        move |client, username, _hold| {
            live_frame(
                client,
                username,
                &frame_account,
                tile,
                &frame_setup,
                &frame_arm,
            );
        },
    )
    .expect("start live Play");
    for (index, (username, password)) in credentials.iter().enumerate() {
        play.try_spawn_slot(
            Profile {
                username: username.clone(),
                password: password.clone().into(),
                uid: 274_279_003 + index as i32,
                settings: ProfileSettings::default(),
            },
            None,
            None,
            // The Gather account's fixture relogs itself; the receiver keeps
            // the default arm (it never logs out before its script).
            (index == 0).then(|| Arc::clone(&arm)),
        )
        .expect("spawn minted live account");
    }

    wait_until(
        "Gather API fixture readiness",
        Duration::from_secs(240),
        || {
            let (error, ready) = {
                let state = setup.lock().expect("live setup lock");
                (state.error.clone(), state.phase == SeedPhase::Ready)
            };
            assert!(
                error.is_none(),
                "Gather API fixture setup failed: {error:?}"
            );
            let statuses = play.statuses();
            ready
                && names.iter().all(|name| {
                    statuses.iter().any(|status| {
                        status.username.as_str() == name.as_str()
                            && status.ingame
                            && status.scene_state == 2
                    })
                })
        },
    );

    // The terminal below comes from a manual takeover; a paused script would
    // not resume with it.
    play.set_pause_script_on_manual_walk_abort(false);
    let rejected_before_api = live_rejected_rows(&play, &account);
    play.script_start_luau(&account, luau_gather_source(tile), None)
        .expect("start public Gatherer Luau script");
    wait_until("Luau script Running", Duration::from_secs(30), || {
        play.script_state(&account) == script::RunState::Running
    });
    // The Luau VM exists only after Start, so its metrics are first readable
    // here, before the Gather session has a published status.
    let metrics_before = play
        .memory_script_metrics(&account)
        .expect("real Play memory metrics before API session");
    let mut phases = Vec::new();
    wait_until(
        "Gather API installed with a published status",
        Duration::from_secs(180),
        || {
            let page = play.script_api_live_probe(&account)["gather"].clone();
            if page["phase"] == "running" {
                let status_phase = page["status"]["phase"]
                    .as_str()
                    .unwrap_or("no-status")
                    .to_owned();
                let label = format!("running:{status_phase}");
                if phases.last() != Some(&label) {
                    phases.push(label);
                }
            }
            page["phase"] == "running"
                && page["status"]["phase"] == "gathering"
                && page["status"]["yielded"].as_i64().is_some_and(|n| n > 0)
        },
    );
    let live_page = play.script_api_live_probe(&account)["gather"].clone();
    let token = run_session(&live_page);
    let session_before = run_session_epoch(&play, &account);
    assert_ne!(token, 0, "live API session publishes a nonzero token");
    let yielded_before_reconnect = live_page["status"]["yielded"]
        .as_i64()
        .expect("published yielded count");
    // The start batch carried the gameplay row beside the Gather start. The
    // seat rejected exactly that row, and the start itself was delivered:
    // the session runs, owns the foreground, and has published a status.
    let rejected_after_start = live_rejected_rows(&play, &account);
    assert_eq!(
        rejected_after_start,
        rejected_before_api + 1,
        "the gameplay row beside the Gather start is rejected in its own batch"
    );
    assert!(
        api_owns_foreground(&play, &account),
        "a running Gather session owns the slot's foreground"
    );
    let metrics_during = play
        .memory_script_metrics(&account)
        .expect("real Play memory metrics during API session");

    {
        let mut state = setup.lock().expect("live setup lock");
        state.disconnect_requested = true;
    }
    wait_until(
        "unexpected reconnect keeps the Gather API token",
        Duration::from_secs(300),
        || {
            if !setup.lock().expect("live setup lock").reconnected {
                return false;
            }
            let page = play.script_api_live_probe(&account)["gather"].clone();
            page["token"].as_u64() == Some(token)
                && page["phase"] == "running"
                && run_session_epoch(&play, &account) != session_before
        },
    );
    let reconnect_page = play.script_api_live_probe(&account)["gather"].clone();
    let session_after = run_session_epoch(&play, &account);
    let metrics_reconnected = play
        .memory_script_metrics(&account)
        .expect("real Play memory metrics after reconnect");
    let yielded_after_reconnect = reconnect_page["status"]["yielded"]
        .as_i64()
        .expect("published yielded count after reconnect");
    assert!(
        yielded_after_reconnect >= yielded_before_reconnect,
        "the kept reconnect retains the published count"
    );
    assert!(
        api_owns_foreground(&play, &account),
        "the session keeps the foreground across a kept reconnect"
    );
    // A kept reconnect discards gameplay rows still in the seat, so the
    // counter may move here; it never goes back.
    let rejected_after_reconnect = live_rejected_rows(&play, &account);
    assert!(rejected_after_reconnect >= rejected_after_start);

    // A manual walk one tile from where the player stands takes the slot from
    // the Gatherer, which ends the session with a blocked terminal that the
    // waiting script logs. The reconnect has to finish loading first: a wire
    // command for an account that is not in game is not queued.
    let mut here = None;
    wait_until(
        "the player is back in game after the reconnect",
        Duration::from_secs(120),
        || {
            here = play
                .statuses()
                .into_iter()
                .find(|status| status.username.as_str() == account.as_str())
                .filter(|status| status.ingame && status.scene_state == 2 && status.tile_x >= 0);
            here.is_some()
        },
    );
    let here = here.expect("in-game Gather account status");
    let before_takeover = play
        .nav
        .navs
        .lock()
        .unwrap()
        .get(&account)
        .map_or(0, |bot| bot.user_move_intent_seq);
    play.queue_wire(
        &account,
        WireCmd::Walk {
            x: here.tile_x + 1,
            z: here.tile_z,
            level: here.tile_level,
        },
    );
    wait_until(
        "manual walk intent reaches the host",
        Duration::from_secs(10),
        || {
            play.nav
                .navs
                .lock()
                .unwrap()
                .get(&account)
                .map_or(0, |bot| bot.user_move_intent_seq)
                > before_takeover
        },
    );
    let mut logs = Vec::new();
    wait_until(
        "Gather terminal reaches the script",
        Duration::from_secs(60),
        || {
            logs.extend(play.script_take_pending_logs(&account));
            logs.iter()
                .any(|line| line.starts_with("gather-terminal\t"))
        },
    );
    let terminal: Vec<&str> = logs
        .iter()
        .find_map(|line| line.strip_prefix("gather-terminal\t"))
        .expect("terminal log")
        .split('\t')
        .collect();
    assert_eq!(
        terminal[..4],
        [
            "done",
            "blocked",
            token.to_string().as_str(),
            "manual-movement"
        ],
        "the terminal bears the pre-reconnect public token: {terminal:?}"
    );
    let terminal_yielded: i64 = terminal[4].parse().expect("terminal yielded count");
    assert!(
        terminal_yielded >= yielded_after_reconnect,
        "the terminal retains the counts published before the reconnect: {terminal:?}"
    );
    wait_until(
        "Gather foreground released",
        Duration::from_secs(30),
        || {
            !api_owns_foreground(&play, &account)
                && play.script_api_live_probe(&account)["gather"].is_null()
        },
    );
    let rejected_after_terminal = live_rejected_rows(&play, &account);
    assert_eq!(
        rejected_after_terminal, rejected_after_reconnect,
        "no rejected game row is retained past the terminal"
    );

    // The VM retires with Stop, so its metrics are read at the terminal.
    let metrics_after = play
        .memory_script_metrics(&account)
        .expect("real Play memory metrics after the Gather terminal");
    play.script_stop(&account);
    wait_until("Gather API Stop terminal", Duration::from_secs(30), || {
        play.script_state(&account) == script::RunState::Idle
            && play.script_api_live_probe(&account)["gather"].is_null()
    });
    // The same slot now keeps the foreground through a compat walk, which the
    // Luau phase above cannot do after admission.
    #[cfg(feature = "js")]
    let compat_foreground = compat_foreground_witness(
        &play,
        &account,
        names.get(1).expect("minted channel receiver"),
    );
    #[cfg(not(feature = "js"))]
    let compat_foreground = serde_json::Value::Null;
    let receipt = serde_json::json!({
        "proof": "live Gather API seat memory and reconnect receipt",
        "profile": "local-289",
        "account": account,
        "tile": {"x": tile.x, "z": tile.z, "level": tile.level},
        "settings": {"skill": "Woodcutting", "woodcuttingResources": ["normal"], "disposition": "Power"},
        "snapshot_phases": phases,
        "compat_foreground": compat_foreground,
        "foreground_rejections": {
            "counter": "script::slot::SlotMetrics::dropped",
            "before_api": rejected_before_api,
            "after_start": rejected_after_start,
            "after_reconnect": rejected_after_reconnect,
            "after_terminal": rejected_after_terminal,
        },
        "terminal": terminal,
        "yielded_before_reconnect": yielded_before_reconnect,
        "yielded_after_reconnect": yielded_after_reconnect,
        "token_before_reconnect": token,
        "token_after_reconnect": reconnect_page["token"],
        "run_session_before_reconnect": session_before,
        "run_session_after_reconnect": session_after,
        "metrics_before": metrics_before,
        "metrics_during": metrics_during,
        "metrics_after_reconnect": metrics_reconnected,
        "metrics_after_terminal": metrics_after,
    });
    let receipt_path = evidence_dir.join("api-gather-live-receipt.json");
    std::fs::write(
        &receipt_path,
        serde_json::to_vec_pretty(&receipt).expect("serialize live receipt"),
    )
    .expect("write live receipt");
    println!("api-gather-live-receipt={}", receipt_path.display());
    println!(
        "{}",
        serde_json::to_string_pretty(&receipt).expect("format receipt")
    );
}
