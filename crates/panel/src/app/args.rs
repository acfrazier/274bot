//! Command-line parsing for the panel: run modes, flags and live-harness arguments.

#[cfg(feature = "live-harness")]
use super::*;

const OPERATOR_USAGE: &str =
"usage: panel-play [--profile NAME|--rs2b2t] [--lowmem|--highmem] [--vault-pass-stdin]\n\
       --vault-pass-stdin read the vault passphrase from a piped stdin (or ask on the terminal) and unlock before the window opens; without it use the in-window prompt";

#[cfg(feature = "live-harness")]
const LIVE_USAGE: &str =
"usage: panel-harness [--profile NAME|--rs2b2t] [--smoke] [--qualify [--qualify-hold SECONDS] [--qualify-receipt PATH]] [--lowmem|--highmem] [--vault-pass-stdin] [--nav-paints on|off] [--live null_raster|stress50|stress50_full|<scenario>] [--live-file PATH [--case NAME] [--evidence PATH] [--expect engine|content|crc=VALUE] [--seed-pack PATH] [--seed-pack-grant ID]] [--prepare-fixture <scenario>] [--run-prepared] [--fixture-path PATH] [--server-root PATH]\n\
       BUDGET_S=<seconds>  override a table scenario deadline (rs2b0t); PASS keeps the window until the budget ends; File scenarios use their declared whole deadline\n\
       --smoke           run the registered render_smoke File scenario and require its receipt and scene2 PNG\n\
       --qualify         run render_smoke with [qualify] key=value markers, a fixed hold, scene2 PNG and JSON receipt; exit 0 only on a full pass\n\
       --qualify-hold    seconds to hold the window after the scene is ready, 0..=60 (default 5); needs --qualify\n\
       --qualify-receipt receipt JSON path (default <shot dir>/qualify-receipt.json); needs --qualify\n\
       --prepare-fixture offline server-native .sav write (no live boot); --run-prepared reuses identity with zero setup cheats\n\
       --vault-pass-stdin read the vault passphrase from a piped stdin (or ask on the terminal) and unlock before the window opens; without it use the in-window prompt";

/// What `panel-play` should do this run: the normal interactive panel, or —
/// with `live-harness` — a legacy live harness, a registered Luau File
/// scenario, or offline fixture prepare.
#[derive(Debug, PartialEq, Eq)]
pub enum RunMode {
    Interactive,
    #[cfg(feature = "live-harness")]
    Live(String),
    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    Smoke(frontend_core::launch::FileOptions),
    #[cfg(all(feature = "live-harness", not(feature = "scenario-luau")))]
    Smoke,
    /// `--qualify`: the registered render_smoke File scenario judged by
    /// explicit markers, a fixed hold and a JSON receipt.
    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    Qualify {
        file: frontend_core::launch::FileOptions,
        config: crate::qualify::QualifyConfig,
    },
    /// A whole-deadline Luau file scenario.
    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    File(frontend_core::launch::FileOptions),
    /// Offline prepare only — no GPU/window; writes `.sav` + identity receipt.
    #[cfg(feature = "live-harness")]
    PrepareFixture(String),
}

#[derive(Debug)]
pub struct PanelArgs {
    pub mode: RunMode,
    pub profile: frontend_core::launch::ProfileArgs,
    /// Dedicated catalog_watch proof bridge; ordinary panel-play stays false.
    #[cfg(feature = "live-harness")]
    pub catalog_core: bool,
    /// Dedicated pair_watch proof bridge; ordinary panel-play stays false.
    #[cfg(feature = "live-harness")]
    pub pair_core: bool,
    #[cfg(all(feature = "live-harness", feature = "js"))]
    /// Dedicated external_watch proof bridge; ordinary panel-play stays false.
    pub external_core: bool,
    #[cfg(all(feature = "live-harness", feature = "js"))]
    /// Absolute raw `.ts` override; absent uses the tracked host-play fixture.
    pub external_ts: Option<std::path::PathBuf>,
    /// Session-only headed live paint choice; absent preserves panel behavior.
    pub nav_paints: Option<bool>,
    /// Session-only memory choice; absent preserves the vault profile and UI gate.
    pub memory_override: Option<bool>,
    /// When set with `--live script_*`, apply run-prepared fixture mode.
    #[cfg(feature = "live-harness")]
    pub run_prepared: bool,
    /// Identity receipt path override (`~/.274bot/fixtures/<scenario>.json`).
    #[cfg(feature = "live-harness")]
    pub fixture_path: Option<std::path::PathBuf>,
    /// Server engine root for offline prepare (or `BOT_SERVER_ROOT`).
    #[cfg(feature = "live-harness")]
    pub server_root: Option<std::path::PathBuf>,
    /// `--vault-pass-stdin`: read the vault passphrase from piped stdin (or a hidden prompt)
    /// and unlock before the window opens; never an argument or environment variable.
    pub vault_pass_stdin: bool,
}

/// Operator entry point: memory, vault and profile flags only.
pub fn parse_operator_args(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<PanelArgs, (i32, String)> {
    let (memory_override, args) = parse_memory_override(args)?;
    let (vault_pass_stdin, args) = parse_vault_pass_flags(args.into_iter().collect::<Vec<_>>())?;
    let (profile, rest) = frontend_core::launch::parse_profile_args(args)
        .map_err(|msg| (2, format!("panel-play: {msg}")))?;
    if let Some(arg) = rest.into_iter().next() {
        if arg == "--help" || arg == "-h" {
            return Err((0, OPERATOR_USAGE.into()));
        }
        return Err((2, format!("panel-play: unknown {arg}")));
    }
    Ok(PanelArgs {
        mode: RunMode::Interactive,
        profile,
        #[cfg(feature = "live-harness")]
        catalog_core: false,
        #[cfg(feature = "live-harness")]
        pair_core: false,
        #[cfg(all(feature = "live-harness", feature = "js"))]
        external_core: false,
        #[cfg(all(feature = "live-harness", feature = "js"))]
        external_ts: None,
        #[cfg(feature = "live-harness")]
        run_prepared: false,
        #[cfg(feature = "live-harness")]
        fixture_path: None,
        #[cfg(feature = "live-harness")]
        server_root: None,
        nav_paints: None,
        memory_override,
        vault_pass_stdin,
    })
}

/// Harness entry point: every operator flag plus the live, smoke, qualify and
/// fixture flags.
#[cfg(feature = "live-harness")]
pub fn parse_args(
    args: impl IntoIterator<Item = impl AsRef<str>>,
    env_live: Option<&str>,
) -> Result<PanelArgs, (i32, String)> {
    let (flags, rest) = parse_flags(args)?;
    let mut env_live = env_live;
    if flags.qualify_flags.qualify {
        env_live = None;
    }
    #[cfg(feature = "scenario-luau")]
    let (file, live_args) = frontend_core::launch::parse_file_options(rest)
        .map_err(|msg| (2, format!("panel-play: {msg}")))?;
    #[cfg(feature = "scenario-luau")]
    let env_live = if file.is_some() { None } else { env_live };
    #[cfg(not(feature = "scenario-luau"))]
    let live_args = reject_live_file_flags(rest)?;
    let parsed_mode = parse_live_args(live_args, env_live)?;
    #[cfg(feature = "scenario-luau")]
    let mode = resolve_run_mode(parsed_mode, file, &flags.fixture_flags)?;
    #[cfg(not(feature = "scenario-luau"))]
    let mode = resolve_run_mode(parsed_mode, &flags.fixture_flags)?;
    let mode = apply_qualify_flags(mode, flags.qualify_flags, flags.fixture_flags.run_prepared)?;
    validate_mode_requirements(
        &mode,
        #[cfg(feature = "scenario-luau")]
        flags.vault_pass_stdin,
        &flags.fixture_flags,
    )?;
    Ok(PanelArgs {
        mode,
        profile: flags.profile,
        catalog_core: false,
        pair_core: false,
        #[cfg(feature = "js")]
        external_core: false,
        #[cfg(feature = "js")]
        external_ts: flags.external_ts,
        nav_paints: flags.nav_paints,
        memory_override: flags.memory_override,
        run_prepared: flags.fixture_flags.run_prepared,
        fixture_path: flags.fixture_flags.fixture_path,
        server_root: flags.fixture_flags.server_root,
        vault_pass_stdin: flags.vault_pass_stdin,
    })
}

/// The command-line flags parsed before the run mode: memory, vault, profile,
/// navigation paints, fixture and qualify settings.
#[cfg(feature = "live-harness")]
struct ParsedFlags {
    memory_override: Option<bool>,
    vault_pass_stdin: bool,
    profile: frontend_core::launch::ProfileArgs,
    nav_paints: Option<bool>,
    #[cfg(feature = "js")]
    external_ts: Option<PathBuf>,
    fixture_flags: FixtureFlags,
    qualify_flags: QualifyFlags,
}

/// Parse every flag that is not part of the run mode, leaving the remainder
/// for the live/file mode parser.
#[cfg(feature = "live-harness")]
fn parse_flags(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<(ParsedFlags, Vec<String>), (i32, String)> {
    let (memory_override, args) = parse_memory_override(args)?;
    let (vault_pass_stdin, args) = parse_vault_pass_flags(args)?;
    let (profile, rest) = frontend_core::launch::parse_profile_args(args)
        .map_err(|msg| (2, format!("panel-play: {msg}")))?;
    let (nav_paints, rest) = parse_nav_paints(rest)?;
    #[cfg(feature = "js")]
    let (external_ts, rest) = parse_external_ts(rest)?;
    let (fixture_flags, rest) = parse_fixture_flags(rest)?;
    let (qualify_flags, rest) = parse_qualify_flags(rest)?;
    Ok((
        ParsedFlags {
            memory_override,
            vault_pass_stdin,
            profile,
            nav_paints,
            #[cfg(feature = "js")]
            external_ts,
            fixture_flags,
            qualify_flags,
        },
        rest,
    ))
}

#[cfg(all(feature = "live-harness", not(feature = "scenario-luau")))]
/// Reject `--live-file` family flags when the parser lacks Luau file support.
fn reject_live_file_flags(rest: Vec<String>) -> Result<Vec<String>, (i32, String)> {
    if rest.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--live-file"
                | "--case"
                | "--evidence"
                | "--expect"
                | "--seed-pack"
                | "--seed-pack-grant"
        )
    }) {
        return Err((
            2,
            "panel-play: --live-file requires scenario-luau support".into(),
        ));
    }
    Ok(rest)
}

#[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
/// Resolve the run mode from the parsed live mode, an optional File scenario
/// and the fixture flags, rejecting incompatible combinations.
fn resolve_run_mode(
    parsed_mode: RunMode,
    file: Option<frontend_core::launch::FileOptions>,
    fixture_flags: &FixtureFlags,
) -> Result<RunMode, (i32, String)> {
    if let Some(file) = file {
        if fixture_flags.prepare_fixture.is_some() || fixture_flags.run_prepared {
            return Err((
                2,
                "panel-play: File scenarios cannot combine with fixture modes".into(),
            ));
        }
        if !matches!(parsed_mode, RunMode::Interactive) {
            let reason = if parsed_mode.is_smoke() {
                "panel-play: --smoke cannot combine with an explicit File scenario"
            } else {
                "panel-play: File scenarios cannot combine with --live"
            };
            return Err((2, reason.into()));
        }
        return Ok(RunMode::File(file));
    }
    if let Some(name) = fixture_flags.prepare_fixture.as_ref() {
        if matches!(parsed_mode, RunMode::Interactive) {
            return Ok(RunMode::PrepareFixture(name.clone()));
        }
        return Err((
            2,
            "panel-play: --prepare-fixture cannot combine with --live/--smoke".into(),
        ));
    }
    Ok(parsed_mode)
}

#[cfg(all(feature = "live-harness", not(feature = "scenario-luau")))]
/// Resolve the run mode from the parsed live mode and fixture flags.
fn resolve_run_mode(
    parsed_mode: RunMode,
    fixture_flags: &FixtureFlags,
) -> Result<RunMode, (i32, String)> {
    if let Some(name) = fixture_flags.prepare_fixture.as_ref() {
        if matches!(parsed_mode, RunMode::Interactive) {
            return Ok(RunMode::PrepareFixture(name.clone()));
        }
        return Err((
            2,
            "panel-play: --prepare-fixture cannot combine with --live/--smoke".into(),
        ));
    }
    Ok(parsed_mode)
}

/// Reject mode combinations the panel cannot run: a File scenario with
/// `--vault-pass-stdin`, `--smoke` without Luau, or `--run-prepared` outside
/// a `script_` live scenario.
#[cfg(feature = "live-harness")]
fn validate_mode_requirements(
    mode: &RunMode,
    #[cfg(feature = "scenario-luau")] vault_pass_stdin: bool,
    fixture_flags: &FixtureFlags,
) -> Result<(), (i32, String)> {
    #[cfg(feature = "scenario-luau")]
    if mode.is_file() && vault_pass_stdin {
        return Err((
            2,
            "panel-play: File scenarios cannot combine with --vault-pass-stdin".into(),
        ));
    }
    #[cfg(not(feature = "scenario-luau"))]
    if mode.is_smoke() {
        return Err((
            2,
            "panel-play: --smoke requires scenario-luau support".into(),
        ));
    }
    if fixture_flags.run_prepared {
        match mode {
            RunMode::Live(name) if name.starts_with("script_") => {}
            _ => {
                return Err((
                    2,
                    "panel-play: --run-prepared requires --live script_<scenario>".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Consumes `--vault-pass-stdin` and rejects the removed `--vault-pass`
/// (either spelling) without echoing its value.
fn parse_vault_pass_flags(args: Vec<String>) -> Result<(bool, Vec<String>), (i32, String)> {
    let mut from_stdin = false;
    let mut rest = Vec::with_capacity(args.len());
    for arg in args {
        if frontend_core::launch::is_removed_passphrase_flag(&arg) {
            return Err((
                2,
                frontend_core::launch::removed_passphrase_flag_error("panel-play"),
            ));
        }
        if arg == "--vault-pass-stdin" {
            from_stdin = true;
        } else {
            rest.push(arg);
        }
    }
    Ok((from_stdin, rest))
}

#[derive(Debug, Default)]
#[cfg(feature = "live-harness")]
struct FixtureFlags {
    prepare_fixture: Option<String>,
    run_prepared: bool,
    fixture_path: Option<PathBuf>,
    server_root: Option<PathBuf>,
}

#[cfg(feature = "live-harness")]
fn parse_fixture_flags(args: Vec<String>) -> Result<(FixtureFlags, Vec<String>), (i32, String)> {
    let mut flags = FixtureFlags::default();
    let mut rest = Vec::with_capacity(args.len());
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--prepare-fixture" => {
                let Some(name) = it.next() else {
                    return Err((
                        2,
                        "panel-play: --prepare-fixture needs a scenario name".into(),
                    ));
                };
                if frontend_core::live::Scenario::get(&name).is_none() {
                    return Err((
                        2,
                        format!("panel-play: unknown prepare-fixture scenario {name}"),
                    ));
                }
                flags.prepare_fixture = Some(name);
            }
            "--run-prepared" => flags.run_prepared = true,
            "--fixture-path" => {
                let Some(raw) = it.next() else {
                    return Err((2, "panel-play: --fixture-path needs a path".into()));
                };
                flags.fixture_path = Some(PathBuf::from(raw));
            }
            "--server-root" => {
                let Some(raw) = it.next() else {
                    return Err((2, "panel-play: --server-root needs a path".into()));
                };
                flags.server_root = Some(PathBuf::from(raw));
            }
            _ => rest.push(arg),
        }
    }
    if flags.prepare_fixture.is_some() && flags.run_prepared {
        return Err((
            2,
            "panel-play: --prepare-fixture and --run-prepared are mutually exclusive".into(),
        ));
    }
    Ok((flags, rest))
}

#[derive(Debug, Default)]
#[cfg(feature = "live-harness")]
struct QualifyFlags {
    qualify: bool,
    hold_s: Option<u64>,
    receipt: Option<PathBuf>,
}

/// Consumes `--qualify`, `--qualify-hold <seconds>` and
/// `--qualify-receipt <path>`; the rest is left for the mode parser.
#[cfg(feature = "live-harness")]
fn parse_qualify_flags(args: Vec<String>) -> Result<(QualifyFlags, Vec<String>), (i32, String)> {
    let mut flags = QualifyFlags::default();
    let mut rest = Vec::with_capacity(args.len());
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--qualify" => flags.qualify = true,
            "--qualify-hold" => {
                let Some(raw) = it.next() else {
                    return Err((
                        2,
                        "panel-play: --qualify-hold needs a number of seconds".into(),
                    ));
                };
                let seconds = raw
                    .parse::<u64>()
                    .ok()
                    .filter(|seconds| *seconds <= crate::qualify::MAX_HOLD_S);
                let Some(seconds) = seconds else {
                    return Err((
                        2,
                        format!(
                            "panel-play: --qualify-hold expects a whole number of seconds from 0 to {}, got {raw}",
                            crate::qualify::MAX_HOLD_S
                        ),
                    ));
                };
                flags.hold_s = Some(seconds);
            }
            "--qualify-receipt" => {
                let Some(raw) = it.next() else {
                    return Err((2, "panel-play: --qualify-receipt needs a path".into()));
                };
                flags.receipt = Some(PathBuf::from(raw));
            }
            _ => rest.push(arg),
        }
    }
    Ok((flags, rest))
}

/// Fold qualify flags into a whole-deadline render_smoke File run.
#[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
fn apply_qualify_flags(
    mode: RunMode,
    flags: QualifyFlags,
    run_prepared: bool,
) -> Result<RunMode, (i32, String)> {
    if !flags.qualify {
        if flags.hold_s.is_some() || flags.receipt.is_some() {
            return Err((
                2,
                "panel-play: --qualify-hold and --qualify-receipt need --qualify".into(),
            ));
        }
        return Ok(mode);
    }
    if run_prepared || !matches!(mode, RunMode::Interactive) {
        return Err((
            2,
            "panel-play: --qualify cannot combine with --live/--smoke/--prepare-fixture/--run-prepared"
                .into(),
        ));
    }
    Ok(RunMode::Qualify {
        file: smoke_file_options(),
        config: crate::qualify::QualifyConfig {
            hold_s: flags.hold_s.unwrap_or(crate::qualify::DEFAULT_HOLD_S),
            receipt: flags.receipt,
        },
    })
}

/// The parser remains useful without the Luau feature, but qualify is a
/// scenario-backed run and must not silently degrade to a table scenario.
#[cfg(all(feature = "live-harness", not(feature = "scenario-luau")))]
fn apply_qualify_flags(
    mode: RunMode,
    flags: QualifyFlags,
    _run_prepared: bool,
) -> Result<RunMode, (i32, String)> {
    if flags.qualify {
        return Err((
            2,
            "panel-play: --qualify requires scenario-luau support".into(),
        ));
    }
    if flags.hold_s.is_some() || flags.receipt.is_some() {
        return Err((
            2,
            "panel-play: --qualify-hold and --qualify-receipt need --qualify".into(),
        ));
    }
    Ok(mode)
}

#[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
fn smoke_file_options() -> frontend_core::launch::FileOptions {
    let (options, rest) = frontend_core::launch::parse_file_options(["--live", "render_smoke"])
        .expect("render_smoke is registered as a File scenario");
    debug_assert!(rest.is_empty());
    options.expect("render_smoke parser selects a File scenario")
}

fn parse_memory_override(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<(Option<bool>, Vec<String>), (i32, String)> {
    let mut value = None;
    let mut rest = Vec::new();
    for arg in args {
        let arg = arg.as_ref();
        let next = match arg {
            "--lowmem" => Some(true),
            "--highmem" => Some(false),
            _ => None,
        };
        if let Some(next) = next {
            if value.is_some_and(|current| current != next) {
                return Err((2, "panel-play: --lowmem and --highmem conflict".into()));
            }
            value = Some(next);
        } else {
            rest.push(arg.to_string());
        }
    }
    Ok((value, rest))
}

#[cfg(feature = "live-harness")]
fn parse_nav_paints(args: Vec<String>) -> Result<(Option<bool>, Vec<String>), (i32, String)> {
    let mut value = None;
    let mut rest = Vec::with_capacity(args.len());
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if arg != "--nav-paints" {
            rest.push(arg);
            continue;
        }
        let Some(raw) = it.next() else {
            return Err((2, "panel-play: --nav-paints needs on or off".into()));
        };
        value = Some(match raw.as_str() {
            "on" => true,
            "off" => false,
            _ => {
                return Err((
                    2,
                    format!("panel-play: --nav-paints expects on or off, got {raw}"),
                ))
            }
        });
    }
    Ok((value, rest))
}

#[cfg(all(feature = "live-harness", feature = "js"))]
fn parse_external_ts(args: Vec<String>) -> Result<(Option<PathBuf>, Vec<String>), (i32, String)> {
    let mut value = None;
    let mut rest = Vec::with_capacity(args.len());
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if arg != "--external-ts" {
            rest.push(arg);
            continue;
        }
        let Some(raw) = it.next() else {
            return Err((2, "panel-play: --external-ts needs an absolute path".into()));
        };
        let path = PathBuf::from(&raw);
        if !path.is_absolute() {
            return Err((
                2,
                format!("panel-play: --external-ts {raw} is relative; pass an absolute path"),
            ));
        }
        value = Some(path);
    }
    Ok((value, rest))
}

impl RunMode {
    /// The `--live` harness name, `None` for interactive and File modes.
    #[cfg(feature = "live-harness")]
    pub(super) fn live_name(&self) -> Option<&str> {
        match self {
            RunMode::Live(name) => Some(name),
            _ => None,
        }
    }

    #[cfg(feature = "live-harness")]
    fn is_smoke(&self) -> bool {
        #[cfg(feature = "scenario-luau")]
        {
            matches!(self, RunMode::Smoke(_))
        }
        #[cfg(not(feature = "scenario-luau"))]
        {
            matches!(self, RunMode::Smoke)
        }
    }

    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    pub(super) fn qualify_config(&self) -> Option<&crate::qualify::QualifyConfig> {
        match self {
            RunMode::Qualify { config, .. } => Some(config),
            _ => None,
        }
    }
    #[cfg(all(feature = "live-harness", not(feature = "scenario-luau")))]
    pub(super) fn qualify_config(&self) -> Option<&crate::qualify::QualifyConfig> {
        None
    }

    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    pub(super) fn is_file(&self) -> bool {
        matches!(
            self,
            RunMode::File(_) | RunMode::Smoke(_) | RunMode::Qualify { .. }
        )
    }
    #[cfg(all(feature = "live-harness", not(feature = "scenario-luau")))]
    pub(super) fn is_file(&self) -> bool {
        false
    }

    #[cfg(feature = "live-harness")]
    pub(super) fn prepare_fixture_name(&self) -> Option<&str> {
        match self {
            RunMode::PrepareFixture(name) => Some(name),
            _ => None,
        }
    }
}

/// `--live NAME` wins over `BOT_LIVE` (empty env ignored); `--smoke` wins over both. Table IDs
/// accept bare and `script_` names; File IDs only with `scenario-luau`. Unknown names or flags
/// → `Err((2, msg))`; `--help`/`-h` → `Err((0, usage))`.
#[cfg(feature = "live-harness")]
pub fn parse_live_args(
    args: impl IntoIterator<Item = impl AsRef<str>>,
    env_live: Option<&str>,
) -> Result<RunMode, (i32, String)> {
    let mut live = env_live.filter(|s| !s.is_empty()).map(str::to_string);
    let mut smoke = false;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_ref() {
            "--live" => {
                let Some(name) = it.next() else {
                    return Err((2, "panel-play: --live needs a name".into()));
                };
                live = Some(name.as_ref().to_string());
            }
            "--smoke" => smoke = true,
            "--help" | "-h" => return Err((0, LIVE_USAGE.into())),
            other => return Err((2, format!("panel-play: unknown {other}"))),
        }
    }
    if smoke {
        #[cfg(feature = "scenario-luau")]
        let mode = RunMode::Smoke(smoke_file_options());
        #[cfg(not(feature = "scenario-luau"))]
        let mode = RunMode::Smoke;
        return Ok(mode);
    }
    match live {
        Some(name) => live_name_mode(&name),
        None => Ok(RunMode::Interactive),
    }
}

/// Resolve a `--live`/`BOT_LIVE` name to its run mode, rejecting unknown names.
#[cfg(feature = "live-harness")]
fn live_name_mode(name: &str) -> Result<RunMode, (i32, String)> {
    #[cfg(feature = "scenario-luau")]
    if let Some(mode) = live_file_mode(name)? {
        return Ok(mode);
    }
    if name != "null_raster"
        && name != "stress50"
        && name != "stress50_full"
        && !live_script_ok(name)
    {
        return Err((2, LIVE_USAGE.into()));
    }
    Ok(RunMode::Live(name.to_string()))
}

#[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
/// When `--live NAME` names a registered File scenario, build its run mode.
fn live_file_mode(name: &str) -> Result<Option<RunMode>, (i32, String)> {
    let (file, rest) = frontend_core::launch::parse_file_options(["--live", name])
        .map_err(|msg| (2, format!("panel-play: {msg}")))?;
    if let Some(file) = file {
        debug_assert!(rest.is_empty());
        return Ok(Some(RunMode::File(file)));
    }
    Ok(None)
}

/// Whether a bare `--live` name is an accepted table or `script_` scenario.
#[cfg(feature = "live-harness")]
fn live_script_ok(name: &str) -> bool {
    name.strip_prefix("script_").is_some_and(|n| {
        #[cfg(feature = "js")]
        let external_loader = n == frontend_core::live::external_loader_scenario_name();
        #[cfg(not(feature = "js"))]
        let external_loader = false;
        #[cfg(feature = "scenario-luau")]
        let registered = frontend_core::live::Scenario::is_registered(n);
        #[cfg(not(feature = "scenario-luau"))]
        let registered = frontend_core::live::Scenario::is_table_registered(n);
        external_loader || registered
    })
}
