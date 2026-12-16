//! Shared non-blocking server-roster editor state and form parsers for both
//! frontends (S9e, C6 parity).
//!
//! Every mutation flows through [`host_play::local_state::LocalStateService::submit_server_roster_edit`]
//! on the single SQLite writer thread and settles asynchronously inside
//! [`crate::OperatorSession::poll`]. Neither panel nor TUI ever blocks a frame
//! or input loop on SQLite I/O.

use std::path::PathBuf;

use api::identity::RequestId;
pub use api::local_state::StoreVersion;

pub use host_play::local_state::{
    ServerRoster, ServerRosterEdit, ServerRosterError, ServerRosterMutation,
    ServerRosterMutationError,
};
pub use host_play::{LaunchProfile, LaunchTransport, LaunchWorld, LoginKey, Servers};

/// An in-flight server roster edit awaiting writer settlement.
pub(crate) struct PendingServerRoster {
    pub(crate) request: RequestId,
    pub(crate) action: &'static str,
    pub(crate) target: String,
    pub(crate) previous: StoreVersion,
    pub(crate) mutation: ServerRosterMutation,
}

/// Shared non-blocking server-roster editor state owned by [`crate::OperatorSession`].
#[derive(Default)]
pub(crate) struct ServerRosterDesk {
    pub(crate) snapshot: Option<ServerRoster>,
    pub(crate) pending: Option<PendingServerRoster>,
    pub(crate) staged_add: Option<(StoreVersion, LaunchProfile)>,
    pub(crate) staged_preset: Option<(StoreVersion, String)>,
    pub(crate) staged_edit: Option<(StoreVersion, String, LaunchProfile)>,
    pub(crate) staged_remove: Option<(StoreVersion, String)>,
    pub(crate) status: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) generation: u64,
}

impl ServerRosterDesk {
    pub(crate) fn bump(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Adopt a newer cached snapshot from `local_state` without blocking.
    pub(crate) fn adopt_snapshot(&mut self, roster: ServerRoster) {
        let changed = self
            .snapshot
            .as_ref()
            .is_none_or(|current| current.version() != roster.version());
        if changed {
            self.snapshot = Some(roster);
            self.bump();
        }
    }
}

/// All shipped built-in server presets (kept separate from any saved roster).
pub fn shipped_presets() -> Vec<LaunchProfile> {
    Servers::shipped_presets()
}

/// Shipped presets that are not yet present in `roster`.
pub fn available_presets(roster: &ServerRoster) -> Vec<LaunchProfile> {
    roster.servers().available_presets()
}

/// The shared server-roster editor draft: form buffers, the durable version
/// it was last synced to, and the validation that turns it into a
/// [`LaunchProfile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEditorDraft {
    pub selected: Option<String>,
    pub name: String,
    pub revision: u16,
    pub transport: LaunchTransport,
    pub vault: String,
    pub worlds_text: String,
    pub login_key_text: String,
    pub members: Option<bool>,
    pub allow_plaintext_offhost: bool,
    pub form_error: Option<String>,
    pub synced_version: Option<StoreVersion>,
}

impl Default for ServerEditorDraft {
    fn default() -> Self {
        Self {
            selected: None,
            name: String::new(),
            revision: 289,
            transport: LaunchTransport::Tcp,
            vault: String::new(),
            worlds_text: "1:127.0.0.1:44594:1:127.0.0.1:1080".into(),
            login_key_text: "engine-dir".into(),
            members: None,
            allow_plaintext_offhost: false,
            form_error: None,
            synced_version: None,
        }
    }
}

impl ServerEditorDraft {
    pub fn load_profile(&mut self, profile: &LaunchProfile) {
        self.selected = Some(profile.name.clone());
        self.name.clone_from(&profile.name);
        self.revision = profile.revision;
        self.transport = profile.transport;
        self.vault.clone_from(&profile.vault);
        self.worlds_text = format_worlds_text(&profile.worlds);
        self.login_key_text = format_login_key_text(&profile.login_key);
        self.members = profile.members;
        self.allow_plaintext_offhost = profile.allow_plaintext_offhost;
        self.form_error = None;
    }

    pub fn build_profile(&self) -> Result<LaunchProfile, String> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            return Err("server name is required".into());
        }
        let vault = self.vault.trim().to_string();
        if vault.is_empty() {
            return Err("vault component is required".into());
        }
        let worlds = parse_worlds_text(&self.worlds_text)?;
        let login_key = parse_login_key_text(&self.login_key_text)?;
        Ok(LaunchProfile {
            name,
            revision: self.revision,
            transport: self.transport,
            worlds,
            login_key,
            vault,
            members: self.members,
            allow_plaintext_offhost: self.allow_plaintext_offhost,
        })
    }

    /// Reload the form only on initial open or when the durable roster version
    /// advances. Refused edits leave the durable version unchanged so the
    /// operator's draft survives to be corrected.
    pub fn sync_if_version_changed(&mut self, roster: &ServerRoster) -> bool {
        let version = roster.version();
        if self.selected.is_some() && self.synced_version == Some(version) {
            return false;
        }
        self.synced_version = Some(version);
        let current = self.selected.as_deref();
        let chosen = current
            .and_then(|name| find_profile(roster, name))
            .or_else(|| roster.servers().servers.first().cloned());
        if let Some(profile) = chosen {
            self.load_profile(&profile);
        }
        true
    }
}

/// The roster profile whose name matches `name`, ignoring ASCII case.
pub fn find_profile(roster: &ServerRoster, name: &str) -> Option<LaunchProfile> {
    roster
        .servers()
        .servers
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .cloned()
}

/// Format worlds as compact `number:host:port:node_id:asset_host:asset_port` lines.
pub fn format_worlds_text(worlds: &[LaunchWorld]) -> String {
    worlds
        .iter()
        .map(|w| {
            format!(
                "{}:{}:{}:{}:{}:{}",
                w.number, w.host, w.port, w.node_id, w.asset_host, w.asset_port
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parse comma- or newline-separated world specs:
/// `number:host:port[:node_id[:asset_host:asset_port]]`.
pub fn parse_worlds_text(text: &str) -> Result<Vec<LaunchWorld>, String> {
    let mut worlds = Vec::new();
    for raw in text.split([',', '\n']) {
        let spec = raw.trim();
        if spec.is_empty() {
            continue;
        }
        worlds.push(parse_one_world(spec)?);
    }
    if worlds.is_empty() {
        return Err("at least one world is required (number:host:port)".into());
    }
    Ok(worlds)
}

fn parse_u16_field(value: &str, label: &str) -> Result<u16, String> {
    value
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("world {label} must be 1..=65535"))
}

fn parse_node_id(node: &str) -> Result<i32, String> {
    node.trim()
        .parse::<i32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "world node_id must be a positive integer".to_string())
}

fn parse_one_world(spec: &str) -> Result<LaunchWorld, String> {
    let parts: Vec<&str> = spec.split(':').collect();
    match parts.as_slice() {
        [num, host, port] => {
            let number = parse_u16_field(num, "number")?;
            let port = parse_u16_field(port, "port")?;
            let host = host.trim().to_string();
            Ok(LaunchWorld {
                number,
                asset_host: host.clone(),
                asset_port: port,
                host,
                port,
                node_id: i32::from(number),
            })
        }
        [num, host, port, node] => {
            let number = parse_u16_field(num, "number")?;
            let port = parse_u16_field(port, "port")?;
            let node_id = parse_node_id(node)?;
            let host = host.trim().to_string();
            Ok(LaunchWorld {
                number,
                asset_host: host.clone(),
                asset_port: port,
                host,
                port,
                node_id,
            })
        }
        [num, host, port, node, asset_host, asset_port] => {
            let number = parse_u16_field(num, "number")?;
            let port = parse_u16_field(port, "port")?;
            let node_id = parse_node_id(node)?;
            let asset_port = parse_u16_field(asset_port, "asset_port")?;
            Ok(LaunchWorld {
                number,
                host: host.trim().to_string(),
                port,
                node_id,
                asset_host: asset_host.trim().to_string(),
                asset_port,
            })
        }
        _ => Err(format!(
            "invalid world {spec:?}; use number:host:port[:node_id[:asset_host:asset_port]]"
        )),
    }
}

/// Format a [`LoginKey`] for compact editing in panel and TUI forms.
pub fn format_login_key_text(key: &LoginKey) -> String {
    match key {
        LoginKey::Named(name) => name.clone(),
        LoginKey::EngineDir { engine_dir: None } => "engine-dir".into(),
        LoginKey::EngineDir {
            engine_dir: Some(path),
        } => format!("engine-dir:{}", path.display()),
        LoginKey::Inline { modulus, exponent } => format!("inline:{modulus}:{exponent}"),
    }
}

/// Parse a [`LoginKey`] from `served`, `engine-dir[:path]`, or `inline:modulus:exponent`.
pub fn parse_login_key_text(text: &str) -> Result<LoginKey, String> {
    let spec = text.trim();
    if spec == "served" {
        return Ok(LoginKey::Named("served".into()));
    }
    if spec == "engine-dir" {
        return Ok(LoginKey::EngineDir { engine_dir: None });
    }
    if let Some(key) = parse_engine_dir(spec) {
        return Ok(key);
    }
    if let Some(key) = parse_inline(spec) {
        return key;
    }
    Err(format!(
        "invalid login key {spec:?}; use served, engine-dir[:path], or inline:modulus:exponent"
    ))
}

/// The [`LoginKey::EngineDir`] `spec` names, if it carries the prefix.
fn parse_engine_dir(spec: &str) -> Option<LoginKey> {
    let path = spec.strip_prefix("engine-dir:")?;
    let trimmed = path.trim();
    let engine_dir = if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    };
    Some(LoginKey::EngineDir { engine_dir })
}

/// The [`LoginKey::Inline`] `spec` names, if it carries the prefix; `None`
/// when it does not, `Some(Err(..))` when it is malformed.
fn parse_inline(spec: &str) -> Option<Result<LoginKey, String>> {
    let rest = spec.strip_prefix("inline:")?;
    let Some((modulus, exponent)) = rest.split_once(':') else {
        return Some(Err(
            "inline login key requires inline:<modulus>:<exponent>".into()
        ));
    };
    if modulus.trim().is_empty() || exponent.trim().is_empty() {
        return Some(Err(
            "inline login key requires nonempty modulus and exponent".into(),
        ));
    }
    Some(Ok(LoginKey::Inline {
        modulus: modulus.trim().to_string(),
        exponent: exponent.trim().to_string(),
    }))
}
