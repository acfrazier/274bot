//! Shared live-harness helpers for the scenario integration tests.
//!
//! Every test is `#[ignore]` and prints a skip reason unless `LIVE=1`.
//! This keeps default tests safe without an engine.
//! With `LIVE=1`, failures print `FAIL: ...` and exit 1 (rs2b0t e2e style).
#![expect(
    dead_code,
    reason = "shared across live test binaries; each binary uses a subset, so every binary leaves some helper unused"
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use host_play::profile_vault::{self, FIRST_UID};
use host_play::{Play, PlayOptions};
use scenario::ScenarioRunner;
use vault::{Profile, ProfileSettings};

/// rs2b0t-style harness failure: print and exit 1.
pub fn fail(msg: &str) -> ! {
    eprintln!("FAIL: {msg}");
    std::process::exit(1);
}

/// `LIVE=1` gates the ignored tests.
pub fn live() -> bool {
    if std::env::var("LIVE").as_deref() == Ok("1") {
        true
    } else {
        eprintln!("SKIP live e2e test: set LIVE=1 to run against the local engine");
        false
    }
}

/// Round-trip sealed credentials and SQLite settings for the engine account list.
pub fn profiles<S: AsRef<str>>(entries: &[(S, S)]) -> Vec<Profile> {
    static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
    const PASSPHRASE: &str = "test-passphrase-01";
    let fixture = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "274bot-e2e-profiles-{}-{fixture}",
        std::process::id(),
    ));
    std::fs::create_dir(&dir).expect("create profile fixture dir");
    let path = dir.join("vault");
    let mut vault =
        profile_vault::create_fixture(&path, PASSPHRASE).expect("create profile fixture vault");
    for (i, (user, pass)) in entries.iter().enumerate() {
        vault
            .upsert(Profile {
                username: user.as_ref().into(),
                password: pass.as_ref().into(),
                uid: FIRST_UID + i as i32,
                settings: ProfileSettings::default(),
            })
            .expect("upsert profile fixture");
    }
    drop(vault);
    let vault =
        profile_vault::unlock_fixture(&path, PASSPHRASE).expect("unlock profile fixture vault");
    let profiles = entries
        .iter()
        .map(|(user, _)| {
            vault
                .get(user.as_ref())
                .expect("fixture profile exists")
                .clone()
        })
        .collect();
    drop(vault);
    std::fs::remove_dir_all(dir).expect("remove profile fixture dir");
    profiles
}

/// Mint `n` per-run usernames for a scenario's seed, arm `runner` with
/// them (so its per-frame hooks drive the minted slots), and return the
/// `(user, pass)` vault entries (password = user, the auto-registration
/// convention). The engine auto-registers unknown names, so a live twin
/// never logs into the shared `test` save; player saves accumulate under
/// the engine's `player/` dir — wipe it to reset.
pub fn mint_seed(runner: &mut ScenarioRunner, n: usize) -> Vec<(String, String)> {
    let names = host_play::mint_live_names(n);
    runner.set_live_names(&names);
    names.into_iter().map(|u| (u.clone(), u)).collect()
}

/// Engine + cache options for the local 274 endpoint.
pub fn options() -> PlayOptions {
    let engine_dir = std::env::var_os("ENGINE_DIR")
        .map(PathBuf::from)
        .expect("set ENGINE_DIR to the local engine root for live tests");
    PlayOptions {
        host: "127.0.0.1".into(),
        transport: host_play::Transport::Tcp,
        port: 43594,
        cache_dir: engine_dir
            .join("data/pack/client")
            .to_string_lossy()
            .into_owned(),
        lowmem: true,
        mainland: false,
    }
}

/// Poll `play` until `want` slots show `ingame && scene_state == 2` or the
/// timeout fires (then `fail`).
pub fn wait_ingame(play: &Play, want: usize, timeout: Duration, case: &str) {
    let deadline = Instant::now() + timeout;
    loop {
        let statuses = play.statuses();
        let ready = statuses
            .iter()
            .filter(|s| s.ingame && s.scene_state == 2)
            .count();
        if ready >= want {
            println!("PASS: {case}: {ready} slot(s) ingame with scene 2");
            return;
        }
        if Instant::now() >= deadline {
            fail(&format!(
                "{case}: {ready}/{want} slot(s) ingame scene 2 after {timeout:?}; \
                 statuses: {statuses:?}"
            ));
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// Poll until `want` slots show `!ingame` (clean IF logout) or `fail`.
pub fn wait_logged_out(play: &Play, want: usize, timeout: Duration, case: &str) {
    let deadline = Instant::now() + timeout;
    loop {
        let statuses = play.statuses();
        let out = statuses.iter().filter(|s| !s.ingame).count();
        if out >= want {
            println!("PASS: {case}: {out} slot(s) on the title after logout");
            return;
        }
        if Instant::now() >= deadline {
            fail(&format!(
                "{case}: {out}/{want} slot(s) left the game after {timeout:?}; \
                 statuses: {statuses:?}"
            ));
        }
        thread::sleep(Duration::from_millis(250));
    }
}
#[cfg(feature = "scenario-luau")]
pub mod file_scenario;
