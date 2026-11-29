//! Ignored LIVE cell: a fresh account skips the tutorial through the TUI's
//! own key, the engine keeps `tutorial = 1000` after the tick's queued
//! scripts, and after a restart and a new login the saved row reads
//! `tutorial_skipped = true`, the engine still reads 1000 and the skip is not
//! offered.
//!
//! The cell runs inside `bin`, so the key goes through `TuiApp::on_key` and
//! the same `dispatch` `tui-play` uses, and the probe, the enablement, the
//! command and its read-back are the core's (`frontend_core::session::tutorial`).
//! Nothing seeds the tutorial before the key.
//!
//! A fresh account logs in with the character design open
//! (`tutorial.rs2:49-53`); the skip's setvar closes it, and its queued close
//! script sets the tutorial back to 1 in that same tick
//! (`tutorial.rs2:136-141`). The setvar's own reply, `set tutorial: to 1000`
//! (`ClientCheatHandler.ts:244`), therefore proves nothing: the cell records
//! every chat head the slot shows, requires a `get tutorial: 1000` after the
//! skip's reply, and then reads the engine itself with `getvar tutorial`,
//! once in the skipping session and once after the restart's login. Each of
//! its reads first asks another variable, so the tutorial reply it waits for
//! is its own and not an earlier identical head.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use frontend_core::TutorialSkipRefusal;

use super::{dispatch, TuiApp, TuiSession};

/// Login, scene load and the probe's round trip on the shared engine.
const READY_WAIT: Duration = Duration::from_secs(150);
/// The skip's cheat, its read-back (and at most one follow-up setvar with
/// its own read-back), and the durable profile write.
const SKIP_WAIT: Duration = Duration::from_secs(60);
/// One `getvar` round trip.
const REPLY_WAIT: Duration = Duration::from_secs(30);
/// The engine's reply to the skip's cheat.
const SKIP_REPLY: &str = "set tutorial: to 1000";
/// The engine's reading of a finished tutorial.
const DONE_REPLY: &str = "get tutorial: 1000";
/// A varp without `protect` (`content/scripts/_unpack/225/all.varp:7-8`) the
/// cell reads first, so the chat head turns before its own tutorial reply.
/// `tutorial` is protected by default (`VarPlayerType.ts:85`), which only
/// matters to `setvar`.
const OTHER_GETVAR: &str = "getvar damagetype";

struct Inputs {
    cache: PathBuf,
    engine: PathBuf,
    nav_pack: PathBuf,
    evidence: PathBuf,
    game_port: u16,
    http_port: u16,
}

fn port(var: &str, default: u16) -> Result<u16, String> {
    match env::var(var) {
        Ok(value) => value.parse().map_err(|_| format!("{var} is not a port")),
        Err(_) => Ok(default),
    }
}

fn inputs() -> Result<Inputs, String> {
    assert_eq!(
        env::var("LIVE").as_deref(),
        Ok("1"),
        "run ignored LIVE tests with LIVE=1"
    );
    assert_eq!(env::var("BOT_NAV_BUILD").as_deref(), Ok("skip"));
    assert_eq!(env::var("BOT_CPU").as_deref(), Ok("1"));
    if env::var_os("BOT_LIVE_NAME_PREFIX").is_none() {
        env::set_var("BOT_LIVE_NAME_PREFIX", "ts");
    }
    let evidence = PathBuf::from(
        env::var_os("TUTORIAL_LIVE_EVIDENCE").ok_or("TUTORIAL_LIVE_EVIDENCE is required")?,
    );
    if !evidence.is_absolute() {
        return Err("TUTORIAL_LIVE_EVIDENCE must be an absolute evidence directory".into());
    }
    fs::create_dir_all(&evidence).map_err(|error| format!("evidence directory: {error}"))?;
    // The caller owns throwaway isolation (`isohome`): the decoded cache
    // lives under that HOME.
    let home = PathBuf::from(env::var_os("HOME").ok_or("throwaway HOME is required")?);
    let cache = home.join(".274bot/unpack-289");
    let engine =
        PathBuf::from(env::var_os("WORLD_ENGINE_DIR").ok_or("WORLD_ENGINE_DIR is required")?);
    if !engine.is_dir() {
        return Err(format!(
            "WORLD_ENGINE_DIR is not a directory: {}",
            engine.display()
        ));
    }
    let nav_pack =
        PathBuf::from(env::var_os("WORLD_NAV_PACK").ok_or("WORLD_NAV_PACK is required")?);
    if !nav_pack.is_file() {
        return Err(format!(
            "WORLD_NAV_PACK is not a file: {}",
            nav_pack.display()
        ));
    }
    Ok(Inputs {
        cache,
        engine,
        nav_pack,
        evidence,
        game_port: port("BOT_GAME_PORT", 44_594)?,
        http_port: port("BOT_HTTP_PORT", 1_080)?,
    })
}

/// Fetch the R289 cache archives from the engine's asset server.
fn prime_cache(inputs: &Inputs) -> Result<(), String> {
    fs::create_dir_all(&inputs.cache).map_err(|error| error.to_string())?;
    let checksums = client::client::Client::get_jag_checksums_for(
        client::Transport::Tcp,
        "127.0.0.1",
        inputs.http_port,
    )
    .map_err(str::to_string)?;
    for (index, file) in [
        "title",
        "config",
        "interface",
        "media",
        "versionlist",
        "textures",
        "wordenc",
        "sounds",
    ]
    .iter()
    .enumerate()
    {
        client::client::Client::get_jag_file_for(
            client::Transport::Tcp,
            inputs.cache.to_str().ok_or("cache path is not UTF-8")?,
            "127.0.0.1",
            inputs.http_port,
            file,
            index + 1,
            &checksums,
        )
        .ok_or_else(|| format!("R289 cache archive {file} is unavailable"))?;
    }
    Ok(())
}

fn slot_status(session: &TuiSession, name: &str) -> Option<host_play::SlotStatus> {
    session.core.play_for_test().and_then(|play| {
        play.statuses()
            .into_iter()
            .find(|status| status.username == name)
    })
}

fn chat_head(session: &TuiSession, name: &str) -> Option<String> {
    slot_status(session, name).map(|status| status.chat_head)
}

/// Every distinct chat head the slot showed, in order.
#[derive(Default)]
struct Trail(Vec<String>);

impl Trail {
    fn observe(&mut self, head: Option<String>) {
        if let Some(head) = head {
            if !head.is_empty() && self.0.last() != Some(&head) {
                self.0.push(head);
            }
        }
    }

    /// Whether, from `from` on, the skip's reply is followed by a reading of
    /// 1000: the core's read-back, asked after that reply, so after the
    /// tick's queued scripts.
    fn held_after(&self, from: usize) -> bool {
        let after = &self.0[from.min(self.0.len())..];
        after
            .iter()
            .position(|head| head == SKIP_REPLY)
            .is_some_and(|at| after[at..].iter().any(|head| head == DONE_REPLY))
    }
}

/// Pump until `done` holds, or fail with `what` at `wait`. Every pump adds
/// `name`'s chat head to `trail`.
fn pump_until(
    session: &mut TuiSession,
    app: &mut TuiApp,
    trail: &mut Trail,
    name: &str,
    wait: Duration,
    what: &str,
    mut done: impl FnMut(&TuiSession, &TuiApp) -> bool,
) -> Result<(), String> {
    let deadline = Instant::now() + wait;
    loop {
        session.pump(app);
        trail.observe(chat_head(session, name));
        if done(session, app) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{what} deadline: message {:?}, chat heads {:?}",
                app.error, trail.0
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn cheat(session: &TuiSession, name: &str, command: &str) -> Result<(), String> {
    session
        .core
        .play_for_test()
        .ok_or("no play session")?
        .cheat(name, command)
        .map_err(|refusal| format!("::{command}: {refusal}"))
}

/// The engine's `tutorial` now, by the cell's own `getvar`. Another
/// variable's reply first turns the chat head, so the reading is this
/// read's own reply and not an earlier identical line.
fn engine_tutorial(
    session: &mut TuiSession,
    app: &mut TuiApp,
    trail: &mut Trail,
    name: &str,
) -> Result<i32, String> {
    cheat(session, name, OTHER_GETVAR)?;
    pump_until(
        session,
        app,
        trail,
        name,
        REPLY_WAIT,
        "getvar damagetype reply",
        |s, _| chat_head(s, name).is_some_and(|head| head.starts_with("get damagetype: ")),
    )?;
    cheat(session, name, "getvar tutorial")?;
    let mut value = None;
    pump_until(
        session,
        app,
        trail,
        name,
        REPLY_WAIT,
        "getvar tutorial reply",
        |s, _| {
            value = chat_head(s, name).and_then(|head| {
                head.strip_prefix("get tutorial: ")
                    .and_then(|value| value.trim().parse::<i32>().ok())
            });
            value.is_some()
        },
    )?;
    value.ok_or_else(|| "no tutorial reading".to_owned())
}

fn capture_both(
    app: &mut TuiApp,
    dir: &std::path::Path,
    step: &str,
    state: &serde_json::Value,
) -> Result<(), String> {
    for (cols, rows) in [(120, 40), (80, 24)] {
        super::manual_click_live_tests::capture(
            app,
            cols,
            rows,
            dir,
            &format!("{cols}x{rows}"),
            step,
            state,
        )?;
    }
    Ok(())
}

fn run_tutorial_skip() -> Result<(), String> {
    let inputs = inputs()?;
    prime_cache(&inputs)?;
    let profile = host_play::ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(inputs.game_port),
        http_port: Some(inputs.http_port),
        engine_dir: Some(inputs.engine.clone()),
        nav_pack: Some(inputs.nav_pack.clone()),
        cache_dir: Some(inputs.cache.clone()),
        unpack_dir: Some(inputs.cache.clone()),
        ..host_play::ProfileOptions::default()
    }
    .resolve_preset(None)?
    .bind()?;
    let template = host_play::SharedClientTemplate::load(profile)?;
    let profiles = frontend_core::live::LiveProfiles::mint(1);
    let name = profiles
        .names()
        .first()
        .ok_or("no minted live account")?
        .clone();
    let passphrase = profiles.passphrase().to_owned();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string();
    let dir = inputs
        .evidence
        .join(format!("tutorial-skip-tui_{name}_{stamp}"));
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;

    // A fresh account, left in the tutorial (no mainland seed).
    let mut session = TuiSession::new_bound(std::sync::Arc::clone(&template));
    session.persist_ui = false;
    let server = session.launcher.launch_vault_server();
    let vault_path = profiles.tui_vault(&session.core, &server, &[])?;
    session.unlock_at(&vault_path, &passphrase)?;
    if session.core.tutorial_state(&name).is_some() {
        return Err("a fresh profile already has a tutorial state".into());
    }
    if !session.load_and_login(&name) {
        return Err(format!("TUI load/login failed: {:?}", session.error));
    }
    session.focus(&name);
    let mut app = TuiApp::new("tutorial-skip live");
    app.show_screen(crate::Screen::Overview);
    app.key_focus = crate::layout::Pane::Detail;

    // The core's probe reads the fresh account's state and offers the skip.
    let mut trail = Trail::default();
    pump_until(
        &mut session,
        &mut app,
        &mut trail,
        &name,
        READY_WAIT,
        "probe reply",
        |s, a| s.core.tutorial_state(&name) == Some(false) && a.tutorial_skip.is_ok(),
    )?;
    let offered = serde_json::json!({
        "account": name,
        "tutorial_state": session.core.tutorial_state(&name),
        "enablement": format!("{:?}", app.tutorial_skip),
        "chat_head": chat_head(&session, &name),
        "main_modal_id": slot_status(&session, &name).map(|status| status.main_modal_id),
    });
    capture_both(&mut app, &dir, "01-offered", &offered)?;

    // The production key: one SkipTutorial command.
    let refusals = session.core.refusals();
    let action = app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
    if action != super::AppAction::SkipTutorial {
        return Err(format!("the Overview key did not skip: {action:?}"));
    }
    let skip_at = trail.0.len();
    dispatch(&mut session, &mut app, action);
    if session.core.refusals() != refusals {
        return Err(format!("the skip was refused: {:?}", app.error));
    }
    // The skip's reply, then a 1000 read-back asked after it (after the
    // design-close script, and after the one follow-up setvar if the engine
    // read 1), and the durable write.
    pump_until(
        &mut session,
        &mut app,
        &mut trail,
        &name,
        SKIP_WAIT,
        "skip read-back and save",
        |s, _| {
            s.core.tutorial_state(&name) == Some(true)
                && s.core
                    .durable_profile(&name)
                    .is_some_and(|row| row.settings.tutorial_skipped == Some(true))
        },
    )?;
    let deadline = Instant::now() + SKIP_WAIT;
    while !trail.held_after(skip_at) {
        if session.core.tutorial_state(&name) != Some(true) {
            return Err(format!(
                "the skip did not hold: chat heads {:?}, message {:?}",
                trail.0, app.error
            ));
        }
        if Instant::now() >= deadline {
            return Err(format!("skip read-back deadline: chat heads {:?}", trail.0));
        }
        session.pump(&mut app);
        trail.observe(chat_head(&session, &name));
        std::thread::sleep(Duration::from_millis(20));
    }
    let skip_heads = trail.0[skip_at..].to_vec();
    let rolled_back = skip_heads.iter().any(|head| {
        head.strip_prefix("get tutorial: ")
            .and_then(|value| value.trim().parse::<i32>().ok())
            .is_some_and(|value| value < 1000)
    });
    let engine_after_skip = engine_tutorial(&mut session, &mut app, &mut trail, &name)?;
    let skipped = serde_json::json!({
        "account": name,
        "tutorial_state": session.core.tutorial_state(&name),
        "enablement": format!("{:?}", app.tutorial_skip),
        "chat_heads_after_skip": skip_heads,
        "design_close_rollback_seen": rolled_back,
        "engine_tutorial": engine_after_skip,
    });
    capture_both(&mut app, &dir, "02-skipped", &skipped)?;
    println!("tutorial skip: chat heads after the key {skip_heads:?}");
    if engine_after_skip != 1000 {
        return Err(format!(
            "after the skip the engine reads tutorial {engine_after_skip}"
        ));
    }
    if app.tutorial_skip != Err(TutorialSkipRefusal::NotInTutorial) {
        return Err(format!(
            "the skip is still offered: {:?}",
            app.tutorial_skip
        ));
    }
    // A clean logout: the engine saves the account before the restart logs
    // it in again.
    let logout = session.submit(
        frontend_core::OperatorCommand::Logout,
        frontend_core::Targets::Profile(&name),
    )?;
    if let Some(reason) = session.core.command_failure(logout.request()) {
        return Err(format!("logout refused: {reason}"));
    }
    pump_until(
        &mut session,
        &mut app,
        &mut trail,
        &name,
        READY_WAIT,
        "logout",
        |s, _| slot_status(s, &name).is_some_and(|status| !status.connected),
    )?;
    session.core.set_play(None);
    drop(session);

    // A restart reads the saved row, logs in again and reads the engine.
    let mut restarted = TuiSession::new_bound(template);
    restarted.persist_ui = false;
    restarted.unlock_at(&vault_path, &passphrase)?;
    let saved = restarted.core.tutorial_state(&name);
    if saved != Some(true) {
        return Err(format!("after a restart tutorial_skipped reads {saved:?}"));
    }
    if !restarted.load_and_login(&name) {
        return Err(format!("restart load/login failed: {:?}", restarted.error));
    }
    restarted.focus(&name);
    let mut app = TuiApp::new("tutorial-skip live (restarted)");
    app.show_screen(crate::Screen::Overview);
    app.key_focus = crate::layout::Pane::Detail;
    let mut trail = Trail::default();
    pump_until(
        &mut restarted,
        &mut app,
        &mut trail,
        &name,
        READY_WAIT,
        "restart login",
        |s, a| {
            slot_status(s, &name).is_some_and(|status| status.ingame && status.scene_state == 2)
                && a.tutorial_skip == Err(TutorialSkipRefusal::NotInTutorial)
        },
    )?;
    let engine_after_restart = engine_tutorial(&mut restarted, &mut app, &mut trail, &name)?;
    let durable = restarted
        .core
        .durable_profile(&name)
        .and_then(|row| row.settings.tutorial_skipped);
    let after_restart = serde_json::json!({
        "account": name,
        "saved_tutorial_skipped": saved,
        "durable_tutorial_skipped": durable,
        "enablement": format!("{:?}", app.tutorial_skip),
        "chat_heads": trail.0,
        "engine_tutorial": engine_after_restart,
    });
    capture_both(&mut app, &dir, "03-restarted", &after_restart)?;
    let receipt = serde_json::json!({
        "surface": "TUI",
        "account": name,
        "offered": offered,
        "skipped": skipped,
        "after_restart": after_restart,
    });
    fs::write(
        dir.join(format!("{stamp}_receipt.json")),
        serde_json::to_vec_pretty(&receipt).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let offered_again = app.tutorial_skip != Err(TutorialSkipRefusal::NotInTutorial);
    restarted.core.set_play(None);
    if engine_after_restart != 1000 {
        return Err(format!(
            "after a restart the engine reads tutorial {engine_after_restart}"
        ));
    }
    if durable != Some(true) || offered_again {
        return Err(format!(
            "after a restart: durable row {durable:?}, skip offered again: {offered_again}"
        ));
    }
    println!(
        "PASS TUI tutorial skip account={name} rollback_seen={rolled_back} \
         engine_after_skip={engine_after_skip} engine_after_restart={engine_after_restart} receipt={}",
        dir.display()
    );
    Ok(())
}

#[test]
#[ignore = "requires LIVE=1, a local R289 engine and nav pack, and a throwaway HOME"]
fn live_tutorial_skip_tui_survives_a_restart() {
    run_tutorial_skip().unwrap();
}
