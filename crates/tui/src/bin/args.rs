//! Command-line arguments: the operator flags `tui-play` parses, the proof
//! flags only `tui-harness` adds, run modes and live scenario lookup.

use super::*;

/// What this run should do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunMode {
    /// Interactive operator panel.
    Interactive,
    /// `--live script_<name>`: PASS/FAIL from the scenario runner.
    #[cfg(feature = "live-harness")]
    Live(String),
    /// `--live-file`: PASS/FAIL from the generic file runner.
    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    File,
}

/// Parsed flags.
#[derive(Debug)]
pub struct Args {
    /// `--vault-pass-stdin`: passphrase from piped stdin (never an argument
    /// or env var; hidden prompt on a terminal).
    pub pass_stdin: bool,
    pub users: Vec<String>,
    /// `--live script_<name>` (or `BOT_LIVE`): the scenario to prove.
    #[cfg(feature = "live-harness")]
    pub live: Option<String>,
    /// `--live-file`: an authored scenario file and its evidence options.
    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    pub file: Option<frontend_core::launch::FileOptions>,
    pub world: Option<u16>,
    pub profile: frontend_core::launch::ProfileArgs,
    /// `--catalog-core`: qualify the `--live` run under the shared catalog
    /// core witness (the panel `catalog_watch` mode).
    #[cfg(feature = "live-harness")]
    pub catalog_core: bool,
    /// `--pair-core`: qualify a paired `--live` run under the shared pair
    /// witness (the panel `pair_watch` mode).
    #[cfg(feature = "live-harness")]
    pub pair_core: bool,
    /// `--map-bundle OUT`: release packaging only; bake the shipped WalkTo
    /// map bundle (catalogue and terrain) for `--revision`, `--cache` and
    /// `--unpack` under `OUT` and exit.
    pub map_bundle: Option<PathBuf>,
    /// `--vector-demo`: standalone phosphor scenes, no vault/login/server.
    pub vector_demo: bool,
    /// `--vector-scene N`: starting demo scene (`1..=4`).
    pub vector_scene: Option<u8>,
    /// `--vector-models`: NPC cache-model wireframes (implies the demo).
    pub vector_models: bool,
    /// `--glyphs braille|quad|ascii`: the glyph set the 3D viewport and the
    /// inventory grid draw with, instead of the one the terminal suggests.
    pub glyphs: Option<crate::vector::widget::Glyphs>,
    /// `--tern` (experimental): draw the cockpit over the Tern Surface
    /// Protocol when Tern answers, else the Ratatui terminal app.
    pub tern: bool,
}

const USAGE: &str = "usage: tui-play [--profile NAME|--rs2b2t] [--revision 274|289] \
         [--host HOST] [--port PORT] [--asset-host HOST] [--http-port PORT] \
         [--engine DIR] [--cache DIR] [--unpack DIR] [--nav-pack PATH] [--nav-flags PATH] \
         [--content DIR] [--catalog DIR] [--cache-manifest DIR] [--vault-pass-stdin] \
         [--world N] [--user USER]... \
         [--vector-demo [--vector-scene 1-4] | --vector-models] [--glyphs braille|quad|ascii] \
         [--tern (experimental: Tern Surface Protocol cockpit; works with --vector-demo)] \
         (default user: first profile in saved order)\n\
         release packaging: tui-play --map-bundle OUT --revision 274|289 --cache JAG_DIR \
         --unpack SNAPSHOT_ROOT (bakes the shipped WalkTo map bundle into OUT/map/<revision>)";

#[cfg(feature = "live-harness")]
const HARNESS_USAGE: &str = "usage: tui-harness [tui-play flags] \
         [--live script_<name> [--catalog-core | --pair-core] | --live-file PATH [--case NAME] \
         [--evidence PATH] [--expect engine|content|crc=VALUE] [--seed-pack PATH] [--seed-pack-grant ID]] \
         (BOT_LIVE=script_<name> and BOT_LIVE_CORE=catalog|pair are the environment forms)";

pub(super) fn exit_after_work_shutdown(code: i32) -> ! {
    let code = match frontend_core::process::shutdown_background_work() {
        Ok(()) => code,
        Err(error) => {
            api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "background work shutdown: {error}");
            1
        }
    };
    api::hostlog::exit_process(code)
}

/// Usage on stderr for a bad invocation (exit 2, the CLI family's convention).
pub(super) fn usage() -> ! {
    eprintln!("{USAGE}");
    exit_after_work_shutdown(2);
}

/// The parsed flags, or the usage text (stdout and exit 0 for `--help`,
/// stderr and exit 2 after the error otherwise).
fn args_or_exit(parsed: Result<Args, String>, usage_text: &str) -> Args {
    match parsed {
        Ok(args) => args,
        Err(msg) if msg == "usage" => {
            println!("{usage_text}");
            exit_after_work_shutdown(0);
        }
        Err(msg) => {
            eprintln!("{msg}");
            eprintln!("{usage_text}");
            exit_after_work_shutdown(2);
        }
    }
}

fn need_value(
    it: &mut impl Iterator<Item = impl AsRef<str>>,
    flag: &str,
) -> Result<String, String> {
    it.next()
        .map(|s| s.as_ref().to_string())
        .ok_or_else(|| format!("tui-play: {flag} needs a value"))
}

/// `BOT_LIVE_CORE=catalog|pair`, the environment form of `--catalog-core` /
/// `--pair-core` for harnesses that only pass environment. Empty is unset.
#[cfg(feature = "live-harness")]
fn live_core_from_env(value: Option<&str>) -> Result<(bool, bool), String> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok((false, false)),
        Some("catalog") => Ok((true, false)),
        Some("pair") => Ok((false, true)),
        Some(other) => Err(format!(
            "tui-play: BOT_LIVE_CORE={other:?}: expected catalog or pair"
        )),
    }
}

/// The operator flags of this process's command line.
pub fn parse_args() -> Args {
    args_or_exit(parse_operator_args(env::args().skip(1)), USAGE)
}

/// The operator and proof flags of this process's command line.
#[cfg(feature = "live-harness")]
pub fn parse_harness_args() -> Args {
    args_or_exit(parse_args_from(env::args().skip(1)), HARNESS_USAGE)
}

/// Flags with every harness field unset; the shared server/profile flags
/// are consumed first by host-play.
fn operator_defaults(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<(Args, Vec<String>), String> {
    let (profile, rest) =
        frontend_core::launch::parse_profile_args(args).map_err(|e| format!("tui-play: {e}"))?;
    let parsed = Args {
        pass_stdin: false,
        world: None,
        users: Vec::new(),
        #[cfg(feature = "live-harness")]
        live: None,
        #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
        file: None,
        profile,
        #[cfg(feature = "live-harness")]
        catalog_core: false,
        #[cfg(feature = "live-harness")]
        pair_core: false,
        map_bundle: None,
        vector_demo: false,
        vector_scene: None,
        vector_models: false,
        glyphs: None,
        tern: false,
    };
    Ok((parsed, rest))
}

/// Walk `rest`, handing each flag to `apply`; `apply` returns whether it
/// knew the flag.
fn apply_flags(
    rest: Vec<String>,
    mut apply: impl FnMut(&mut std::vec::IntoIter<String>, &str) -> Result<bool, String>,
) -> Result<(), String> {
    let mut it = rest.into_iter();
    while let Some(arg) = it.next() {
        if frontend_core::launch::is_removed_passphrase_flag(&arg) {
            return Err(frontend_core::launch::removed_passphrase_flag_error(
                "tui-play",
            ));
        }
        if matches!(arg.as_str(), "--help" | "-h") {
            return Err("usage".into());
        }
        if !apply(&mut it, &arg)? {
            return Err(format!("tui-play: unknown {arg}"));
        }
    }
    Ok(())
}

/// Testable operator CLI parse: the flags `tui-play` ships. Proof flags and
/// `BOT_LIVE` / `BOT_LIVE_CORE` are not read here.
pub fn parse_operator_args(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<Args, String> {
    let (mut parsed, rest) = operator_defaults(args)?;
    apply_flags(rest, |it, arg| apply_operator_flag(it, &mut parsed, arg))?;
    validate_operator_args(&parsed)?;
    Ok(parsed)
}

/// Testable harness CLI parse: every operator flag plus the proof flags.
/// `--live NAME` wins over `BOT_LIVE`, a core flag over `BOT_LIVE_CORE`;
/// empty env is ignored.
#[cfg(feature = "live-harness")]
pub fn parse_args_from(args: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Args, String> {
    let (mut parsed, rest) = operator_defaults(args)?;
    #[cfg(feature = "scenario-luau")]
    let rest = {
        let (file, rest) = frontend_core::launch::parse_file_options(rest)
            .map_err(|error| format!("tui-play: {error}"))?;
        parsed.file = file;
        rest
    };
    #[cfg(not(feature = "scenario-luau"))]
    let rest = reject_file_flags(rest)?;
    (parsed.catalog_core, parsed.pair_core) =
        live_core_from_env(env::var("BOT_LIVE_CORE").ok().as_deref())?;
    parsed.live = env::var("BOT_LIVE").ok().filter(|s| !s.is_empty());
    let mut core_flags: Option<(bool, bool)> = None;
    apply_flags(rest, |it, arg| {
        Ok(apply_harness_flag(it, &mut parsed, &mut core_flags, arg)?
            || apply_operator_flag(it, &mut parsed, arg)?)
    })?;
    if let Some((catalog_core, pair_core)) = core_flags {
        parsed.catalog_core = catalog_core;
        parsed.pair_core = pair_core;
    }
    validate_harness_args(&parsed)?;
    validate_operator_args(&parsed)?;
    Ok(parsed)
}

#[cfg(all(feature = "live-harness", not(feature = "scenario-luau")))]
fn reject_file_flags(rest: Vec<String>) -> Result<Vec<String>, String> {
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
        return Err("tui-play: --live-file requires scenario-luau support".into());
    }
    Ok(rest)
}

fn parse_world(value: String) -> Result<u16, String> {
    value
        .parse::<u16>()
        .ok()
        .filter(|n| *n != 0)
        .ok_or_else(|| "tui-play: --world needs a positive world number".to_string())
}

fn parse_glyphs(value: &str) -> Result<crate::vector::widget::Glyphs, String> {
    crate::vector::widget::Glyphs::parse(value)
        .ok_or_else(|| "tui-play: --glyphs needs braille, quad or ascii".to_string())
}

fn parse_vector_scene(value: String) -> Result<u8, String> {
    value
        .parse::<u8>()
        .ok()
        .filter(|n| (1..=4).contains(n))
        .ok_or_else(|| "tui-play: --vector-scene needs 1, 2, 3 or 4".to_string())
}

fn apply_operator_flag(
    it: &mut impl Iterator<Item = impl AsRef<str>>,
    parsed: &mut Args,
    arg: &str,
) -> Result<bool, String> {
    match arg {
        "--vault-pass-stdin" => parsed.pass_stdin = true,
        "--user" | "--world" | "--map-bundle" | "--glyphs" => apply_value_flag(arg, parsed, it)?,
        "--vector-demo" | "--vector-models" | "--vector-scene" => {
            apply_vector_flag(arg, parsed, it)?
        }
        "--tern" => parsed.tern = true,
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(feature = "live-harness")]
fn apply_harness_flag(
    it: &mut impl Iterator<Item = impl AsRef<str>>,
    parsed: &mut Args,
    core_flags: &mut Option<(bool, bool)>,
    arg: &str,
) -> Result<bool, String> {
    match arg {
        "--live" => parsed.live = Some(need_value(it, "--live")?),
        "--catalog-core" => core_flags.get_or_insert((false, false)).0 = true,
        "--pair-core" => core_flags.get_or_insert((false, false)).1 = true,
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_value_flag(
    arg: &str,
    parsed: &mut Args,
    it: &mut impl Iterator<Item = impl AsRef<str>>,
) -> Result<(), String> {
    match arg {
        "--user" => parsed.users.push(need_value(it, "--user")?),
        "--world" => parsed.world = Some(parse_world(need_value(it, "--world")?)?),
        "--glyphs" => parsed.glyphs = Some(parse_glyphs(&need_value(it, "--glyphs")?)?),
        _ => parsed.map_bundle = Some(PathBuf::from(need_value(it, "--map-bundle")?)),
    }
    Ok(())
}

fn apply_vector_flag(
    arg: &str,
    parsed: &mut Args,
    it: &mut impl Iterator<Item = impl AsRef<str>>,
) -> Result<(), String> {
    match arg {
        "--vector-demo" => parsed.vector_demo = true,
        "--vector-models" => {
            parsed.vector_models = true;
            parsed.vector_demo = true;
        }
        _ => parsed.vector_scene = Some(parse_vector_scene(need_value(it, "--vector-scene")?)?),
    }
    Ok(())
}

fn validate_operator_args(parsed: &Args) -> Result<(), String> {
    if parsed.vector_models && parsed.vector_scene.is_some() {
        return Err("tui-play: --vector-scene picks a demo scene, not a model".into());
    }
    if parsed.tern && parsed.map_bundle.is_some() {
        return Err(
            "tui-play: --tern draws the interactive cockpit or --vector-demo, not --map-bundle"
                .into(),
        );
    }
    if parsed.map_bundle.is_some()
        && (!parsed.profile.has_revision()
            || !parsed.profile.has_cache_dir()
            || !parsed.profile.has_unpack_dir())
    {
        return Err("tui-play: --map-bundle needs --revision, --cache and --unpack".into());
    }
    Ok(())
}

/// The proof flags' own conflicts, checked before the operator ones.
#[cfg(feature = "live-harness")]
fn validate_harness_args(parsed: &Args) -> Result<(), String> {
    #[cfg(feature = "scenario-luau")]
    validate_luau_conflicts(parsed)?;
    #[cfg(feature = "scenario-luau")]
    let file = parsed.file.is_some();
    #[cfg(not(feature = "scenario-luau"))]
    let file = false;
    if (parsed.catalog_core || parsed.pair_core) && parsed.live.is_none() {
        return Err(
            "tui-play: --catalog-core/--pair-core qualify a --live script_<name> run".into(),
        );
    }
    if parsed.vector_demo && parsed.live.is_some() {
        return Err("tui-play: --vector-demo / --vector-models cannot run with --live".into());
    }
    if parsed.tern && (parsed.live.is_some() || file) {
        return Err(
            "tui-play: --tern draws the interactive cockpit or --vector-demo, not --live or --live-file"
                .into(),
        );
    }
    if parsed.map_bundle.is_some() && parsed.live.is_some() {
        return Err("tui-play: --map-bundle cannot run with --live".into());
    }
    Ok(())
}

#[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
fn validate_luau_conflicts(parsed: &Args) -> Result<(), String> {
    if parsed.file.is_some()
        && (parsed.live.is_some()
            || parsed.catalog_core
            || parsed.pair_core
            || parsed.map_bundle.is_some()
            || parsed.pass_stdin
            || parsed.vector_demo
            || !parsed.users.is_empty())
    {
        return Err(
            "tui-play: --live-file cannot combine with --live, --catalog-core, --pair-core, --map-bundle, --vault-pass-stdin, --vector-demo, --vector-models or --user".into(),
        );
    }
    Ok(())
}

/// The `--live` scenario, `Err` when the name is not a `script_<name>`; a
/// runtime-selected factory's own startup error keeps its text instead of
/// reading as an unknown name.
#[cfg(feature = "live-harness")]
pub fn live_scenario(name: &str) -> Result<frontend_core::live::Scenario, String> {
    let script = name
        .strip_prefix("script_")
        .ok_or_else(|| format!("tui-play: --live {name}: only script_<name> is supported"))?;
    frontend_core::live::Scenario::try_get(script)
        .map_err(|error| format!("tui-play: --live {name}: {error}"))?
        .ok_or_else(|| format!("tui-play: --live {name}: unknown scenario"))
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
