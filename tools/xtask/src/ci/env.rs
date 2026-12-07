use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use super::Step;
use super::cli::resolve_path;

const PYTHON_CANDIDATES: &[&str] = &[
    "python3",
    "python3.15",
    "python3.14",
    "python3.13",
    "python3.12",
    "python3.11",
    "/opt/homebrew/bin/python3",
    "/usr/local/bin/python3",
];

const NAV_PACK_FALLBACKS: &[&str] = &[
    "/Volumes/dev-scratch/274bot-evidence/NAV-GATED-ENTRANCES/reference-v18/274bot-289-v18.navpack",
    "/Volumes/dev-scratch/274bot-evidence/NAV-GATED-ENTRANCES/reference-v17/274bot-289-v17.navpack",
];

pub(super) fn run_shell_step(
    step: &Step,
    command: &str,
    root: &Path,
    log: &mut File,
) -> Result<i32, String> {
    if step.name.starts_with("test-") {
        return run_test_step(step, command, root, log);
    }
    writeln!(log, "== {}: {command}", step.name).map_err(io_error)?;
    let mut process = Command::new("bash");
    process.arg("-c").arg(command).current_dir(root);
    configure_common_environment(&mut process, root);
    run_logged(process, log)
}

fn clear_stale_v8_cache(root: &Path, log: &mut File) {
    let target_debug = resolve_target_debug(root);
    let obj_dir = target_debug.join("gn_out/obj");
    if obj_dir.join("librusty_v8.a").is_file() || obj_dir.join("rusty_v8.lib").is_file() {
        return;
    }
    let removed = remove_v8_dirs(&target_debug);
    if removed > 0 {
        let _ = writeln!(
            log,
            "xtask: cleared {removed} stale v8 cache dir(s) (missing {})",
            obj_dir.display()
        );
    }
}

fn resolve_target_debug(root: &Path) -> PathBuf {
    env::var_os("CARGO_TARGET_DIR")
        .filter(|value| !value.is_empty())
        .map(|value| resolve_path(root, PathBuf::from(value)))
        .unwrap_or_else(|| root.join("target"))
        .join("debug")
}

fn remove_v8_dirs(target_debug: &Path) -> usize {
    let mut removed = 0;
    for sub in ["build", ".fingerprint"] {
        let Ok(entries) = fs::read_dir(target_debug.join(sub)) else {
            continue;
        };
        for entry in entries.flatten() {
            let is_v8 = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("v8-"));
            if is_v8 && fs::remove_dir_all(entry.path()).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

const HOSTED_NO_DATA_KEEP_VARS: &[&str] = &[
    "PATH",
    "CARGO",
    "RUSTC",
    "RUSTUP_TOOLCHAIN",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SDKROOT",
    "DEVELOPER_DIR",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "TERM",
];

fn prepare_hosted_no_data_home(
    root: &Path,
    process: &mut Command,
) -> Result<Option<PathBuf>, String> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set for the hosted no-data lane".to_owned())?;
    let temp_home =
        root.join("target/xtask-ci/homes")
            .join(format!("{}-{}", std::process::id(), step_nonce()));
    fs::create_dir_all(&temp_home).map_err(io_error)?;
    let cargo_home = env_os_or("CARGO_HOME", home.join(".cargo"));
    let rustup_home = env_os_or("RUSTUP_HOME", home.join(".rustup"));
    process.env_clear();
    for key in HOSTED_NO_DATA_KEEP_VARS {
        if let Some(value) = env::var_os(key) {
            process.env(key, value);
        }
    }
    process.env("CARGO_HOME", cargo_home);
    process.env("RUSTUP_HOME", rustup_home);
    process.env("HOME", &temp_home);
    apply_common_ci_vars(process);
    process.env("GITHUB_ACTIONS", "true");
    process.env("BOT_NO_LOCAL_GAME_DATA", "1");
    Ok(Some(temp_home))
}

fn run_test_step(step: &Step, command: &str, root: &Path, log: &mut File) -> Result<i32, String> {
    writeln!(log, "== {}: {command}", step.name).map_err(io_error)?;
    clear_stale_v8_cache(root, log);
    let mut process = Command::new("bash");
    process
        .arg("-c")
        .arg(command)
        .current_dir(root)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET");
    configure_common_environment(&mut process, root);
    let temp_home = if step.name == "test-no-local-data" {
        prepare_hosted_no_data_home(root, &mut process)?
    } else {
        prepare_local_test_home(root, &mut process)?
    };
    let result = run_logged(process, log);
    cleanup_temp_home(temp_home)?;
    result
}

fn prepare_local_test_home(root: &Path, process: &mut Command) -> Result<Option<PathBuf>, String> {
    if env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
        return Ok(None);
    }
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set for the local test lane".to_owned())?;
    let snapshot_root = env_path_or("BOT_NAV_SNAPSHOT_ROOT", home.join(".274bot/unpack-289"));
    let temp_home =
        root.join("target/xtask-ci/homes")
            .join(format!("{}-{}", std::process::id(), step_nonce()));
    if let Err(error) = seed_test_home(&temp_home, &snapshot_root) {
        let _ = fs::remove_dir_all(&temp_home);
        return Err(error);
    }
    process.env("CARGO_HOME", env_os_or("CARGO_HOME", home.join(".cargo")));
    process.env(
        "RUSTUP_HOME",
        env_os_or("RUSTUP_HOME", home.join(".rustup")),
    );
    process.env("BOT_NAV_SNAPSHOT_ROOT", snapshot_root);
    process.env("HOME", &temp_home);
    Ok(Some(temp_home))
}

fn cleanup_temp_home(temp_home: Option<PathBuf>) -> Result<(), String> {
    let Some(home) = temp_home else {
        return Ok(());
    };
    fs::remove_dir_all(&home)
        .map_err(|error| format!("cannot remove test HOME {}: {error}", home.display()))
}

fn env_path_or(name: &str, default: PathBuf) -> PathBuf {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or(default)
}

fn env_os_or(name: &str, default: PathBuf) -> OsString {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.into_os_string())
}

fn is_cargo_run_package_variable(name: &OsStr) -> bool {
    let name = name.as_encoded_bytes();
    name == b"CARGO_MANIFEST_DIR"
        || name == b"CARGO_MANIFEST_PATH"
        || name.starts_with(b"CARGO_PKG_")
        || name.starts_with(b"CARGO_CRATE_")
        || name.starts_with(b"CARGO_BIN_")
}

pub(super) fn clear_cargo_run_package_environment(
    process: &mut Command,
    names: impl IntoIterator<Item = OsString>,
) {
    for name in names {
        if is_cargo_run_package_variable(&name) {
            process.env_remove(name);
        }
    }
}

fn apply_common_ci_vars(process: &mut Command) {
    process
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("SKIP_GPU", "1")
        .env("BOT_NAV_BUILD", "skip");
    if env::var_os("CARGO_TERM_COLOR").is_none() {
        process.env("CARGO_TERM_COLOR", "never");
    }
}

pub(super) fn configure_common_environment(process: &mut Command, root: &Path) {
    clear_cargo_run_package_environment(process, env::vars_os().map(|(name, _)| name));
    apply_common_ci_vars(process);
    if env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
        return;
    }
    if let Some(pack) = find_nav_pack(root) {
        export_nav_pack(process, &pack);
    }
}

fn find_nav_pack(root: &Path) -> Option<String> {
    for name in ["NAV_PACK", "WORLD_NAV_PACK", "NAV_ARRIVAL_PACK"] {
        if let Ok(value) = env::var(name) {
            return Some(value);
        }
    }
    let local = root.join("target/local-data/nav/289/274bot.navpack");
    if local.is_file() {
        return Some(local.to_string_lossy().into_owned());
    }
    NAV_PACK_FALLBACKS
        .iter()
        .map(Path::new)
        .find(|path| path.is_file())
        .map(|path| path.to_string_lossy().into_owned())
}

fn export_nav_pack(process: &mut Command, pack: &str) {
    for name in ["NAV_PACK", "WORLD_NAV_PACK", "NAV_ARRIVAL_PACK"] {
        if env::var_os(name).is_none() {
            process.env(name, pack);
        }
    }
}

fn seed_test_home(home: &Path, snapshot_root: &Path) -> Result<(), String> {
    let destination = home.join(".274bot/unpack");
    fs::create_dir_all(&destination)
        .map_err(|error| format!("cannot create test HOME {}: {error}", home.display()))?;
    if !snapshot_root.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(snapshot_root).map_err(|error| {
        format!(
            "cannot read nav snapshot root {}: {error}",
            snapshot_root.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if is_snapshot_hash(&name_text) && entry.path().is_dir() {
            copy_directory(&entry.path(), &destination.join(name_text.as_ref()))?;
        }
    }
    Ok(())
}

fn copy_directory(source: &Path, destination: &Path) -> Result<(), String> {
    let mut command = Command::new("cp");
    command.arg("-a");
    if env::consts::OS == "linux" {
        command.arg("--reflink=auto");
    }
    let output = command
        .arg(source)
        .arg(destination)
        .output()
        .map_err(|error| format!("cannot start cp for snapshot {}: {error}", source.display()))?;
    if !output.status.success() {
        return Err(format!(
            "cannot copy snapshot {}: {}",
            source.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

fn step_nonce() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn is_snapshot_hash(value: &str) -> bool {
    value.len() == 16
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn run_logged(mut process: Command, log: &mut File) -> Result<i32, String> {
    let stdout = log.try_clone().map_err(io_error)?;
    let stderr = log.try_clone().map_err(io_error)?;
    process
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    let status = process
        .status()
        .map_err(|error| format!("cannot start command: {error}"))?;
    Ok(exit_code(status))
}

pub(super) fn exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

fn is_python_311_or_later(interpreter: &OsStr) -> bool {
    Command::new(interpreter)
        .args([
            "-c",
            "import sys; sys.exit(0 if sys.version_info >= (3, 11) else 1)",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(super) fn first_python_311_or_later(candidates: &[OsString]) -> Option<OsString> {
    candidates
        .iter()
        .find(|candidate| is_python_311_or_later(candidate))
        .cloned()
}

fn select_python() -> Result<OsString, String> {
    if let Some(chosen) = env::var_os("PYTHON3").filter(|value| !value.is_empty()) {
        return if is_python_311_or_later(&chosen) {
            Ok(chosen)
        } else {
            Err(format!(
                "PYTHON3={} is not a Python 3.11 or later interpreter",
                chosen.to_string_lossy()
            ))
        };
    }
    let candidates: Vec<OsString> = PYTHON_CANDIDATES.iter().map(OsString::from).collect();
    first_python_311_or_later(&candidates).ok_or_else(|| {
        format!(
            "no Python 3.11 or later found (tried {}); set PYTHON3 to one",
            PYTHON_CANDIDATES.join(", ")
        )
    })
}

pub(super) fn crate_edges_step(
    step: &Step,
    root: &Path,
    log: &mut File,
    self_test: bool,
) -> Result<i32, String> {
    let python = select_python()?;
    let argument = if self_test { " --self-test" } else { "" };
    writeln!(
        log,
        "== {}: {} -B tools/architecture/check_crate_edges.py{argument}",
        step.name,
        python.to_string_lossy()
    )
    .map_err(io_error)?;
    let mut process = Command::new(&python);
    process
        .arg("-B")
        .arg("tools/architecture/check_crate_edges.py")
        .current_dir(root);
    if self_test {
        process.arg("--self-test");
    }
    configure_common_environment(&mut process, root);
    run_logged(process, log)
}

pub(super) fn python_step(
    step: &Step,
    root: &Path,
    log: &mut File,
    command: &str,
) -> Result<i32, String> {
    let python = select_python()?;
    writeln!(
        log,
        "== {}: {} -B {command}",
        step.name,
        python.to_string_lossy()
    )
    .map_err(io_error)?;
    let mut process = Command::new(&python);
    process
        .arg("-B")
        .args(command.split_whitespace())
        .current_dir(root);
    configure_common_environment(&mut process, root);
    run_logged(process, log)
}

pub(super) fn io_error(error: io::Error) -> String {
    error.to_string()
}
