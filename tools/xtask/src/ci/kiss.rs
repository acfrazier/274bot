use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::env::{clear_cargo_run_package_environment, io_error, run_logged};
use super::{KISS_VERSION, Options, Step};

const KISS_IGNORE_PREFIXES: &[&str] = &[
    "vendor",
    "crates/script-js/schema/generated",
    "crates/script-js/tests/upstream",
];

pub(super) fn kiss_step(
    step: &Step,
    root: &Path,
    options: &Options,
    log: &mut File,
) -> Result<i32, String> {
    let config = require_kiss_config(root)?;
    let binary = ensure_kiss(&options.cache_dir, log)?;
    let targets = resolve_kiss_targets(env::var("KISS_PATHS").ok().as_deref());
    writeln!(
        log,
        "== {}: {} --config {} check --lang rust ({})",
        step.name,
        binary.display(),
        config.display(),
        targets.join(" ")
    )
    .map_err(io_error)?;
    let mut process = Command::new(&binary);
    process
        .arg("--config")
        .arg(&config)
        .args(["check", "--lang", "rust"])
        .current_dir(root);
    for prefix in KISS_IGNORE_PREFIXES {
        process.args(["--ignore", prefix]);
    }
    for target in &targets {
        process.arg(target);
    }
    run_logged(process, log)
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

pub(super) fn resolve_kiss_targets(raw: Option<&str>) -> Vec<String> {
    let parsed: Vec<String> = raw
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if parsed.is_empty() {
        vec![".".to_owned()]
    } else {
        parsed
    }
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
