//! Isolated live account profiles and the encrypted vaults they boot with.
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{FixtureIdentity, LiveProfiles};

impl LiveProfiles {
    /// Mint isolated credentials and a fresh passphrase for one live boot.
    pub fn mint(count: usize) -> Self {
        let names = mint_names(count);
        let entries = mint_entries(&names);
        let passphrase = vault_passphrase();
        Self {
            names,
            entries,
            passphrase,
        }
    }
    /// Prepare fixed null-raster test accounts for a headed boot.
    pub fn null_raster() -> Self {
        Self::from_entries(null_raster_entries())
    }

    /// Prepare stress-wall accounts for a headed boot.
    pub fn stress(count: usize) -> Self {
        Self::from_entries(stress_entries(count))
    }

    fn from_entries(entries: Vec<(String, String)>) -> Self {
        let names = entries.iter().map(|(name, _)| name.clone()).collect();
        Self {
            names,
            entries,
            passphrase: vault_passphrase(),
        }
    }

    /// Build isolated live profiles from caller-selected account names.
    ///
    /// Scenario-file roles choose their own account cohort, including any
    /// explicitly opted-in fresh prefixes. Their generated passwords stay
    /// paired with those names in the encrypted vault.
    pub fn from_live_entries(entries: Vec<(String, String)>) -> Self {
        Self::from_entries(entries)
    }

    /// Create a panel live vault with role-specific Guardian Fight policies
    /// in `core`'s state root, bound to `server` (see [`panel_live_vault`]).
    pub fn panel_vault_with_fight<Io>(
        &self,
        core: &crate::OperatorSession<Io>,
        server: &str,
        uid_base: i32,
        auto_login: bool,
        fight: &[&str],
    ) -> Result<PathBuf, String> {
        panel_live_vault_with_fight(
            core,
            server,
            &LiveVault {
                entries: &self.entries,
                uid_base,
                passphrase: &self.passphrase,
                auto_login,
                fight,
            },
        )
    }

    /// Take the credentials and secret from an offline fixture identity.
    pub fn from_fixture_identity(identity: FixtureIdentity) -> Self {
        let identity = identity.0;
        Self {
            names: identity.usernames(),
            entries: identity.entries(),
            passphrase: identity.vault_passphrase.clone(),
        }
    }

    /// The isolated profile names in their prepared order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The profile credentials used to create the encrypted vault.
    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }

    /// The passphrase for the encrypted vault.
    pub fn passphrase(&self) -> &str {
        &self.passphrase
    }

    /// Consume the profile data for offline fixture identity generation.
    pub fn into_fixture_parts(self) -> (Vec<String>, Vec<(String, String)>, String) {
        (self.names, self.entries, self.passphrase)
    }

    /// Create a panel live vault with the requested UID base and login mode
    /// (see [`panel_live_vault`]).
    pub fn panel_vault<Io>(
        &self,
        core: &crate::OperatorSession<Io>,
        server: &str,
        uid_base: i32,
        auto_login: bool,
    ) -> Result<PathBuf, String> {
        panel_live_vault(
            core,
            server,
            &self.entries,
            uid_base,
            &self.passphrase,
            auto_login,
        )
    }

    /// Create the TUI live vault (see [`panel_live_vault`]).
    pub fn tui_vault<Io>(
        &self,
        core: &crate::OperatorSession<Io>,
        server: &str,
        fight: &[&str],
    ) -> Result<PathBuf, String> {
        tui_live_vault(core, server, &self.entries, &self.passphrase, fight)
    }
}

/// Render a raw profile name in the screen-name form used by live scripts.
pub fn screen_name(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut capitalize = true;
    for character in input.chars() {
        if character == '_' {
            output.push(' ');
            capitalize = true;
        } else {
            output.push(if capitalize && character.is_ascii_lowercase() {
                character.to_ascii_uppercase()
            } else {
                character
            });
            capitalize = false;
        }
    }
    output
}

#[cfg(feature = "js")]
/// Resolve a registered checked-in live file fixture and its identity stem.
pub fn live_file_fixture(name: &str) -> Option<(PathBuf, String)> {
    Some((
        script_js::live_file_fixture_path(name)?,
        script_js::live_file_fixture_stem(name)?.to_string(),
    ))
}
/// Mint live account names without exposing the host-play helper crate.
fn mint_names(count: usize) -> Vec<String> {
    host::mint_live_names(count)
}

/// Mint passwords for the supplied isolated account names.
fn mint_entries(names: &[String]) -> Vec<(String, String)> {
    host::mint_live_entries(names)
}

/// Mint the passphrase for an ephemeral live vault.
fn vault_passphrase() -> String {
    host::live_vault_passphrase()
}

/// Return the normal live password for one isolated account name.
pub fn profile_password(name: &str) -> String {
    host::profile_password(name)
}

/// Create the panel's null-raster account entries.
pub fn null_raster_entries() -> Vec<(String, String)> {
    ["test", "test2"]
        .into_iter()
        .map(|name| (name.to_string(), profile_password(name)))
        .collect()
}

/// Create the panel's stress-wall account entries.
pub fn stress_entries(count: usize) -> Vec<(String, String)> {
    (0..count.max(1))
        .map(|index| {
            let name = format!("s{index:02}");
            (name.clone(), profile_password(&name))
        })
        .collect()
}

/// Create a panel live vault with a caller-selected UID base: a new
/// credential-only vault in a throwaway directory, made and filled through
/// the product's create and profile-write paths over `core`'s state root.
/// `server` is the server profile the run's launch binds its vault to. The
/// root must not have a vault bound for `server` yet (a live run gets a
/// fresh isolated root); otherwise the create is refused.
pub fn panel_live_vault<Io>(
    core: &crate::OperatorSession<Io>,
    server: &str,
    entries: &[(String, String)],
    uid_base: i32,
    passphrase: &str,
    auto_login: bool,
) -> Result<PathBuf, String> {
    panel_live_vault_with_fight(
        core,
        server,
        &LiveVault {
            entries,
            uid_base,
            passphrase,
            auto_login,
            fight: &[],
        },
    )
}

/// [`panel_live_vault`] with optional Guardian Fight policies.
pub fn panel_live_vault_with_fight<Io>(
    core: &crate::OperatorSession<Io>,
    server: &str,
    spec: &LiveVault<'_>,
) -> Result<PathBuf, String> {
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let dir = format!(
        "274bot-panel-live-{}-{}-{}-{serial}",
        std::process::id(),
        spec.entries.len(),
        spec.uid_base
    );
    create_live_vault(core, server, &dir, spec)
}

/// Create the TUI's live vault (see [`panel_live_vault`]).
fn tui_live_vault<Io>(
    core: &crate::OperatorSession<Io>,
    server: &str,
    entries: &[(String, String)],
    passphrase: &str,
    fight: &[&str],
) -> Result<PathBuf, String> {
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let dir = format!(
        "274bot-tui-live-{}-{}-{serial}",
        std::process::id(),
        entries.len()
    );
    let spec = LiveVault {
        entries,
        uid_base: 274_000_001,
        passphrase,
        auto_login: true,
        fight,
    };
    create_live_vault(core, server, &dir, &spec)
}

/// The accounts and settings of one live vault.
pub struct LiveVault<'a> {
    /// The profile credentials used to create the encrypted vault.
    pub entries: &'a [(String, String)],
    /// The first profile's UID; later profiles follow in order.
    pub uid_base: i32,
    /// The passphrase for the encrypted vault.
    pub passphrase: &'a str,
    /// The profiles start logged in.
    pub auto_login: bool,
    /// Optional Guardian Fight policies.
    pub fight: &'a [&'a str],
}

fn live_vault_changes(spec: &LiveVault<'_>) -> Vec<vault::VaultChange> {
    use vault::{Profile, ProfileSettings, RandomEventPolicy, VaultChange};
    spec.entries
        .iter()
        .enumerate()
        .map(|(index, (username, password))| {
            let mut settings = ProfileSettings {
                auto_login: spec.auto_login,
                ..ProfileSettings::default()
            };
            for event in spec.fight {
                settings.set_random_event_policy(event, RandomEventPolicy::Fight);
            }
            VaultChange::Upsert(Box::new(Profile {
                username: username.clone(),
                password: password.clone().into(),
                uid: spec.uid_base + index as i32,
                settings,
            }))
        })
        .collect()
}

fn create_live_vault<Io>(
    core: &crate::OperatorSession<Io>,
    server: &str,
    dir: &str,
    spec: &LiveVault<'_>,
) -> Result<PathBuf, String> {
    use host::profile_vault::{create, ProfileStore, VaultTarget};

    let service = core
        .local_state()
        .cloned()
        .ok_or("live vault: the saved state is not open")?;
    let dir = std::env::temp_dir().join(dir);
    std::fs::create_dir_all(&dir).map_err(|error| format!("live vault: {error}"))?;
    let path = dir.join("vault");
    if path.exists() {
        std::fs::remove_file(&path).map_err(|error| format!("live vault: {error}"))?;
    }
    let target = VaultTarget::new(server, &path).map_err(|error| format!("live vault: {error}"))?;
    let vault = create(&service, &target, spec.passphrase)
        .map_err(|error| format!("live vault: {error}"))?;
    let changes = live_vault_changes(spec);
    ProfileStore::joined(vault.store(), service)
        .commit(&changes)
        .map_err(|error| format!("live vault: {error}"))?;
    Ok(path)
}
