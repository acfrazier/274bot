use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::env::{clear_cargo_run_package_environment, io_error, run_logged};
use super::test_files::layout_violations;
use super::{KISS_VERSION, Options, Step};

const KISS_IGNORE_PREFIXES: &[&str] = &[
    "vendor",
    "crates/client",
    "crates/script-js/schema/generated",
    "crates/script-js/tests/upstream",
];

/// Tool packages, each checked as its own graph alongside every crate.
pub(super) const KISS_TOOL_PACKAGES: &[&str] = &[
    "tools/xtask",
    "tools/seed-calc",
    "tools/perf/npr-proof",
    "tools/live-map",
    "tools/docs-check",
    "tools/lint-ratchet",
    "tools/local-data",
    "tools/nightly",
    "tools/perf-budget",
    "tools/release",
    "tools/ci",
];

/// Cross-crate duplication groups checked via `kiss dry` after per-crate checks.
pub(super) const KISS_CROSS_CRATE_GROUPS: &[(&str, &[&str])] = &[
    ("cross-crate/frontend", &["frontend-core", "panel", "tui"]),
    ("cross-crate/script", &["script", "script-js"]),
    (
        "cross-crate/nav",
        &["nav-bake", "nav-planner", "nav-executor"],
    ),
];

/// One kiss graph: the name it is reported under and the paths it checks.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct KissTarget {
    pub(super) name: String,
    pub(super) paths: Vec<String>,
}

struct KissEnv<'a> {
    step: &'a Step,
    binary: &'a Path,
    config: &'a Path,
    root: &'a Path,
}

pub(super) fn kiss_step(
    step: &Step,
    root: &Path,
    options: &Options,
    log: &mut File,
) -> Result<i32, String> {
    let config = require_kiss_config(root)?;
    let binary = ensure_kiss(&options.cache_dir, log)?;
    clear_kiss_cache(root)?;
    let mut failed = Vec::new();
    let layout = layout_violations(root)?;
    for violation in &layout {
        writeln!(log, "test layout: {violation}").map_err(io_error)?;
    }
    if !layout.is_empty() {
        failed.push("test-file layout".to_owned());
    }
    let env = KissEnv {
        step,
        binary: &binary,
        config: &config,
        root,
    };
    let raw_paths = env::var("KISS_PATHS").ok();
    let targets = kiss_targets(root, raw_paths.as_deref())?;
    for target in &targets {
        run_target_check(&env, target, log, &mut failed)?;
    }
    if raw_paths.as_deref().unwrap_or_default().trim().is_empty() {
        run_cross_crate_dry_groups(&env, log, &mut failed)?;
    }
    if failed.is_empty() {
        return Ok(0);
    }
    writeln!(log, "{} failed: {}", step.name, failed.join(", ")).map_err(io_error)?;
    Ok(1)
}

fn run_target_check(
    env: &KissEnv<'_>,
    target: &KissTarget,
    log: &mut File,
    failed: &mut Vec<String>,
) -> Result<(), String> {
    writeln!(
        log,
        "== {}: {} --config {} check [{}] ({})",
        env.step.name,
        env.binary.display(),
        env.config.display(),
        target.name,
        target.paths.join(" ")
    )
    .map_err(io_error)?;
    let code = run_kiss_check(env.binary, env.config, env.root, &target.paths, log)?;
    if code != 0 {
        writeln!(log, "kiss failed for {} (exit {code})", target.name).map_err(io_error)?;
        failed.push(target.name.clone());
    }
    Ok(())
}

fn run_cross_crate_dry_groups(
    env: &KissEnv<'_>,
    log: &mut File,
    failed: &mut Vec<String>,
) -> Result<(), String> {
    let all_crates = workspace_crate_names(env.root)?;
    for (group, members) in KISS_CROSS_CRATE_GROUPS {
        writeln!(
            log,
            "== {}: {} --config {} dry [{}] ({})",
            env.step.name,
            env.binary.display(),
            env.config.display(),
            group,
            members.join(", ")
        )
        .map_err(io_error)?;
        let code = run_cross_crate_dry(env, &all_crates, members, log)?;
        if code != 0 {
            writeln!(log, "kiss dry failed for {group} (exit {code})").map_err(io_error)?;
            failed.push((*group).to_owned());
        }
    }
    Ok(())
}

fn run_cross_crate_dry(
    env: &KissEnv<'_>,
    all_crates: &[String],
    members: &[&str],
    log: &mut File,
) -> Result<i32, String> {
    let mut process = Command::new(env.binary);
    process
        .arg("--config")
        .arg(env.config)
        .arg("dry")
        .current_dir(env.root)
        .stdin(Stdio::null());
    for prefix in KISS_IGNORE_PREFIXES {
        process.args(["--ignore", prefix]);
    }
    for name in all_crates {
        if !members.contains(&name.as_str()) {
            process.args(["--ignore", &format!("crates/{name}")]);
        }
    }
    process.arg("crates");
    let output = process
        .output()
        .map_err(|err| format!("failed to run {} dry: {err}", env.binary.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        writeln!(log, "{stderr}").map_err(io_error)?;
    }
    let hits = cross_crate_dry_hits(&stdout, members);
    for hit in &hits {
        writeln!(log, "cross-crate duplicate: {hit}").map_err(io_error)?;
    }
    if !output.status.success() {
        return Ok(output.status.code().unwrap_or(1));
    }
    Ok(i32::from(!hits.is_empty()))
}

pub(super) fn cross_crate_dry_hits(stdout: &str, members: &[&str]) -> Vec<String> {
    let mut hits = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let (Some(_score), Some(left), Some(right), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if is_ignored_dry_path(left) || is_ignored_dry_path(right) {
            continue;
        }
        let (Some(left_crate), Some(right_crate)) = (crate_of_path(left), crate_of_path(right))
        else {
            continue;
        };
        if left_crate != right_crate
            && members.contains(&left_crate)
            && members.contains(&right_crate)
        {
            hits.push(line.to_owned());
        }
    }
    hits
}

fn is_ignored_dry_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    KISS_IGNORE_PREFIXES
        .iter()
        .any(|prefix| normalized.contains(prefix))
}

fn crate_of_path(path: &str) -> Option<&str> {
    let (_, rest) = path.split_once("crates/")?;
    let (name, _) = rest.split_once('/')?;
    Some(name)
}

fn clear_kiss_cache(root: &Path) -> Result<(), String> {
    match fs::remove_dir_all(root.join(".kiss")) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_error(err)),
    }
}

fn run_kiss_check(
    binary: &Path,
    config: &Path,
    root: &Path,
    paths: &[String],
    log: &mut File,
) -> Result<i32, String> {
    let mut process = Command::new(binary);
    process
        .arg("--config")
        .arg(config)
        .arg("check")
        .current_dir(root);
    for prefix in KISS_IGNORE_PREFIXES {
        process.args(["--ignore", prefix]);
    }
    process.args(paths);
    run_logged(process, log)
}

/// Splits the check into one graph per package. A non-empty `KISS_PATHS` replaces that split with one graph.
pub(super) fn kiss_targets(root: &Path, raw: Option<&str>) -> Result<Vec<KissTarget>, String> {
    let parsed: Vec<String> = raw
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if !parsed.is_empty() {
        return Ok(vec![KissTarget {
            name: "KISS_PATHS".to_owned(),
            paths: parsed,
        }]);
    }
    let mut targets = crate_targets(root)?;
    targets.extend(KISS_TOOL_PACKAGES.iter().map(|package| KissTarget {
        name: (*package).to_owned(),
        paths: vec![(*package).to_owned()],
    }));
    Ok(targets)
}

fn workspace_crate_names(root: &Path) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(root.join("crates")).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        if entry.file_type().map_err(io_error)?.is_dir() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}

fn crate_targets(root: &Path) -> Result<Vec<KissTarget>, String> {
    let names = workspace_crate_names(root)?;
    Ok(names
        .iter()
        .filter(|name| name.as_str() != "client")
        .map(|name| crate_target(name))
        .collect())
}

/// `script-js` keeps its flatc output and upstream fixtures out of the graph by listing only its source and examples.
fn crate_target(name: &str) -> KissTarget {
    let paths = if name == "script-js" {
        vec![
            "crates/script-js/src".to_owned(),
            "crates/script-js/examples".to_owned(),
        ]
    } else {
        vec![format!("crates/{name}")]
    };
    KissTarget {
        name: format!("crates/{name}"),
        paths,
    }
}

pub(super) fn require_kiss_config(root: &Path) -> Result<PathBuf, String> {
    let config = root.join(".kissconfig");
    if !config.is_file() {
        return Err(format!(
            "missing {}; xtask ci kiss refuses to auto-generate a permissive config",
            config.display()
        ));
    }
    Ok(config)
}

pub(super) fn verify_kiss_version(output: &str) -> Result<(), String> {
    let expected = format!("kiss {KISS_VERSION}");
    let actual = output.trim();
    if actual != expected {
        return Err(format!(
            "kiss version mismatch: expected `{expected}`, found `{actual}`"
        ));
    }
    Ok(())
}

fn ensure_kiss(cache: &Path, log: &mut File) -> Result<PathBuf, String> {
    if let Some(explicit) = env::var_os("KISS_BIN").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(explicit);
        check_kiss_binary(&path)?;
        return Ok(path);
    }
    let cached_root = cache.join(format!("kiss-{KISS_VERSION}"));
    let cached_bin = cached_root
        .join("bin")
        .join(format!("kiss{}", env::consts::EXE_SUFFIX));
    if cached_bin.is_file() && check_kiss_binary(&cached_bin).is_ok() {
        return Ok(cached_bin);
    }
    let on_path = PathBuf::from(format!("kiss{}", env::consts::EXE_SUFFIX));
    if check_kiss_binary(&on_path).is_ok() {
        return Ok(on_path);
    }
    install_kiss(&cached_root, &cached_bin, log)
}

fn check_kiss_binary(binary: &Path) -> Result<(), String> {
    let output = Command::new(binary)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("cannot run {}: {error}", binary.display()))?;
    if !output.status.success() {
        return Err(format!("{} --version failed", binary.display()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    verify_kiss_version(&text)
}

fn install_kiss(
    install_root: &Path,
    expected_bin: &Path,
    log: &mut File,
) -> Result<PathBuf, String> {
    fs::create_dir_all(install_root).map_err(io_error)?;
    writeln!(
        log,
        "installing pinned kiss-ai {KISS_VERSION} into {}",
        install_root.display()
    )
    .map_err(io_error)?;
    let mut command = Command::new("cargo");
    clear_cargo_run_package_environment(&mut command, env::vars_os().map(|(name, _)| name));
    command
        .args(["install", "--locked", "kiss-ai", "--version", KISS_VERSION])
        .arg("--root")
        .arg(install_root);
    let code = run_logged(command, log)?;
    if code != 0 {
        return Err(format!(
            "cargo install kiss-ai {KISS_VERSION} exited with {code}"
        ));
    }
    check_kiss_binary(expected_bin)?;
    Ok(expected_bin.to_path_buf())
}
