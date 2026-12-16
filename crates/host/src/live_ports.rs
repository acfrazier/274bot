//! Engine ports for the LIVE cells.
//!
//! Ports resolve through [`crate::live_env::LiveEnv`], which accepts the
//! canonical `BOT_GAME_PORT` / `BOT_HTTP_PORT` names with the `WORLD_*` and
//! `GATHERER_*` aliases and Engine A defaults. The helpers below keep the
//! existing call sites working unchanged.

use std::path::PathBuf;

use crate::live_env::LiveEnv;

/// A `u16` port from `name`, or `default` when it is unset or invalid.
pub fn env_port(name: &str, default: u16) -> u16 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn parse_required_port(name: &str, value: Option<&str>) -> Result<u16, String> {
    let value = value.ok_or_else(|| format!("{name} is required"))?;
    value
        .parse()
        .map_err(|_| format!("{name} must be a valid u16 port, got {value:?}"))
}

/// A configured `u16` port from `name`; missing or invalid values are errors.
pub fn required_port(name: &str) -> Result<u16, String> {
    let value = std::env::var(name).ok();
    parse_required_port(name, value.as_deref())
}

/// The game port: `BOT_GAME_PORT` -> `WORLD_GAME_PORT` -> `GATHERER_GAME_PORT`,
/// defaulting to Engine A's 44594.
pub fn game_port() -> u16 {
    LiveEnv::from_env().game_port
}

/// The asset (HTTP) port: `BOT_HTTP_PORT` -> `WORLD_HTTP_PORT` ->
/// `GATHERER_HTTP_PORT`, defaulting to Engine A's 1080.
pub fn http_port() -> u16 {
    LiveEnv::from_env().http_port
}

/// The navigation pack: `BOT_NAV_PACK` -> `WORLD_NAV_PACK` -> `NAV_PACK` ->
/// `GATHERER_NAV_PACK`, defaulting to [`crate::default_pack_path`].
pub fn nav_pack() -> PathBuf {
    LiveEnv::from_env().nav_pack
}
