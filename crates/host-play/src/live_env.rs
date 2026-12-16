//! Unified environment for the live cells.
//!
//! One [`LiveEnv`] resolves engine ports, content paths, account prefixes and
//! the evidence root from canonical `BOT_*` names, with backward-compatible
//! `WORLD_*` / `GATHERER_*` / legacy aliases and Engine A defaults. Unset
//! optional settings stay `None` (or a filesystem auto-check) instead of
//! failing, so native compiled tests never need operator ceremony.

use std::path::PathBuf;

const DEFAULT_GAME_PORT: u16 = 44_594;
const DEFAULT_HTTP_PORT: u16 = 1_080;
const DEFAULT_NAME_PREFIX: &str = "lv";
const DEFAULT_PARTNER_NAME_PREFIX: &str = "lp";
const DEFAULT_SERVER_PROFILE: &str = "local-289";
const DEFAULT_EVIDENCE_DIR: &str = "274bot-live-evidence";

const GAME_PORT_NAMES: &[&str] = &["BOT_GAME_PORT", "WORLD_GAME_PORT", "GATHERER_GAME_PORT"];
const HTTP_PORT_NAMES: &[&str] = &["BOT_HTTP_PORT", "WORLD_HTTP_PORT", "GATHERER_HTTP_PORT"];
const NAV_PACK_NAMES: &[&str] = &[
    "BOT_NAV_PACK",
    "WORLD_NAV_PACK",
    "NAV_PACK",
    "GATHERER_NAV_PACK",
];
const ENGINE_DIR_NAMES: &[&str] = &[
    "BOT_ENGINE_DIR",
    "ENGINE_DIR",
    "WORLD_ENGINE_DIR",
    "GATHERER_ENGINE_DIR",
    "BOT_SERVER_ROOT",
];
const CACHE_DIR_NAMES: &[&str] = &["BOT_CACHE_DIR"];
const EVIDENCE_DIR_NAMES: &[&str] = &["BOT_EVIDENCE_DIR", "LIVE_EVIDENCE_DIR"];
const CATALOG_ROOT_NAMES: &[&str] = &["CATALOG_ROOT", "RS2B0T"];
const NAME_PREFIX_NAMES: &[&str] = &["BOT_LIVE_NAME_PREFIX"];
const PARTNER_NAME_PREFIX_NAMES: &[&str] = &["BOT_LIVE_PARTNER_NAME_PREFIX"];
const SERVER_PROFILE_NAMES: &[&str] = &["BOT_SERVER_PROFILE"];

/// Resolved settings for one live cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveEnv {
    pub game_port: u16,
    pub http_port: u16,
    pub nav_pack: PathBuf,
    pub engine_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub evidence_dir: PathBuf,
    pub catalog_root: Option<PathBuf>,
    pub name_prefix: String,
    pub partner_name_prefix: String,
    pub server_profile: String,
}

impl LiveEnv {
    /// Resolve every setting from the process environment, with fallback
    /// aliases and Engine A defaults. Optional settings stay `None` rather
    /// than failing.
    pub fn from_env() -> Self {
        Self::resolve(|name| std::env::var(name).ok())
    }

    fn resolve<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let home = lookup("ISOHOME_REAL_HOME").or_else(|| lookup("HOME"));
        Self {
            game_port: env_u16(&lookup, GAME_PORT_NAMES).unwrap_or(DEFAULT_GAME_PORT),
            http_port: env_u16(&lookup, HTTP_PORT_NAMES).unwrap_or(DEFAULT_HTTP_PORT),
            nav_pack: env_path(&lookup, NAV_PACK_NAMES).unwrap_or_else(crate::default_pack_path),
            engine_dir: env_path(&lookup, ENGINE_DIR_NAMES).or_else(|| auto_engine_dir(&home)),
            cache_dir: env_path(&lookup, CACHE_DIR_NAMES).or_else(|| auto_cache_dir(&home)),
            evidence_dir: env_path(&lookup, EVIDENCE_DIR_NAMES)
                .unwrap_or_else(|| std::env::temp_dir().join(DEFAULT_EVIDENCE_DIR)),
            catalog_root: env_path(&lookup, CATALOG_ROOT_NAMES),
            name_prefix: env_string(&lookup, NAME_PREFIX_NAMES)
                .unwrap_or_else(|| DEFAULT_NAME_PREFIX.to_owned()),
            partner_name_prefix: env_string(&lookup, PARTNER_NAME_PREFIX_NAMES)
                .unwrap_or_else(|| DEFAULT_PARTNER_NAME_PREFIX.to_owned()),
            server_profile: env_string(&lookup, SERVER_PROFILE_NAMES)
                .unwrap_or_else(|| DEFAULT_SERVER_PROFILE.to_owned()),
        }
    }
}

fn env_string<F>(lookup: &F, names: &[&str]) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    names
        .iter()
        .find_map(|name| lookup(name))
        .filter(|v| !v.is_empty())
}

fn env_path<F>(lookup: &F, names: &[&str]) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    env_string(lookup, names).map(PathBuf::from)
}

fn env_u16<F>(lookup: &F, names: &[&str]) -> Option<u16>
where
    F: Fn(&str) -> Option<String>,
{
    names.iter().find_map(|name| parse_u16(name, lookup))
}

fn parse_u16<F>(name: &str, lookup: &F) -> Option<u16>
where
    F: Fn(&str) -> Option<String>,
{
    lookup(name)
        .filter(|value| !value.is_empty())
        .and_then(|value| value.parse().ok())
}

fn auto_engine_dir(home: &Option<String>) -> Option<PathBuf> {
    auto_dir(home, &["experiments", "lostcity-289", "engine"]).filter(|p| p.is_dir())
}

fn auto_cache_dir(home: &Option<String>) -> Option<PathBuf> {
    auto_dir(home, &[".274bot", "cache"]).filter(|p| p.is_dir())
}

fn auto_dir(home: &Option<String>, parts: &[&str]) -> Option<PathBuf> {
    let home = home.as_deref()?;
    let mut path = PathBuf::from(home);
    for part in parts {
        path.push(part);
    }
    Some(path)
}

#[cfg(test)]
#[path = "live_env_tests.rs"]
mod tests;
