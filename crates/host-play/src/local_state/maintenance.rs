//! The shipped maintenance commands (T5.3 §5.3, §5.5; S8):
//!
//! ```text
//! panel-play state preferences recover --source "/absolute/path/private-valid.json"
//! panel-play state preferences recover --defaults
//! panel-play state vault recover --defaults --profile <server>
//! ```
//!
//! (and the same for `tui-play`). Each takes the root-use lease exclusive
//! without waiting, so it never runs beside a user of the root; it does its
//! work and exits. It opens no window, terminal session or game slot, and
//! never starts a normal preferences session.
//!
use std::path::{Path, PathBuf};
use std::{fs, io};

use api::host_log;
use api::hostlog::{Category, Level};
use serde_json::Map;

use super::files::{self, StateRoot};
use super::root_use::RootUse;
use super::sql::{self, Frontend, SqlFailure};
use crate::servers::{LaunchProfile, LaunchTransport, LaunchWorld, LoginKey};

/// Field updates for `state servers edit <target>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerEditPatch {
    pub name: Option<String>,
    pub revision: Option<u16>,
    pub transport: Option<LaunchTransport>,
    pub vault: Option<String>,
    pub worlds: Option<Vec<LaunchWorld>>,
    pub login_key: Option<LoginKey>,
    pub members: Option<Option<bool>>,
    pub allow_plaintext_offhost: Option<bool>,
}

impl ServerEditPatch {
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.revision.is_none()
            && self.transport.is_none()
            && self.vault.is_none()
            && self.worlds.is_none()
            && self.login_key.is_none()
            && self.members.is_none()
            && self.allow_plaintext_offhost.is_none()
    }

    pub fn apply(&self, existing: &LaunchProfile) -> LaunchProfile {
        let mut next = existing.clone();
        if let Some(name) = &self.name {
            next.name.clone_from(name);
        }
        if let Some(revision) = self.revision {
            next.revision = revision;
        }
        if let Some(transport) = self.transport {
            next.transport = transport;
        }
        if let Some(vault) = &self.vault {
            next.vault.clone_from(vault);
        }
        if let Some(worlds) = &self.worlds {
            next.worlds.clone_from(worlds);
        }
        if let Some(login_key) = &self.login_key {
            next.login_key = login_key.clone();
        }
        if let Some(members) = self.members {
            next.members = members;
        }
        if let Some(allow_plaintext_offhost) = self.allow_plaintext_offhost {
            next.allow_plaintext_offhost = allow_plaintext_offhost;
        }
        next
    }
}

/// One maintenance command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaintenanceAction {
    /// `state vault recover --defaults --profile <server>`: after the
    /// operator authenticates the configured vault and confirms, create
    /// default settings rows with fresh uids for its credentials that have
    /// none (S8 missing-row recovery).
    RecoverVaultDefaults(String),
    /// Replace preferences with a valid private JSON document, keeping other state.
    RecoverSource(PathBuf),
    /// Replace preferences with defaults, keeping other state.
    RecoverDefaults,
    /// `state servers show [--json]`: read-only inspection of the durable
    /// server roster and available shipped presets.
    ServersShow { json: bool },
    /// `state servers add --preset <name>`: add a shipped preset to the
    /// durable server roster through the same checks as custom add.
    ServersAddPreset(String),
    /// `state servers add --name ...`: add a custom server profile.
    ServersAddCustom(LaunchProfile),
    /// `state servers edit <target> ...`: edit fields of a saved server profile.
    ServersEdit {
        target: String,
        patch: ServerEditPatch,
    },
    /// `state servers remove <target>`: remove a server profile from the
    /// durable roster while preserving any S8 vault binding and profile rows.
    ServersRemove(String),
}
/// Why a maintenance command did nothing (or stopped), in the operator's
/// words, with the remedy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MaintenanceError(String);

impl MaintenanceError {
    /// The full message.
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// The maintenance help, for `{bin} state <domain> --help`.
pub fn maintenance_help(frontend: Frontend) -> String {
    let bin = frontend.binary();
    format!(
        "usage:\n  {bin} state servers show [--json]\n  \
         {bin} state servers add --preset <name>\n  \
         {bin} state servers add --name <name> --revision <274|289|377> --transport <tcp|wss> \
         --vault <component> --world <num:host:port[:node[:asset_host:asset_port]]> \
         [--world ...] [--login-key <served|engine-dir[:path]|inline:mod:exp>] \
         [--members <true|false|auto>] [--allow-plaintext-offhost <true|false>]\n  \
         {bin} state servers edit <target> [--name <name>] [--revision <274|289|377>] \
         [--transport <tcp|wss>] [--vault <component>] [--world <spec>...] \
         [--login-key <...>] [--members <true|false|auto>] \
         [--allow-plaintext-offhost <true|false>]\n  \
         {bin} state servers remove <target>\n  \
         {bin} state preferences recover --source \"/absolute/path/private-valid.json\"\n  \
         {bin} state preferences recover --defaults\n  \
         {bin} state vault recover --defaults --profile <server>\n\n\
         Stop every 274bot process for this root before mutating commands (add/edit/remove, \
         recover); they take the exclusive maintenance lease. For live roster edits, use \
         the panel or TUI Servers editor. The root is the one normal use resolves (<home>/.274bot).\n\n\
         servers: manages LocalState's durable server roster. Vault bindings are permanent: a \
         bound server cannot rename its namespace or change its vault component, and another \
         server cannot reuse a bound vault component even after removal. Removing a server keeps \
         its binding and profile rows; re-adding it requires the same vault component (or add a \
         new server name and vault component). Edits apply on the next selection.\n\n\
         recover replaces only preferences. --source reads a private, valid JSON object; \
         --defaults restores the default preferences.\n\n\
         vault recover --defaults: when a vault has credentials without saved settings, \
         authenticate and confirm before creating settings with defaults and fresh uids.\n"
    )
}

fn parse_world_spec(spec: &str) -> Result<LaunchWorld, String> {
    let parts: Vec<&str> = spec.split(':').collect();
    let parse_u16 = |value: &str, label: &str| {
        value
            .parse::<u16>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("--world {label} must be an integer from 1 to 65535"))
    };
    match parts.as_slice() {
        [num, host, port] => {
            let number = parse_u16(num, "number")?;
            let port = parse_u16(port, "port")?;
            Ok(LaunchWorld {
                number,
                host: (*host).to_string(),
                port,
                node_id: i32::from(number),
                asset_host: (*host).to_string(),
                asset_port: port,
            })
        }
        [num, host, port, node] => {
            let number = parse_u16(num, "number")?;
            let port = parse_u16(port, "port")?;
            let node_id = node
                .parse::<i32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| "--world node_id must be a positive integer".to_string())?;
            Ok(LaunchWorld {
                number,
                host: (*host).to_string(),
                port,
                node_id,
                asset_host: (*host).to_string(),
                asset_port: port,
            })
        }
        [num, host, port, node, asset_host, asset_port] => {
            let number = parse_u16(num, "number")?;
            let port = parse_u16(port, "port")?;
            let node_id = node
                .parse::<i32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| "--world node_id must be a positive integer".to_string())?;
            let asset_port = parse_u16(asset_port, "asset_port")?;
            Ok(LaunchWorld {
                number,
                host: (*host).to_string(),
                port,
                node_id,
                asset_host: (*asset_host).to_string(),
                asset_port,
            })
        }
        _ => Err(format!(
            "invalid --world {spec:?}; expected number:host:port[:node_id[:asset_host:asset_port]]"
        )),
    }
}

fn parse_login_key_spec(spec: &str) -> Result<LoginKey, String> {
    if spec == "served" {
        return Ok(LoginKey::Named("served".into()));
    }
    if spec == "engine-dir" {
        return Ok(LoginKey::EngineDir { engine_dir: None });
    }
    if let Some(path) = spec.strip_prefix("engine-dir:") {
        let engine_dir = if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        };
        return Ok(LoginKey::EngineDir { engine_dir });
    }
    if let Some(rest) = spec.strip_prefix("inline:") {
        let Some((modulus, exponent)) = rest.split_once(':') else {
            return Err("--login-key inline requires inline:<modulus>:<exponent>".into());
        };
        if modulus.is_empty() || exponent.is_empty() {
            return Err("--login-key inline requires nonempty modulus and exponent".into());
        }
        return Ok(LoginKey::Inline {
            modulus: modulus.to_string(),
            exponent: exponent.to_string(),
        });
    }
    Err(format!(
        "invalid --login-key {spec:?}; expected served, engine-dir[:path], or inline:modulus:exponent"
    ))
}

fn parse_bool_flag(flag: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{flag} requires true or false")),
    }
}

fn parse_members_flag(value: &str) -> Result<Option<bool>, String> {
    match value {
        "true" => Ok(Some(true)),
        "false" => Ok(Some(false)),
        "auto" | "none" | "null" => Ok(None),
        _ => Err("--members requires true, false, or auto".into()),
    }
}

fn parse_server_fields(args: &[&str]) -> Result<ServerEditPatch, String> {
    let mut patch = ServerEditPatch::default();
    let mut worlds = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index];
        let value = *args
            .get(index + 1)
            .ok_or_else(|| format!("{flag} requires a value"))?;
        match flag {
            "--name" => patch.name = Some(value.to_string()),
            "--revision" => {
                let rev = value
                    .parse::<u16>()
                    .ok()
                    .filter(|r| matches!(r, 274 | 289 | 377))
                    .ok_or_else(|| {
                        format!("unsupported --revision {value:?}; use 274, 289, or 377")
                    })?;
                patch.revision = Some(rev);
            }
            "--transport" => {
                patch.transport = Some(match value {
                    "tcp" => LaunchTransport::Tcp,
                    "wss" => LaunchTransport::Wss,
                    _ => return Err(format!("invalid --transport {value:?}; use tcp or wss")),
                });
            }
            "--vault" => patch.vault = Some(value.to_string()),
            "--world" => worlds.push(parse_world_spec(value)?),
            "--login-key" => patch.login_key = Some(parse_login_key_spec(value)?),
            "--members" => patch.members = Some(parse_members_flag(value)?),
            "--allow-plaintext-offhost" => {
                patch.allow_plaintext_offhost = Some(parse_bool_flag(flag, value)?);
            }
            other => return Err(format!("unknown state servers flag {other:?}")),
        }
        index += 2;
    }
    if !worlds.is_empty() {
        patch.worlds = Some(worlds);
    }
    Ok(patch)
}

fn parse_servers_command(rest: &[&str], frontend: Frontend) -> Result<MaintenanceAction, String> {
    match rest {
        ["show"] => Ok(MaintenanceAction::ServersShow { json: false }),
        ["show", "--json"] => Ok(MaintenanceAction::ServersShow { json: true }),
        ["add", "--preset", name] => Ok(MaintenanceAction::ServersAddPreset((*name).to_string())),
        ["add", flags @ ..] => {
            if flags.contains(&"--preset") {
                return Err(format!(
                    "--preset cannot be combined with custom server fields\n{}",
                    maintenance_help(frontend)
                ));
            }
            let patch = parse_server_fields(flags)?;
            let name = patch.name.ok_or_else(|| {
                "state servers add requires --name <name> (or --preset <name>)".to_string()
            })?;
            let revision = patch
                .revision
                .ok_or_else(|| "state servers add requires --revision <274|289|377>".to_string())?;
            let transport = patch
                .transport
                .ok_or_else(|| "state servers add requires --transport <tcp|wss>".to_string())?;
            let vault = patch
                .vault
                .ok_or_else(|| "state servers add requires --vault <component>".to_string())?;
            let worlds = patch.worlds.ok_or_else(|| {
                "state servers add requires at least one --world <spec>".to_string()
            })?;
            let login_key = patch.login_key.unwrap_or_else(|| match transport {
                LaunchTransport::Wss => LoginKey::Named("served".into()),
                LaunchTransport::Tcp => LoginKey::EngineDir { engine_dir: None },
            });
            Ok(MaintenanceAction::ServersAddCustom(LaunchProfile {
                name,
                revision,
                transport,
                worlds,
                login_key,
                vault,
                members: patch.members.flatten(),
                allow_plaintext_offhost: patch.allow_plaintext_offhost.unwrap_or(false),
            }))
        }
        ["edit", target, flags @ ..] if !target.starts_with("--") => {
            let patch = parse_server_fields(flags)?;
            if patch.is_empty() {
                return Err(format!(
                    "state servers edit requires at least one field flag\n{}",
                    maintenance_help(frontend)
                ));
            }
            Ok(MaintenanceAction::ServersEdit {
                target: (*target).to_string(),
                patch,
            })
        }
        ["remove", target] if !target.starts_with("--") => {
            Ok(MaintenanceAction::ServersRemove((*target).to_string()))
        }
        _ => Err(format!(
            "invalid state servers command\n{}",
            maintenance_help(frontend)
        )),
    }
}

/// Parse a maintenance command line (the arguments after the binary
/// name). `None` when the arguments are not a maintenance command (they do
/// not start with `state`); `Some(Err)` with the usage error for a bad or
/// combined command, before any root is opened.
pub fn parse_maintenance(
    args: &[String],
    frontend: Frontend,
) -> Option<Result<MaintenanceAction, String>> {
    let first = args.first()?;
    if first != "state" {
        return None;
    }
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    Some(match words.as_slice() {
        ["state", "servers", rest @ ..] => parse_servers_command(rest, frontend),
        ["state", "preferences", "recover", "--source", source] => {
            Ok(MaintenanceAction::RecoverSource(PathBuf::from(source)))
        }
        ["state", "preferences", "recover", "--defaults"] => Ok(MaintenanceAction::RecoverDefaults),
        ["state", "vault", "recover", "--defaults", "--profile", server] => Ok(
            MaintenanceAction::RecoverVaultDefaults((*server).to_string()),
        ),
        _ => Err(format!(
            "not one maintenance command (one action per run; recoveries cannot be \
             combined)\n{}",
            maintenance_help(frontend)
        )),
    })
}

/// The shipped entry point: run a maintenance command line at the root
/// normal use resolves, print its report or refusal, and give the exit
/// code. `None` when `args` is not a maintenance command line. Called
/// before any frontend, vault or Play startup.
pub fn maintenance_command(frontend: Frontend, args: &[String]) -> Option<i32> {
    use std::io::Write as _;
    if args.len() >= 3
        && args[0] == "state"
        && matches!(
            args[1].as_str(),
            "preferences" | "bank-hints" | "loadouts" | "vault" | "servers"
        )
        && matches!(args[2].as_str(), "--help" | "-h" | "help")
    {
        let _ = write!(std::io::stdout(), "{}", maintenance_help(frontend));
        return Some(0);
    }
    let action = match parse_maintenance(args, frontend)? {
        Ok(action) => action,
        Err(usage) => {
            let _ = writeln!(std::io::stderr(), "{}: {usage}", frontend.binary());
            return Some(2);
        }
    };
    let root = StateRoot::new(script::bot_home().join(".274bot"));
    let result = match &action {
        MaintenanceAction::RecoverVaultDefaults(server) => crate::passphrase::obtain(
            frontend.binary(),
            false,
            crate::passphrase::Purpose::for_vault(true),
        )
        .map_err(MaintenanceError)
        .and_then(|passphrase| {
            run_vault_recover(
                root.path(),
                frontend,
                server,
                &passphrase,
                &confirm_on_terminal,
            )
        }),
        action => run_maintenance(&root, frontend, action, &confirm_on_terminal),
    };
    Some(match result {
        Ok(report) => {
            let _ = writeln!(std::io::stdout(), "{report}");
            0
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{error}");
            1
        }
    })
}

/// `state vault recover --defaults --profile <server>` at `root`: under the
/// exclusive root lease, resolve the server's configured vault component
/// from the saved roster, authenticate the vault with `passphrase`, and
/// after `confirm` create only its missing settings rows with defaults and
/// fresh uids. A pending split, a mismatched binding or an unconverted
/// vault is refused unchanged.
pub fn run_vault_recover(
    root: &Path,
    frontend: Frontend,
    server: &str,
    passphrase: &str,
    confirm: &dyn Fn(&str) -> bool,
) -> Result<String, MaintenanceError> {
    let state_root = StateRoot::new(root.to_path_buf());
    let display = root.display().to_string();
    let action = MaintenanceAction::RecoverVaultDefaults(server.to_string());
    let Some(lease) = RootUse::exclusive(&state_root).map_err(|error| {
        MaintenanceError(format!(
            "Cannot recover the vault rows at {display:?}: the root-use lock could not be taken \
             ({error})."
        ))
    })?
    else {
        return Err(MaintenanceError(lease_conflict(
            &display, frontend, &action,
        )));
    };
    let service = super::LocalStateService::open_process_with(
        state_root.clone(),
        frontend,
        Some(lease.clone()),
    );
    let result = (|| {
        let roster = service
            .wait_server_roster(std::time::Duration::from_secs(30))
            .map_err(|error| MaintenanceError(error.to_string()))?;
        let profile = roster.servers().resolve(server).map_err(MaintenanceError)?;
        let target = crate::profile_vault::VaultTarget::new(
            &profile.name,
            &state_root.path().join(&profile.vault),
        )
        .map_err(|error| MaintenanceError(format!("vault {}: {error}", profile.vault)))?;
        crate::profile_vault::recover_defaults(&service, &target, passphrase, confirm)
            .map_err(|error| MaintenanceError(error.to_string()))
    })();
    drop(service);
    drop(lease);
    result
}

/// Run `action` at `root` for the `frontend` binary. `Ok` is the report
/// the command prints. An action that needs the operator's confirmation
/// (accepting a bank hint's projection) is refused: use
/// [`run_maintenance`] with a way to ask.
pub fn run_preferences_maintenance(
    root: &StateRoot,
    frontend: Frontend,
    action: &MaintenanceAction,
) -> Result<String, MaintenanceError> {
    run_maintenance(root, frontend, action, &|_| false)
}

/// [`run_preferences_maintenance`] with `confirm`, the operator's answer to
/// the question an action asks before it changes anything.
pub fn run_maintenance(
    root: &StateRoot,
    frontend: Frontend,
    action: &MaintenanceAction,
    _confirm: &dyn Fn(&str) -> bool,
) -> Result<String, MaintenanceError> {
    match action {
        MaintenanceAction::ServersShow { json } => run_servers_show(root, frontend, *json),
        MaintenanceAction::ServersAddPreset(_)
        | MaintenanceAction::ServersAddCustom(_)
        | MaintenanceAction::ServersEdit { .. }
        | MaintenanceAction::ServersRemove(_) => run_servers_mutation(root, frontend, action),
        _ => run(root, frontend, action),
    }
}

fn format_login_key(key: &LoginKey) -> String {
    match key {
        LoginKey::Named(name) => name.clone(),
        LoginKey::EngineDir { engine_dir: None } => "engine-dir".into(),
        LoginKey::EngineDir {
            engine_dir: Some(path),
        } => format!("engine-dir:{}", path.display()),
        LoginKey::Inline { exponent, .. } => format!("inline(exp={exponent})"),
    }
}

fn run_servers_show(
    root: &StateRoot,
    frontend: Frontend,
    as_json: bool,
) -> Result<String, MaintenanceError> {
    // The roster service can create the database when this query is the
    // first open. Take the upgrade lease for that case only.
    let acquire = match fs::symlink_metadata(root.database_file()) {
        Ok(_) => RootUse::shared,
        Err(error) if error.kind() == io::ErrorKind::NotFound => RootUse::exclusive,
        Err(error) => {
            return Err(MaintenanceError(format!(
                "Cannot inspect the state database at {}: {error}",
                root.database_file().display()
            )));
        }
    };
    let Some(lease) = acquire(root).map_err(|error| {
        MaintenanceError(format!(
            "Cannot read the server roster at {:?}: the root-use lock could not be taken ({error}).",
            root.path().display()
        ))
    })?
    else {
        return Err(MaintenanceError(format!(
            "Cannot read the server roster at {:?}: another 274bot process holds an exclusive \
             lease on this root. Stop that process or inspect the roster in the running app.",
            root.path().display()
        )));
    };
    let service = super::LocalStateService::open_process_with(root.clone(), frontend, Some(lease));
    let roster = service
        .wait_server_roster(std::time::Duration::from_secs(30))
        .map_err(|error| MaintenanceError(error.to_string()))?;
    let available = roster.servers().available_presets();
    let output = if as_json {
        serde_json::to_string_pretty(&serde_json::json!({
            "version": roster.version().get(),
            "servers": roster.servers().servers,
            "available_presets": available.iter().map(|preset| &preset.name).collect::<Vec<_>>(),
        }))
        .map_err(|error| MaintenanceError(error.to_string()))?
    } else {
        let mut out = format!("server roster version {}\n", roster.version().get());
        for profile in &roster.servers().servers {
            let transport = match profile.transport {
                LaunchTransport::Tcp => "tcp",
                LaunchTransport::Wss => "wss",
            };
            let members = match profile.members {
                Some(true) => "true",
                Some(false) => "false",
                None => "auto",
            };
            let worlds = profile
                .worlds
                .iter()
                .map(|w| {
                    format!(
                        "w{} {}:{} (node {}, assets {}:{})",
                        w.number, w.host, w.port, w.node_id, w.asset_host, w.asset_port
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(
                "  {}  rev={} transport={} vault={} members={} login_key={} plaintext={} worlds=[{}]\n",
                profile.name,
                profile.revision,
                transport,
                profile.vault,
                members,
                format_login_key(&profile.login_key),
                profile.allow_plaintext_offhost,
                worlds
            ));
        }
        if !available.is_empty() {
            let names = available
                .iter()
                .map(|preset| preset.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("available shipped presets: {names}\n"));
        }
        out.trim_end_matches('\n').to_string()
    };
    Ok(output)
}

fn run_servers_mutation(
    root: &StateRoot,
    frontend: Frontend,
    action: &MaintenanceAction,
) -> Result<String, MaintenanceError> {
    let display = root.path().display().to_string();
    let Some(lease) = RootUse::exclusive(root).map_err(|error| {
        MaintenanceError(format!(
            "Cannot edit the server roster at {display:?}: the root-use lock could not be taken \
             ({error})."
        ))
    })?
    else {
        return Err(MaintenanceError(lease_conflict(&display, frontend, action)));
    };
    let service =
        super::LocalStateService::open_process_with(root.clone(), frontend, Some(lease.clone()));
    let timeout = std::time::Duration::from_secs(30);
    let result = (|| {
        let roster = service
            .wait_server_roster(timeout)
            .map_err(|error| MaintenanceError(error.to_string()))?;
        let old_version = roster.version();
        let edit = match action {
            MaintenanceAction::ServersAddPreset(name) => {
                super::ServerRosterEdit::AddPreset(name.clone())
            }
            MaintenanceAction::ServersAddCustom(profile) => {
                super::ServerRosterEdit::Add(profile.clone())
            }
            MaintenanceAction::ServersEdit { target, patch } => {
                let existing = roster
                    .servers()
                    .servers
                    .iter()
                    .find(|profile| profile.name.eq_ignore_ascii_case(target))
                    .ok_or_else(|| {
                        MaintenanceError(crate::servers::Servers::unknown_profile_error(target))
                    })?;
                super::ServerRosterEdit::Edit {
                    target: target.clone(),
                    profile: patch.apply(existing),
                }
            }
            MaintenanceAction::ServersRemove(target) => super::ServerRosterEdit::Remove {
                target: target.clone(),
            },
            _ => unreachable!("non-server action dispatched to run_servers_mutation"),
        };
        let label = edit.action_label();
        let target = edit.target_label().to_string();
        let updated = service
            .edit_server_roster(old_version, edit, timeout)
            .map_err(|error| MaintenanceError(error.to_string()))?;
        Ok(format!(
            "server roster {label} {target:?} committed (version {} -> {}, {} profiles). \
             Edits take effect on next selection.",
            old_version.get(),
            updated.version().get(),
            updated.servers().servers.len()
        ))
    })();
    drop(service);
    drop(lease);
    result
}

/// Ask on the terminal: `true` only for the answer `yes` typed on a
/// terminal. A command run without a terminal never confirms.
fn confirm_on_terminal(question: &str) -> bool {
    use std::io::{BufRead as _, IsTerminal as _, Write as _};
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return false;
    }
    let _ = write!(std::io::stderr(), "{question}\nType yes to continue: ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    stdin.lock().read_line(&mut answer).is_ok() && answer.trim() == "yes"
}

fn run(
    root: &StateRoot,
    frontend: Frontend,
    action: &MaintenanceAction,
) -> Result<String, MaintenanceError> {
    let display = root.path().display().to_string();
    let Some(lease) = RootUse::exclusive(root).map_err(|error| {
        MaintenanceError(format!(
            "Cannot export or recover preferences at {display:?}: the root-use lock could not \
             be taken ({error})."
        ))
    })?
    else {
        return Err(MaintenanceError(lease_conflict(&display, frontend, action)));
    };
    let mut db = sql::Db::new(root.clone(), frontend, Some(lease));
    let guard = files::try_lock_for_write(&root.preferences_file()).map_err(|error| {
        MaintenanceError(format!(
            "Cannot export or recover preferences at {display:?}: the preferences guard could \
             not be taken ({error})."
        ))
    })?;
    let Some(guard) = guard else {
        return Err(MaintenanceError(lease_conflict(&display, frontend, action)));
    };
    let result = match action {
        MaintenanceAction::RecoverVaultDefaults(server) => Err(MaintenanceError(format!(
            "state vault recover --profile {server} asks for the vault passphrase on a terminal."
        ))),
        MaintenanceAction::ServersShow { .. }
        | MaintenanceAction::ServersAddPreset(_)
        | MaintenanceAction::ServersAddCustom(_)
        | MaintenanceAction::ServersEdit { .. }
        | MaintenanceAction::ServersRemove(_) => {
            unreachable!("server actions dispatch directly in run_maintenance")
        }
        MaintenanceAction::RecoverSource(source) => recover(&mut db, root, Some(source), &guard),
        MaintenanceAction::RecoverDefaults => recover(&mut db, root, None, &guard),
    };
    db.close();
    drop(guard);
    result
}

fn recover(
    db: &mut sql::Db,
    root: &StateRoot,
    source: Option<&PathBuf>,
    guard: &files::WriteLock,
) -> Result<String, MaintenanceError> {
    let document = if let Some(path) = source {
        if !path.is_absolute() {
            return Err(MaintenanceError(
                "The preferences source must be an absolute path".into(),
            ));
        }
        let raw =
            vault::read_private_file(path, files::MAX_PREFERENCES_BYTES).map_err(|error| {
                MaintenanceError(format!(
                    "Preferences refused at {}: {error}",
                    path.display()
                ))
            })?;
        files::object_without_duplicate_fields(&raw).map_err(|error| {
            MaintenanceError(format!(
                "Preferences refused at {}: {error}",
                path.display()
            ))
        })?
    } else {
        Map::new()
    };
    let body =
        files::preferences_bytes(&document).map_err(|error| MaintenanceError(error.to_string()))?;
    if body.len() as u64 > files::MAX_PREFERENCES_BYTES {
        let source = source.expect("only a source can exceed the preferences size limit");
        return Err(MaintenanceError(format!(
            "Preferences refused at {}: the document is larger than preferences may hold",
            source.display()
        )));
    }
    let (previous, version) = db.recover_preferences(guard, &body).map_err(refusal)?;
    host_log!(
        Category::Lifecycle,
        Level::Info,
        "{}",
        sql::audit_line(
            "preferences-recovered",
            previous,
            version,
            "only preferences were replaced"
        )
    );
    Ok(format!(
        "Preferences recovered at {} ({previous} → {version}); other saved state was not changed",
        root.database_file().display()
    ))
}

fn refusal(failure: SqlFailure) -> MaintenanceError {
    match failure {
        SqlFailure::Refused { detail, .. } => MaintenanceError(detail.to_string()),
        SqlFailure::Wait(cause) => MaintenanceError(format!(
            "{} Stop every 274bot process for this root, then retry the same maintenance \
             command.",
            cause.text()
        )),
    }
}

/// The maintenance lease conflict (plan §5.5).
fn lease_conflict(root: &str, frontend: Frontend, action: &MaintenanceAction) -> String {
    let bin = frontend.binary();
    if matches!(
        action,
        MaintenanceAction::ServersAddPreset(_)
            | MaintenanceAction::ServersAddCustom(_)
            | MaintenanceAction::ServersEdit { .. }
            | MaintenanceAction::ServersRemove(_)
    ) {
        return format!(
            "Cannot edit the server roster at {root:?}: another 274bot process holds the root \
             lease. Stop the running app and retry the CLI command, or edit the roster directly \
             in the running panel or TUI Servers editor."
        );
    }
    let mut text = format!(
        "Cannot export or recover preferences at {root:?}: another new-version process uses \
         this root. Stop that process. Retry the same maintenance command."
    );
    match action {
        MaintenanceAction::RecoverVaultDefaults(server) => {
            text.push_str(&format!(
                " Run '{bin} state vault recover --defaults --profile {server}' again."
            ));
        }
        MaintenanceAction::RecoverSource(_) | MaintenanceAction::RecoverDefaults => {
            text.push_str(&format!(
                " Run '{bin} state preferences recover --source \"<private-valid-json>\"' or \
                 '{bin} state preferences recover --defaults'."
            ));
        }
        MaintenanceAction::ServersShow { .. }
        | MaintenanceAction::ServersAddPreset(_)
        | MaintenanceAction::ServersAddCustom(_)
        | MaintenanceAction::ServersEdit { .. }
        | MaintenanceAction::ServersRemove(_) => {}
    }
    text
}
