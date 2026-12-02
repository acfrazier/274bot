//! Shared live-harness helpers for the `e2e` tests.
//!
//! Every test is `#[ignore]` and additionally returns early unless `LIVE=1`,
//! so the default `cargo test` (and even `-- --ignored` without the env
//! var) stays green with no engine running. With `LIVE=1` against the local
//! engine a failure prints `FAIL: ...` and exits 1 (rs2b0t e2e style).

use std::thread;
use std::time::{Duration, Instant};

use host_play::Play;
use vault::{Profile, ProfileSettings};

/// rs2b0t-style harness failure: print and exit 1.
pub fn fail(msg: &str) -> ! {
    eprintln!("FAIL: {msg}");
    std::process::exit(1);
}

/// `LIVE=1` gates the ignored tests.
pub fn live() -> bool {
    std::env::var("LIVE").as_deref() == Ok("1")
}

/// Build the account list for the cache smoke; the engine auto-registers unknown accounts.
pub fn profiles(entries: &[(&str, &str)]) -> Vec<Profile> {
    entries
        .iter()
        .enumerate()
        .map(|(i, (user, pass))| Profile {
            username: (*user).into(),
            password: (*pass).into(),
            uid: host_play::profile_vault::FIRST_UID + i as i32,
            settings: ProfileSettings::default(),
        })
        .collect()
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
