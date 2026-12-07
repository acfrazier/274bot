//! Sibling tests for the local game-data asset resolvers in
//! `local_asset_path.rs` and `local_asset_path_377.rs`.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::panic;
use std::path::PathBuf;
use std::sync::Mutex;

use super::local_asset_path::{local_asset_path, truthy_value};
use super::local_asset_path_377::local_asset_path_377;

/// The resolver tests mutate process-wide environment variables, so they run one at a time.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sets `key` for as long as the returned guard lives, then restores the previous value.
struct EnvVar {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvVar {
    fn set(key: &'static str, value: impl AsRef<OsStr>) -> Self {
        let previous = env::var_os(key);
        env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvVar {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => env::set_var(self.key, value),
            None => env::remove_var(self.key),
        }
    }
}

fn unique_temp_file(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the system clock is set")
        .as_nanos();
    let mut path = env::temp_dir();
    path.push(format!(
        "274bot-local-asset-{tag}-{}-{nanos}",
        std::process::id()
    ));
    path
}

fn write_asset(tag: &str) -> PathBuf {
    let path = unique_temp_file(tag);
    fs::write(&path, b"{}").expect("writing the temporary asset");
    path
}

#[test]
fn truthy_values_accept_the_switch_spellings() {
    for value in [
        "1", "true", "TRUE", "True", "yes", "YES", "YeS", " 1 ", " TRUE ",
    ] {
        assert!(
            truthy_value(OsStr::new(value)),
            "{value:?} should be truthy"
        );
    }
}

#[test]
fn truthy_values_reject_every_other_spelling() {
    for value in ["", " ", "0", " 0 ", "false", "no", "off", "2", "truex"] {
        assert!(
            !truthy_value(OsStr::new(value)),
            "{value:?} should not be truthy"
        );
    }
}

#[test]
fn no_local_game_data_skips_the_default_path_even_when_it_exists() {
    let _lock = lock_env();
    let asset = write_asset("default-exists");
    let _no_data = EnvVar::set("BOT_NO_LOCAL_GAME_DATA", "1");

    let resolved = local_asset_path(
        "",
        asset.to_str().expect("a UTF-8 temp path"),
        "the test asset",
    );

    fs::remove_file(&asset).expect("removing the temporary asset");
    assert_eq!(resolved, None);
}

#[test]
fn no_local_game_data_still_resolves_an_explicit_env_key() {
    let _lock = lock_env();
    let asset = write_asset("explicit-exists");
    let _no_data = EnvVar::set("BOT_NO_LOCAL_GAME_DATA", "1");
    let _key = EnvVar::set("BOT_TEST_LOCAL_ASSET", &asset);

    let resolved = local_asset_path(
        "BOT_TEST_LOCAL_ASSET",
        "unused-default.json",
        "the test asset",
    );

    fs::remove_file(&asset).expect("removing the temporary asset");
    assert_eq!(resolved, Some(asset));
}

#[test]
fn no_local_game_data_panics_on_a_missing_explicit_env_key() {
    let _lock = lock_env();
    let _no_data = EnvVar::set("BOT_NO_LOCAL_GAME_DATA", "1");
    let _hosted = EnvVar::set("GITHUB_ACTIONS", "false");
    let _key = EnvVar::set("BOT_TEST_LOCAL_ASSET", unique_temp_file("explicit-missing"));

    let outcome = panic::catch_unwind(|| {
        local_asset_path(
            "BOT_TEST_LOCAL_ASSET",
            "unused-default.json",
            "the test asset",
        )
    });

    assert!(
        outcome.is_err(),
        "a missing explicit asset must panic off hosted CI"
    );
}

#[test]
fn no_local_game_data_skips_the_377_default_path_even_when_it_exists() {
    let _lock = lock_env();
    let asset = write_asset("377-default-exists");
    let _no_data = EnvVar::set("BOT_NO_LOCAL_GAME_DATA", "1");

    let resolved = local_asset_path_377(
        "",
        asset.to_str().expect("a UTF-8 temp path"),
        "the test asset",
    );

    fs::remove_file(&asset).expect("removing the temporary asset");
    assert_eq!(resolved, None);
}

#[test]
fn no_local_game_data_still_resolves_an_explicit_377_env_key() {
    let _lock = lock_env();
    let asset = write_asset("377-explicit-exists");
    let _no_data = EnvVar::set("BOT_NO_LOCAL_GAME_DATA", "1");
    let _key = EnvVar::set("BOT_TEST_LOCAL_377_ASSET", &asset);

    let resolved = local_asset_path_377(
        "BOT_TEST_LOCAL_377_ASSET",
        "unused-default.json",
        "the test asset",
    );

    fs::remove_file(&asset).expect("removing the temporary asset");
    assert_eq!(resolved, Some(asset));
}

#[test]
fn no_local_game_data_panics_on_a_missing_explicit_377_env_key() {
    let _lock = lock_env();
    let _no_data = EnvVar::set("BOT_NO_LOCAL_GAME_DATA", "1");
    let _hosted = EnvVar::set("GITHUB_ACTIONS", "false");
    let _key = EnvVar::set(
        "BOT_TEST_LOCAL_377_ASSET",
        unique_temp_file("377-explicit-missing"),
    );

    let outcome = panic::catch_unwind(|| {
        local_asset_path_377(
            "BOT_TEST_LOCAL_377_ASSET",
            "unused-default.json",
            "the test asset",
        )
    });

    assert!(
        outcome.is_err(),
        "a missing explicit 377 asset must panic off hosted CI"
    );
}
