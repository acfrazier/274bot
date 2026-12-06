//! Synthetic test fixtures for revision game data (see `native.rs`).

use super::*;

/// Minimal revision-289 data for synthetic slot tests that do not read game facts.
#[cfg(any(test, feature = "test-hooks"))]
pub fn minimal_selected_data_for_test() -> Arc<SelectedGameData> {
    static SELECTED: LazyLock<Arc<SelectedGameData>> = LazyLock::new(|| {
        let selected = serde_json::from_str(
            r#"{"schema_version":5,"revision":289,"items":[],"consumption":[],"pickpocket":[]}"#,
        )
        .expect("minimal selected game data fixture");
        Arc::new(selected)
    });
    Arc::clone(&SELECTED)
}

/// Check the generated source for a real revision-data test before loading it.
#[cfg(any(test, feature = "test-hooks"))]
#[cfg_attr(
    not(test),
    expect(
        clippy::disallowed_macros,
        reason = "the hosted-skip notice of a test-hook helper goes to stderr, as libtest output does"
    )
)]
pub fn has_local_game_data_for_test(revision: ClientRevision) -> bool {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../api/data/game-data")
        .join(format!("{}.json", revision.as_i32()));
    let path = path.to_string_lossy();
    let description = format!("R{} game data", revision.as_i32());
    if revision == ClientRevision::R377 {
        if api::test_support::local_asset_path_377("", &path, &description).is_none() {
            return false;
        }
        match api::game_data::for_revision(revision) {
            Ok(_) => true,
            Err(api::game_data::GameDataError::LocalDataUnavailable) => {
                eprintln!("Skipping R377 tests: optional local game data was not embedded");
                false
            }
            Err(error) => panic!("load {description}: {error}"),
        }
    } else {
        api::test_support::local_asset_path("", &path, &description).is_some()
    }
}

#[cfg(any(test, feature = "test-hooks"))]
#[macro_export]
macro_rules! require_local_game_data_for_test {
    ($revision:expr) => {
        if !$crate::native::has_local_game_data_for_test($revision) {
            return;
        }
    };
}

