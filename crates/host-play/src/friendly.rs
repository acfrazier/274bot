//! Wilderness friend-or-foe target configuration ([`FriendlyTargetConfig`]) and zero-allocation
//! sorted lookup set ([`FriendlySet`]) combining unlocked vault character names, Fleet external
//! friendly names, and active [`script::team::TeamHub`] roster teammates.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use api::snapshot::PlayerView;
use serde::{Deserialize, Deserializer, Serialize};

/// Top-level key in `panel-ui.json` holding [`FriendlyTargetConfig`].
pub const FRIENDLY_TARGETS_KEY: &str = "friendly_targets";

/// Maximum number of external friendly character names stored in [`FriendlyTargetConfig`].
pub const MAX_EXTRA_FRIENDLY_NAMES: usize = 128;

/// Maximum character count of one friendly player name.
pub const MAX_FRIENDLY_NAME_CHARS: usize = 32;

/// Validation error when adding an external friendly player name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FriendlyNameError {
    /// Name was empty or contained only whitespace/underscores.
    #[error("friendly player name cannot be empty")]
    Empty,
    /// Name exceeded [`MAX_FRIENDLY_NAME_CHARS`].
    #[error("friendly player name cannot exceed {MAX_FRIENDLY_NAME_CHARS} characters")]
    TooLong,
    /// List already holds [`MAX_EXTRA_FRIENDLY_NAMES`] entries.
    #[error("friendly player list cannot exceed {MAX_EXTRA_FRIENDLY_NAMES} names")]
    TooManyNames,
}

/// Persisted friend-or-foe combat lockout settings (`panel-ui.json` `friendly_targets`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FriendlyTargetConfig {
    /// When `true` (default), unlocked vault character names are hard-masked out of PvP targeting.
    pub treat_vault_profiles_as_friendly: bool,
    /// External friendly player names (normalized lowercase/trimmed).
    #[serde(deserialize_with = "deserialize_normalized_names")]
    pub extra_friendly_names: Vec<String>,
}

impl Default for FriendlyTargetConfig {
    fn default() -> Self {
        Self {
            treat_vault_profiles_as_friendly: true,
            extra_friendly_names: Vec::new(),
        }
    }
}

impl FriendlyTargetConfig {
    /// Build a normalized configuration from `treat_vault_profiles_as_friendly` and raw names.
    pub fn new<I, S>(treat_vault_profiles_as_friendly: bool, extra_names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            treat_vault_profiles_as_friendly,
            extra_friendly_names: normalize_name_list(extra_names),
        }
    }

    /// Whether unlocked vault profile character names are treated as friendly teammates.
    pub const fn treat_vault_profiles_as_friendly(&self) -> bool {
        self.treat_vault_profiles_as_friendly
    }

    /// Update whether unlocked vault profile character names are treated as friendly.
    pub fn set_treat_vault_profiles_as_friendly(&mut self, enabled: bool) {
        self.treat_vault_profiles_as_friendly = enabled;
    }

    /// Normalized (`trim` + lowercase) external friendly player names.
    pub fn extra_friendly_names(&self) -> &[String] {
        &self.extra_friendly_names
    }

    /// Normalize and insert `raw_name`. Returns `Ok(true)` if added, `Ok(false)` if already present.
    pub fn add_extra_friendly_name(&mut self, raw_name: &str) -> Result<bool, FriendlyNameError> {
        let Some(norm) = normalize_config_name(raw_name) else {
            return Err(FriendlyNameError::Empty);
        };
        if norm.chars().count() > MAX_FRIENDLY_NAME_CHARS {
            return Err(FriendlyNameError::TooLong);
        }
        if self
            .extra_friendly_names
            .iter()
            .any(|existing| same_friendly_identity(existing, &norm))
        {
            return Ok(false);
        }
        if self.extra_friendly_names.len() >= MAX_EXTRA_FRIENDLY_NAMES {
            return Err(FriendlyNameError::TooManyNames);
        }
        self.extra_friendly_names.push(norm);
        Ok(true)
    }

    /// Remove `raw_name` (matching normalized lowercase and space/underscore equivalence).
    pub fn remove_extra_friendly_name(&mut self, raw_name: &str) -> bool {
        let Some(target) = canonical_friendly_key(raw_name) else {
            return false;
        };
        let before = self.extra_friendly_names.len();
        self.extra_friendly_names
            .retain(|existing| !CanonicalFriendlyChars::eq_stored(&target, existing));
        self.extra_friendly_names.len() != before
    }
}

fn deserialize_normalized_names<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Vec::<String>::deserialize(deserializer)?;
    Ok(normalize_name_list(raw))
}

/// Normalize one external friendly name for config persistence (`trim` + lowercase, non-empty).
pub fn normalize_config_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(is_friendly_trim);
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_lowercase())
}

fn normalize_name_list<I, S>(names: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out: Vec<String> = Vec::new();
    for raw in names {
        let Some(norm) = normalize_config_name(raw.as_ref()) else {
            continue;
        };
        if norm.chars().count() > MAX_FRIENDLY_NAME_CHARS {
            continue;
        }
        if !out
            .iter()
            .any(|existing| same_friendly_identity(existing, &norm))
        {
            out.push(norm);
        }
        if out.len() >= MAX_EXTRA_FRIENDLY_NAMES {
            break;
        }
    }
    out
}

fn is_friendly_trim(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{a0}' || ch == '_'
}

fn is_friendly_sep(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{a0}' || ch == '_'
}

fn same_friendly_identity(a: &str, b: &str) -> bool {
    CanonicalFriendlyChars::new(a).eq(CanonicalFriendlyChars::new(b))
}

/// Stack-only iterator yielding canonical lowercase characters with `'_'` / `'\u{a0}'` / whitespace
/// folded to `' '` and leading/trailing separators stripped (`0` heap allocations).
struct CanonicalFriendlyChars<'a> {
    chars: std::str::Chars<'a>,
    pending_lower: Option<std::char::ToLowercase>,
}

impl<'a> CanonicalFriendlyChars<'a> {
    fn new(raw: &'a str) -> Self {
        let trimmed = raw.trim_matches(is_friendly_trim);
        Self {
            chars: trimmed.chars(),
            pending_lower: None,
        }
    }

    fn eq_stored(stored_canonical: &str, candidate_raw: &'a str) -> bool {
        stored_canonical.chars().eq(Self::new(candidate_raw))
    }
}

impl Iterator for CanonicalFriendlyChars<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        loop {
            if let Some(lower) = self.pending_lower.as_mut() {
                if let Some(ch) = lower.next() {
                    return Some(ch);
                }
                self.pending_lower = None;
            }
            let ch = self.chars.next()?;
            if is_friendly_sep(ch) {
                return Some(' ');
            }
            if ch.is_ascii() {
                return Some(ch.to_ascii_lowercase());
            }
            self.pending_lower = Some(ch.to_lowercase());
        }
    }
}

/// Materialize the canonical lookup key for storage in [`FriendlySet`].
pub fn canonical_friendly_key(raw: &str) -> Option<String> {
    let key: String = CanonicalFriendlyChars::new(raw).collect();
    (!key.is_empty()).then_some(key)
}

/// Immutable, sorted, zero-allocation-on-lookup set of friendly player identities.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FriendlySet {
    names: Arc<[String]>,
}

impl FriendlySet {
    /// Empty friendly set (no player locked out).
    pub fn empty() -> Self {
        Self {
            names: Arc::from([] as [String; 0]),
        }
    }

    /// Build a sorted, deduplicated [`FriendlySet`] from an iterator of raw names.
    pub fn from_names<I, S>(raw_names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut names: Vec<String> = raw_names
            .into_iter()
            .filter_map(|s| canonical_friendly_key(s.as_ref()))
            .collect();
        names.sort_unstable();
        names.dedup();
        Self {
            names: Arc::from(names),
        }
    }

    /// Combine unlocked vault character names (when `config.treat_vault_profiles_as_friendly`),
    /// `config.extra_friendly_names`, and active `TeamHub` roster members into one [`FriendlySet`].
    pub fn from_sources<'a>(
        config: &'a FriendlyTargetConfig,
        vault_profiles: &'a [String],
        team_members: &'a [String],
    ) -> Self {
        let vault_slice: &[String] = if config.treat_vault_profiles_as_friendly {
            vault_profiles
        } else {
            &[]
        };
        let iter = vault_slice
            .iter()
            .chain(config.extra_friendly_names.iter())
            .chain(team_members.iter())
            .map(String::as_str);
        Self::from_names(iter)
    }

    /// Zero-allocation $O(\log N)$ check whether `raw_name` matches any friendly player.
    pub fn contains(&self, raw_name: &str) -> bool {
        self.names
            .binary_search_by(|stored| stored.chars().cmp(CanonicalFriendlyChars::new(raw_name)))
            .is_ok()
    }

    /// Zero-allocation check whether remote `player` is in this friendly set.
    pub fn contains_player(&self, player: &PlayerView) -> bool {
        player
            .actor
            .name
            .as_deref()
            .is_some_and(|name| self.contains(name))
    }

    /// Number of distinct canonical friendly names in this set.
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// Whether this friendly set holds zero names.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Sorted canonical names in this set.
    pub fn as_slice(&self) -> &[String] {
        &self.names
    }
}

#[derive(Default)]
struct RegistryInner {
    vault_profiles: Vec<String>,
    fallback_config: FriendlyTargetConfig,
}

/// Thread-safe registry shared by [`crate::Play`] and its slot threads to build per-slot
/// [`FriendlySet`]s and hold the active [`crate::CombatEnginePreference`] behind an independent
/// leaf lock.
#[derive(Default)]
pub(crate) struct FriendlyRegistry {
    inner: Mutex<RegistryInner>,
    generation: AtomicU64,
    pub(crate) combat_engine: crate::combat_engine::CombatEngineRegistry,
}
impl FriendlyRegistry {
    #[cfg(feature = "neural-combat")]
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(crate) fn set_vault_profiles<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        let mut next: Vec<String> = names
            .into_iter()
            .filter_map(canonical_friendly_key)
            .collect();
        next.sort_unstable();
        next.dedup();
        let mut guard = self.inner.lock().expect("friendly registry mutex poisoned");
        if guard.vault_profiles != next {
            guard.vault_profiles = next;
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) fn remember_vault_profile(&self, username: &str) {
        let Some(key) = canonical_friendly_key(username) else {
            return;
        };
        let mut guard = self.inner.lock().expect("friendly registry mutex poisoned");
        if let Err(pos) = guard.vault_profiles.binary_search(&key) {
            guard.vault_profiles.insert(pos, key);
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) fn set_fallback_config(&self, config: FriendlyTargetConfig) {
        let mut guard = self.inner.lock().expect("friendly registry mutex poisoned");
        if guard.fallback_config != config {
            guard.fallback_config = config;
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) fn fallback_config(&self) -> FriendlyTargetConfig {
        self.inner
            .lock()
            .expect("friendly registry mutex poisoned")
            .fallback_config
            .clone()
    }

    pub(crate) fn build_set(
        &self,
        override_config: Option<&FriendlyTargetConfig>,
        team_members: &[String],
    ) -> FriendlySet {
        let guard = self.inner.lock().expect("friendly registry mutex poisoned");
        let cfg = override_config.unwrap_or(&guard.fallback_config);
        FriendlySet::from_sources(cfg, &guard.vault_profiles, team_members)
    }
}

impl crate::Play {
    /// Update the unlocked vault character names included in [`FriendlySet`] when
    /// `treat_vault_profiles_as_friendly` is enabled.
    pub fn set_vault_profile_names<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        self.scripting.friendly.set_vault_profiles(names);
    }

    /// Override the fallback [`FriendlyTargetConfig`] when no preferences store is bound.
    pub fn set_friendly_target_config(&self, config: FriendlyTargetConfig) {
        self.scripting.friendly.set_fallback_config(config);
    }

    /// Return the active [`FriendlyTargetConfig`] (projected from durable preferences when bound,
    /// falling back to the registry's default/override configuration).
    pub fn friendly_target_config(&self) -> FriendlyTargetConfig {
        if let Some(preferences) = self.nav.walk_globals_store.as_ref() {
            if let Ok(cfg) = preferences.friendly_targets() {
                return cfg;
            }
        }
        self.scripting.friendly.fallback_config()
    }

    /// Materialize the zero-alloc-lookup [`FriendlySet`] for `account`, combining unlocked vault
    /// profiles (when enabled), Fleet `extra_friendly_names`, and active `TeamHub` roster members.
    pub fn friendly_set_for_slot(&self, account: &str) -> FriendlySet {
        let team_members = self
            .scripting
            .teams
            .roster_members(account)
            .unwrap_or_default();
        let store_cfg = self
            .nav
            .walk_globals_store
            .as_ref()
            .and_then(|prefs| prefs.friendly_targets().ok());
        self.scripting
            .friendly
            .build_set(store_cfg.as_ref(), &team_members)
    }
}
