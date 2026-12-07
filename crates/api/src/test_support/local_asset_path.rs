use std::env;
use std::ffi::OsStr;
use std::path::PathBuf;

/// Resolve an optional local-only test asset. Missing paths are skippable only
/// in hosted GitHub Actions or under `BOT_NO_LOCAL_GAME_DATA`; local builds
/// fail with actionable guidance.
///
/// An explicitly set `env_key` always resolves, even under
/// `BOT_NO_LOCAL_GAME_DATA`; the switch only suppresses the `default_path`
/// fallback, matching hosted CI, where generated in-tree game data is absent.
pub fn local_asset_path(env_key: &str, default_path: &str, description: &str) -> Option<PathBuf> {
    let configured = (!env_key.is_empty())
        .then(|| env::var_os(env_key))
        .flatten()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let path = if let Some(path) = configured {
        Some(path)
    } else if no_local_game_data() {
        eprintln!("Skipping {description}: local game data is disabled (BOT_NO_LOCAL_GAME_DATA)");
        return None;
    } else {
        (!default_path.is_empty()).then(|| PathBuf::from(default_path))
    };

    if path.as_ref().is_some_and(|path| path.exists()) {
        return path;
    }

    let missing = match (&path, env_key.is_empty()) {
        (Some(path), _) => format!("{} at {}", description, path.display()),
        (None, false) => format!("{} (set {env_key})", description),
        (None, true) => description.to_owned(),
    };
    if env::var_os("GITHUB_ACTIONS").as_deref() == Some(OsStr::new("true")) {
        eprintln!("Skipping {missing}: local asset is unavailable (GITHUB_ACTIONS=true)");
        None
    } else {
        panic!("missing {missing}; generate local assets with `python tools/local-data/build.py`")
    }
}

/// True when `key` is set to one of the accepted truthy values.
pub fn truthy(key: &str) -> bool {
    env::var_os(key).is_some_and(|value| truthy_value(&value))
}

/// The accepted truthy values for the `BOT_*` switches, matched ignoring case
/// and surrounding whitespace.
pub fn truthy_value(value: &OsStr) -> bool {
    matches!(
        value.to_string_lossy().trim().to_ascii_lowercase().as_ref(),
        "1" | "true" | "yes"
    )
}

/// True when local game-data assets are switched off for this build or run.
pub fn no_local_game_data() -> bool {
    truthy("BOT_NO_LOCAL_GAME_DATA")
}
