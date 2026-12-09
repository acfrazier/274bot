//! Command-line arguments of `tui-play`: run modes, flags and live scenario lookup.

use super::*;

/// What `tui-play` should do this run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunMode {
    /// Interactive operator panel.
    Interactive,
    /// `--live script_<name>`: PASS/FAIL from the scenario runner.
    Live(String),
    /// `--live-file`: PASS/FAIL from the generic file runner.
    #[cfg(feature = "scenario-luau")]
    File,
}

/// Parsed `tui-play` flags.
#[derive(Debug)]
pub struct Args {
    /// `--vault-pass-stdin`: passphrase from piped stdin (never an argument
    /// or env var; hidden prompt on a terminal).
    pub pass_stdin: bool,
    pub users: Vec<String>,
    pub live: Option<String>,
    /// `--live-file`: an authored scenario file and its evidence options.
    #[cfg(feature = "scenario-luau")]
    pub file: Option<frontend_core::launch::FileOptions>,
    pub world: Option<u16>,
    pub profile: frontend_core::launch::ProfileArgs,
    /// `--catalog-core`: qualify the `--live` run under the shared catalog
    /// core witness (the panel `catalog_watch` mode).
    pub catalog_core: bool,
    /// `--pair-core`: qualify a paired `--live` run under the shared pair
    /// witness (the panel `pair_watch` mode).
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
         [--world N] [--live script_<name> [--catalog-core | --pair-core] | --live-file PATH [--case NAME] [--evidence PATH] [--expect engine|content|crc=VALUE] [--seed-pack PATH] [--seed-pack-grant ID]] [--user USER]... \
         [--vector-demo [--vector-scene 1-4] | --vector-models] [--glyphs braille|quad|ascii] \
         [--tern (experimental: Tern Surface Protocol cockpit; works with --vector-demo)] \
         (default user: first profile in saved order)\n\
         release packaging: tui-play --map-bundle OUT --revision 274|289 --cache JAG_DIR \
         --unpack SNAPSHOT_ROOT (bakes the shipped WalkTo map bundle into OUT/map/<revision>)";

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

/// `--live NAME` wins over `BOT_LIVE`, a core flag over `BOT_LIVE_CORE`;
/// empty env is ignored. Shared server/profile flags are consumed first by
/// host-play.
pub fn parse_args() -> Args {
    match parse_args_from(env::args().skip(1)) {
        Ok(args) => args,
        Err(msg) if msg == "usage" => {
            println!("{USAGE}");
            exit_after_work_shutdown(0);
        }
        Err(msg) => {
            eprintln!("{msg}");
            usage();
        }
    }
}

/// Testable CLI parse.
pub fn parse_args_from(args: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Args, String> {
    let (profile, rest) =
        frontend_core::launch::parse_profile_args(args).map_err(|e| format!("tui-play: {e}"))?;
    #[cfg(feature = "scenario-luau")]
    let (file, rest) = frontend_core::launch::parse_file_options(rest)
        .map_err(|error| format!("tui-play: {error}"))?;
    #[cfg(not(feature = "scenario-luau"))]
    let rest = reject_file_flags(rest)?;
    let (catalog_core, pair_core) = live_core_from_env(env::var("BOT_LIVE_CORE").ok().as_deref())?;
    let mut parsed = Args {
        pass_stdin: false,
        world: None,
        users: Vec::new(),
        live: env::var("BOT_LIVE").ok().filter(|s| !s.is_empty()),
        #[cfg(feature = "scenario-luau")]
        file,
        profile,
        catalog_core,
        pair_core,
        map_bundle: None,
        vector_demo: false,
        vector_scene: None,
        vector_models: false,
        glyphs: None,
        tern: false,
    };
    let mut core_flags: Option<(bool, bool)> = None;
    let mut it = rest.into_iter();
    while let Some(arg) = it.next() {
        if frontend_core::launch::is_removed_passphrase_flag(arg.as_ref()) {
            return Err(frontend_core::launch::removed_passphrase_flag_error(
                "tui-play",
            ));
        }
        apply_flag(&mut it, &mut parsed, &mut core_flags, arg.as_ref())?;
    }
    if let Some((catalog_core, pair_core)) = core_flags {
        parsed.catalog_core = catalog_core;
        parsed.pair_core = pair_core;
    }
    validate_args(&parsed)?;
    Ok(parsed)
}

#[cfg(not(feature = "scenario-luau"))]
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

fn apply_flag(
    it: &mut impl Iterator<Item = impl AsRef<str>>,
    parsed: &mut Args,
    core_flags: &mut Option<(bool, bool)>,
    arg: &str,
) -> Result<(), String> {
    match arg {
        "--vault-pass-stdin" => parsed.pass_stdin = true,
        "--user" | "--world" | "--live" | "--map-bundle" | "--glyphs" => {
            apply_value_flag(arg, parsed, it)?
        }
        "--vector-demo" | "--vector-models" | "--vector-scene" => {
            apply_vector_flag(arg, parsed, it)?
        }
        "--catalog-core" | "--pair-core" => apply_core_flag(arg, core_flags),
        "--tern" => parsed.tern = true,
        "--help" | "-h" => return Err("usage".into()),
        other => return Err(format!("tui-play: unknown {other}")),
    }
    Ok(())
}

fn apply_value_flag(
    arg: &str,
    parsed: &mut Args,
    it: &mut impl Iterator<Item = impl AsRef<str>>,
) -> Result<(), String> {
    match arg {
        "--user" => parsed.users.push(need_value(it, "--user")?),
        "--world" => parsed.world = Some(parse_world(need_value(it, "--world")?)?),
        "--live" => parsed.live = Some(need_value(it, "--live")?),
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

fn apply_core_flag(arg: &str, core_flags: &mut Option<(bool, bool)>) {
    match arg {
        "--catalog-core" => core_flags.get_or_insert((false, false)).0 = true,
        _ => core_flags.get_or_insert((false, false)).1 = true,
    }
}

fn validate_args(parsed: &Args) -> Result<(), String> {
    #[cfg(feature = "scenario-luau")]
    validate_luau_conflicts(parsed)?;
    if (parsed.catalog_core || parsed.pair_core) && parsed.live.is_none() {
        return Err(
            "tui-play: --catalog-core/--pair-core qualify a --live script_<name> run".into(),
        );
    }
    validate_vector_conflicts(parsed)?;
    validate_tern_conflicts(parsed)?;
    if parsed.map_bundle.is_some()
        && (!parsed.profile.has_revision()
            || !parsed.profile.has_cache_dir()
            || !parsed.profile.has_unpack_dir()
            || parsed.live.is_some())
    {
        return Err(
            "tui-play: --map-bundle needs --revision, --cache and --unpack (and no --live)".into(),
        );
    }
    Ok(())
}

#[cfg(feature = "scenario-luau")]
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

fn validate_vector_conflicts(parsed: &Args) -> Result<(), String> {
    if parsed.vector_demo && parsed.live.is_some() {
        return Err("tui-play: --vector-demo / --vector-models cannot run with --live".into());
    }
    if parsed.vector_models && parsed.vector_scene.is_some() {
        return Err("tui-play: --vector-scene picks a demo scene, not a model".into());
    }
    Ok(())
}

fn validate_tern_conflicts(parsed: &Args) -> Result<(), String> {
    #[cfg(feature = "scenario-luau")]
    let file = parsed.file.is_some();
    #[cfg(not(feature = "scenario-luau"))]
    let file = false;
    if parsed.tern && (parsed.live.is_some() || file || parsed.map_bundle.is_some()) {
        return Err(
            "tui-play: --tern draws the interactive cockpit or --vector-demo, not --live, --live-file or --map-bundle"
                .into(),
        );
    }
    Ok(())
}

/// The `--live` scenario, `Err` when the name is not a `script_<name>`; a
/// runtime-selected factory's own startup error keeps its text instead of
/// reading as an unknown name.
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
