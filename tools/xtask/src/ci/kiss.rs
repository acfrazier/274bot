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

/// Cross-crate duplication graphs checked jointly after per-crate checks.
pub(super) const KISS_CROSS_CRATE_GROUPS: &[(&str, &[&str])] = &[
    (
        "cross-crate/frontend",
        &["crates/frontend-core", "crates/panel", "crates/tui"],
    ),
    (
        "cross-crate/script",
        &["crates/script/src", "crates/script-js/src"],
    ),
    (
        "cross-crate/nav",
        &[
            "crates/nav-bake",
            "crates/nav-planner",
            "crates/nav-executor",
        ],
    ),
];

/// One kiss graph: the name it is reported under and the paths it checks.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct KissTarget {
    pub(super) name: String,
    pub(super) paths: Vec<String>,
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
    let targets = kiss_targets(root, env::var("KISS_PATHS").ok().as_deref())?;
    for target in &targets {
        writeln!(
            log,
            "== {}: {} --config {} check [{}] ({})",
            step.name,
            binary.display(),
            config.display(),
            target.name,
            target.paths.join(" ")
        )
        .map_err(io_error)?;
        let code = run_kiss_check(&binary, &config, root, &target.paths, log)?;
        if code != 0 {
            writeln!(log, "kiss failed for {} (exit {code})", target.name).map_err(io_error)?;
            failed.push(target.name.clone());
        }
    }
    if failed.is_empty() {
        return Ok(0);
    }
    writeln!(log, "{} failed: {}", step.name, failed.join(", ")).map_err(io_error)?;
    Ok(1)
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
    targets.extend(
        KISS_CROSS_CRATE_GROUPS
            .iter()
            .map(|(name, paths)| KissTarget {
                name: (*name).to_owned(),
                paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            }),
    );
    targets.extend(KISS_TOOL_PACKAGES.iter().map(|package| KissTarget {
        name: (*package).to_owned(),
        paths: vec![(*package).to_owned()],
    }));
    Ok(targets)
}

fn crate_targets(root: &Path) -> Result<Vec<KissTarget>, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(root.join("crates")).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        if entry.file_type().map_err(io_error)?.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != "client" {
                names.push(name);
            }
        }
    }
    names.sort();
    Ok(names.iter().map(|name| crate_target(name)).collect())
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
