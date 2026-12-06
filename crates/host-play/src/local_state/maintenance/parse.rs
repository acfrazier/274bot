//! Maintenance command parsing: the state servers' flags, worlds and keys.

use super::*;

pub(super) fn parse_world_spec(spec: &str) -> Result<LaunchWorld, String> {
    let parts: Vec<&str> = spec.split(':').collect();
    match parts.as_slice() {
        [num, host, port] => {
            let number = parse_world_port("number", num)?;
            let port = parse_world_port("port", port)?;
            Ok(launch_world(
                number,
                host,
                port,
                i32::from(number),
                host,
                port,
            ))
        }
        [num, host, port, node] => {
            let number = parse_world_port("number", num)?;
            let port = parse_world_port("port", port)?;
            let node_id = parse_node_id(node)?;
            Ok(launch_world(number, host, port, node_id, host, port))
        }
        [num, host, port, node, asset_host, asset_port] => {
            let number = parse_world_port("number", num)?;
            let port = parse_world_port("port", port)?;
            let node_id = parse_node_id(node)?;
            let asset_port = parse_world_port("asset_port", asset_port)?;
            Ok(launch_world(
                number, host, port, node_id, asset_host, asset_port,
            ))
        }
        _ => Err(format!(
            "invalid --world {spec:?}; expected number:host:port[:node_id[:asset_host:asset_port]]"
        )),
    }
}

fn parse_world_port(label: &str, value: &str) -> Result<u16, String> {
    value
        .parse::<u16>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("--world {label} must be an integer from 1 to 65535"))
}

fn parse_node_id(value: &str) -> Result<i32, String> {
    value
        .parse::<i32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "--world node_id must be a positive integer".to_string())
}

fn launch_world(
    number: u16,
    host: &str,
    port: u16,
    node_id: i32,
    asset_host: &str,
    asset_port: u16,
) -> LaunchWorld {
    LaunchWorld {
        number,
        host: host.to_string(),
        port,
        node_id,
        asset_host: asset_host.to_string(),
        asset_port,
    }
}

pub(super) fn parse_login_key_spec(spec: &str) -> Result<LoginKey, String> {
    if let Some(rest) = spec.strip_prefix("inline:") {
        return parse_inline_key(rest);
    }
    match spec {
        "served" => Ok(LoginKey::Named("served".into())),
        "engine-dir" => Ok(LoginKey::EngineDir { engine_dir: None }),
        _ => match spec.strip_prefix("engine-dir:") {
            Some(path) => Ok(LoginKey::EngineDir {
                engine_dir: (!path.is_empty()).then(|| PathBuf::from(path)),
            }),
            None => Err(format!(
                "invalid --login-key {spec:?}; expected served, engine-dir[:path], or inline:modulus:exponent"
            )),
        },
    }
}

fn parse_inline_key(rest: &str) -> Result<LoginKey, String> {
    let Some((modulus, exponent)) = rest.split_once(':') else {
        return Err("--login-key inline requires inline:<modulus>:<exponent>".into());
    };
    if modulus.is_empty() || exponent.is_empty() {
        return Err("--login-key inline requires nonempty modulus and exponent".into());
    }
    Ok(LoginKey::Inline {
        modulus: modulus.to_string(),
        exponent: exponent.to_string(),
    })
}

pub(super) fn parse_bool_flag(flag: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{flag} requires true or false")),
    }
}

pub(super) fn parse_members_flag(value: &str) -> Result<Option<bool>, String> {
    match value {
        "true" => Ok(Some(true)),
        "false" => Ok(Some(false)),
        "auto" | "none" | "null" => Ok(None),
        _ => Err("--members requires true, false, or auto".into()),
    }
}

pub(super) fn parse_server_fields(args: &[&str]) -> Result<ServerEditPatch, String> {
    let mut patch = ServerEditPatch::default();
    let mut worlds = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index];
        let value = *args
            .get(index + 1)
            .ok_or_else(|| format!("{flag} requires a value"))?;
        apply_server_flag(&mut patch, &mut worlds, flag, value)?;
        index += 2;
    }
    if !worlds.is_empty() {
        patch.worlds = Some(worlds);
    }
    Ok(patch)
}

fn apply_server_flag(
    patch: &mut ServerEditPatch,
    worlds: &mut Vec<LaunchWorld>,
    flag: &str,
    value: &str,
) -> Result<(), String> {
    match flag {
        "--name" => patch.name = Some(value.to_string()),
        "--revision" => patch.revision = Some(parse_revision(value)?),
        "--transport" => patch.transport = Some(parse_transport(value)?),
        "--vault" => patch.vault = Some(value.to_string()),
        "--world" => worlds.push(parse_world_spec(value)?),
        "--login-key" => patch.login_key = Some(parse_login_key_spec(value)?),
        "--members" => patch.members = Some(parse_members_flag(value)?),
        "--allow-plaintext-offhost" => {
            patch.allow_plaintext_offhost = Some(parse_bool_flag(flag, value)?);
        }
        other => return Err(format!("unknown state servers flag {other:?}")),
    }
    Ok(())
}

fn parse_revision(value: &str) -> Result<u16, String> {
    value
        .parse::<u16>()
        .ok()
        .filter(|r| matches!(r, 274 | 289 | 377))
        .ok_or_else(|| format!("unsupported --revision {value:?}; use 274, 289, or 377"))
}

fn parse_transport(value: &str) -> Result<LaunchTransport, String> {
    match value {
        "tcp" => Ok(LaunchTransport::Tcp),
        "wss" => Ok(LaunchTransport::Wss),
        _ => Err(format!("invalid --transport {value:?}; use tcp or wss")),
    }
}

pub(super) fn parse_servers_command(
    rest: &[&str],
    frontend: Frontend,
) -> Result<MaintenanceAction, String> {
    match rest {
        ["show"] => Ok(MaintenanceAction::ServersShow { json: false }),
        ["show", "--json"] => Ok(MaintenanceAction::ServersShow { json: true }),
        ["add", "--preset", name] => Ok(MaintenanceAction::ServersAddPreset((*name).to_string())),
        ["add", flags @ ..] => parse_servers_add(flags, frontend),
        ["edit", target, flags @ ..] if !target.starts_with("--") => {
            parse_servers_edit(target, flags, frontend)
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

fn parse_servers_add(flags: &[&str], frontend: Frontend) -> Result<MaintenanceAction, String> {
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
    let worlds = patch
        .worlds
        .ok_or_else(|| "state servers add requires at least one --world <spec>".to_string())?;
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

fn parse_servers_edit(
    target: &str,
    flags: &[&str],
    frontend: Frontend,
) -> Result<MaintenanceAction, String> {
    let patch = parse_server_fields(flags)?;
    if patch.is_empty() {
        return Err(format!(
            "state servers edit requires at least one field flag\n{}",
            maintenance_help(frontend)
        ));
    }
    Ok(MaintenanceAction::ServersEdit {
        target: target.to_string(),
        patch,
    })
}
