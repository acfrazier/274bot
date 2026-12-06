//! Process-unique live account names and passphrases, and the profile
//! password a freshly minted account is created with.

use rand_core::{OsRng, RngCore};
use std::sync::atomic::Ordering;

/// Mint a login password accepted by the game protocol.
pub fn mint_game_password() -> String {
    const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut password = String::with_capacity(20);
    let mut random = [0u8; 32];
    while password.len() < 20 {
        OsRng.fill_bytes(&mut random);
        for byte in random {
            if byte >= 252 {
                continue;
            }
            password.push(ALPHABET[(byte % 36) as usize] as char);
            if password.len() == 20 {
                break;
            }
        }
    }
    password
}

/// Mint a high-entropy passphrase for an ephemeral vault.
pub fn mint_vault_passphrase() -> String {
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    let mut passphrase = String::with_capacity(48);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(passphrase, "{byte:02x}").expect("writing to String");
    }
    passphrase
}

/// Environment override for the minted-name prefix (default `live`), so
/// concurrent harness owners can tell their accounts apart in engine logs.
pub(crate) const LIVE_NAME_PREFIX_ENV: &str = "BOT_LIVE_NAME_PREFIX";

const DEFAULT_LIVE_NAME_PREFIX: &str = "live";

/// Check a minted-name prefix's length: 1–4 bytes. Capping it at the
/// default's length keeps the random token at least as long as the
/// default's, so a long prefix can't shrink the token until runs collide
/// and silently reuse an old save. Characters aren't checked here: the
/// engine rejects a name it can't use at login, which fails the run loudly.
pub(crate) fn parse_live_name_prefix(raw: Option<&str>) -> Result<&str, String> {
    let Some(prefix) = raw else {
        return Ok(DEFAULT_LIVE_NAME_PREFIX);
    };
    if (1..=DEFAULT_LIVE_NAME_PREFIX.len()).contains(&prefix.len()) {
        Ok(prefix)
    } else {
        Err(format!(
            "{LIVE_NAME_PREFIX_ENV} must be 1-4 characters, got {prefix:?}"
        ))
    }
}

/// Mint `n` per-run usernames for a live boot (`<prefix><token>_<i>`, prefix
/// `live` unless `BOT_LIVE_NAME_PREFIX` is set). The engine auto-registers
/// unknown names, so a minted name logs into a fresh save instead of the
/// shared `test` account. The engine enforces the classic 12-character
/// username limit. A randomly seeded counter keeps consecutive runs
/// distinct; its low base-36 digits fill the remaining budget without
/// truncating away the changing part of the counter. Player saves
/// accumulate under the engine's `player/` dir — wipe it to reset.
///
/// Panics if the override is set but invalid: it's a harness setting, and
/// silently minting `live` names would defeat it.
pub fn mint_live_names(n: usize) -> Vec<String> {
    static PREFIX: std::sync::LazyLock<String> = std::sync::LazyLock::new(live_name_prefix);
    mint_live_names_with(&PREFIX, n)
}

/// The `BOT_LIVE_NAME_PREFIX` override, or the default prefix, read once per process.
fn live_name_prefix() -> String {
    let raw = std::env::var(LIVE_NAME_PREFIX_ENV).ok();
    parse_live_name_prefix(raw.as_deref())
        .unwrap_or_else(|e| panic!("{e}"))
        .to_owned()
}

pub(crate) fn mint_live_names_with(prefix: &str, n: usize) -> Vec<String> {
    static NEXT: std::sync::OnceLock<std::sync::atomic::AtomicU64> = std::sync::OnceLock::new();
    let mut nonce = NEXT
        .get_or_init(|| std::sync::atomic::AtomicU64::new(OsRng.next_u64()))
        .fetch_add(1, Ordering::Relaxed);
    let slot_digits = n.saturating_sub(1).max(1).to_string().len();
    let max_token = 12usize
        .saturating_sub(prefix.len() + 1 + slot_digits)
        .max(1);
    let mut token = vec![b'0'; max_token];
    for digit in token.iter_mut().rev() {
        *digit = b"0123456789abcdefghijklmnopqrstuvwxyz"[(nonce % 36) as usize];
        nonce /= 36;
    }
    let token = String::from_utf8(token).expect("base-36 token is ASCII");
    (0..n).map(|i| format!("{prefix}{token}_{i}")).collect()
}

/// Profile login password for a freshly minted account.
pub fn profile_password(_username: &str) -> String {
    mint_game_password()
}

/// Ephemeral live-vault passphrase, fresh for every run.
pub fn live_vault_passphrase() -> String {
    mint_vault_passphrase()
}

/// `(username, password)` pairs for a live boot from minted names.
pub fn mint_live_entries(names: &[String]) -> Vec<(String, String)> {
    names
        .iter()
        .map(|username| (username.clone(), mint_game_password()))
        .collect()
}
