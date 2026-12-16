use super::*;

/// Fixed launch class derived only from the effective transport and roster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileClass {
    Local,
    Remote,
}

pub fn profile_class<'a>(
    transport: client_adapter::Transport,
    game_hosts: impl IntoIterator<Item = &'a str>,
) -> ProfileClass {
    if transport == client_adapter::Transport::Tcp
        && game_hosts.into_iter().all(crate::is_loopback_host)
    {
        ProfileClass::Local
    } else {
        ProfileClass::Remote
    }
}

pub fn parse_revision(value: &str) -> Result<ClientRevision, String> {
    match value {
        "274" => Ok(ClientRevision::R274),
        "289" => Ok(ClientRevision::R289),
        "377" => Ok(ClientRevision::R377),
        _ => Err(format!(
            "unsupported revision {value:?}; use 274, 289 or 377"
        )),
    }
}

/// WORLD membership for the selected local world or complete public roster.
/// Unknown routes as false.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldMembersFact {
    Unknown,
    Known {
        members: bool,
        source: WorldMembersSource,
    },
}

/// How a known [`WorldMembersFact`] was declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldMembersSource {
    /// Guarded local `data/config/world.json` whose revision and
    /// `node.members` bool matched a selected loopback profile. Connect ports
    /// may be forwarded independently from the engine declaration.
    LocalWorldJson { path: PathBuf },
    /// `--world-members true|false` on this profile.
    ExplicitOverride,
    /// Every configured endpoint is an rs2b2t members world, including fallback.
    /// Authority: https://rs2b2t.com/play ("Members features included").
    Rs2b2tWorlds,
    /// Every configured endpoint is a bundled Fairy Ring revision-377 beta members world.
    FairyRingBetaWorlds,
}

impl WorldMembersFact {
    /// Routing fact: unknown and known-free are both false.
    pub fn map_members(&self) -> bool {
        matches!(self, Self::Known { members: true, .. })
    }

    /// World type for scripts attached to a bound profile. Members only when
    /// the profile declares or resolves a members world; every other bound
    /// profile, including one whose fact is [`WorldMembersFact::Unknown`],
    /// is free-to-play (the same default routing uses). Never `Unknown`:
    /// that belongs to a connection with no profile at all.
    pub fn world_truth(&self) -> api::selected::Truth {
        if self.map_members() {
            api::selected::Truth::True
        } else {
            api::selected::Truth::False
        }
    }
}

/// Explicit launch overrides. No process state changes occur while parsing.
#[derive(Debug, Clone, Default)]
pub struct ProfileOptions {
    pub profile: Option<String>,
    pub revision: Option<String>,
    pub rs2b2t: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub asset_host: Option<String>,
    pub http_port: Option<u16>,
    pub engine_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub unpack_dir: Option<PathBuf>,
    pub nav_pack: Option<PathBuf>,
    pub nav_flags: Option<PathBuf>,
    pub content_dir: Option<PathBuf>,
    #[cfg(feature = "test-support")]
    pub vault_path: Option<PathBuf>,
    pub catalog_root: Option<PathBuf>,
    /// Operator-declared WORLD membership for the profile (`true`/`false`).
    pub world_members: Option<bool>,
}

/// Consume shared connection/resource flags; return frontend-specific args.
/// This makes flag order independent and gives both frontends one parser.
pub fn parse_profile_args(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<(ProfileOptions, Vec<String>), String> {
    let mut options = ProfileOptions::default();
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let flag = arg.as_ref();
        if flag == "--prod" {
            return Err("--prod was removed; use --rs2b2t or --profile rs2b2t".into());
        }
        #[cfg(not(feature = "test-support"))]
        if flag == "--vault" || flag.starts_with("--vault=") {
            return Err(
                "--vault is not available in this build. Before the first 0.3.0 unlock for this server, move or copy the legacy vault to <state-root>/<vault-component> (default root: ~/.274bot). Do not overwrite another vault.".into(),
            );
        }
        if flag == "--rs2b2t" {
            options.rs2b2t = true;
            continue;
        }
        if !is_value_flag(flag) {
            rest.push(flag.to_string());
            continue;
        }
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        let value = value.as_ref();
        if value.is_empty() || value.starts_with("--") {
            return Err(format!("{flag} needs a value"));
        }
        apply_value_flag(&mut options, flag, value)?;
    }
    Ok((options, rest))
}

/// Whether a shared flag consumes the following argument as its value.
fn is_value_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--profile"
            | "--revision"
            | "--host"
            | "--port"
            | "--asset-host"
            | "--http-port"
            | "--engine"
            | "--cache"
            | "--unpack"
            | "--nav-pack"
            | "--nav-flags"
            | "--content"
            | "--vault"
            | "--catalog"
            | "--world-members"
    )
}

/// Stores one value flag's value in `options`.
fn apply_value_flag(options: &mut ProfileOptions, flag: &str, value: &str) -> Result<(), String> {
    match flag {
        "--revision" => {
            parse_revision(value)?;
            options.revision = Some(value.into());
        }
        "--port" => options.port = Some(parse_port(flag, value)?),
        "--http-port" => options.http_port = Some(parse_port(flag, value)?),
        "--world-members" => options.world_members = Some(parse_world_members(value)?),
        _ => apply_name_or_path_flag(options, flag, value),
    }
    Ok(())
}

/// Stores the value of a flag whose value is a name or a path, taken as given.
fn apply_name_or_path_flag(options: &mut ProfileOptions, flag: &str, value: &str) {
    match flag {
        "--profile" => options.profile = Some(value.into()),
        "--host" => options.host = Some(value.into()),
        "--asset-host" => options.asset_host = Some(value.into()),
        "--engine" => options.engine_dir = Some(value.into()),
        "--cache" => options.cache_dir = Some(value.into()),
        "--unpack" => options.unpack_dir = Some(value.into()),
        "--nav-pack" => options.nav_pack = Some(value.into()),
        "--nav-flags" => options.nav_flags = Some(value.into()),
        _ => apply_content_or_catalog_flag(options, flag, value),
    }
}

/// Stores the value of the content, vault or catalog directory flag.
fn apply_content_or_catalog_flag(options: &mut ProfileOptions, flag: &str, value: &str) {
    match flag {
        "--content" => options.content_dir = Some(value.into()),
        #[cfg(feature = "test-support")]
        "--vault" => options.vault_path = Some(value.into()),
        "--catalog" => options.catalog_root = Some(value.into()),
        _ => unreachable!(),
    }
}

/// Parses a port flag's value: a number from 1 to 65535.
fn parse_port(flag: &str, value: &str) -> Result<u16, String> {
    value
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| format!("{flag} needs a port from 1 to 65535"))
}

fn parse_world_members(value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err("--world-members needs true or false".into()),
    }
}

/// Captured environment, injectable without mutating process settings in tests.
#[derive(Debug, Clone, Default)]
pub struct ProfileEnvironment {
    pub home: Option<PathBuf>,
    pub working_dir: Option<PathBuf>,
    pub profile: Option<String>,
    pub revision: Option<String>,
    pub legacy_target: Option<String>,
    pub engine_dir: Option<PathBuf>,
    pub unpack_dir: Option<PathBuf>,
    pub nav_pack: Option<PathBuf>,
    pub nav_flags: Option<PathBuf>,
    pub catalog_root: Option<PathBuf>,
    pub rsa_modulus: Option<String>,
    pub rsa_exponent: Option<String>,
}

impl ProfileEnvironment {
    pub fn capture() -> Self {
        fn value(name: &str) -> Option<String> {
            std::env::var(name).ok().filter(|s| !s.is_empty())
        }
        Self {
            home: client_adapter::transport::operator_home()
                .ok()
                .map(PathBuf::from),
            working_dir: std::env::current_dir().ok(),
            profile: value("BOT_SERVER_PROFILE"),
            revision: value("BOT_REVISION"),
            legacy_target: value("BOT_TARGET"),
            engine_dir: value("ENGINE_DIR").map(PathBuf::from),
            unpack_dir: value("CLIENT_UNPACK_DIR").map(PathBuf::from),
            nav_pack: value("NAV_PACK").map(PathBuf::from),
            nav_flags: value("NAV_FLAGS").map(PathBuf::from),
            #[cfg(feature = "js")]
            catalog_root: script::rs2b0t_env(),
            #[cfg(not(feature = "js"))]
            catalog_root: None,
            rsa_modulus: value("LOGIN_RSAN"),
            rsa_exponent: value("LOGIN_RSAE"),
        }
    }
}
