use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::env::{exit_code, io_error};
use super::{FLATC_ARCHIVE_SHA256, FLATC_URL, Options, Step};

pub(super) fn flatbuffers_step(
    step: &Step,
    root: &Path,
    options: &Options,
    log: &mut File,
) -> Result<i32, String> {
    writeln!(
        log,
        "== {}: flatc --rust and diff generated bindings",
        step.name
    )
    .map_err(io_error)?;
    let expected_version = flatc_expected_version(root)?;
    let flatc = ensure_flatc(&options.cache_dir, &expected_version, log)?;
    let schema_root = resolve_schema_root(root)?;
    let output = prepare_generated_dir(root, &step.name)?;
    let code = generate_and_diff(&flatc, root, &schema_root, &output, log)?;
    let _ = fs::remove_dir_all(output);
    Ok(code)
}

fn resolve_schema_root(root: &Path) -> Result<PathBuf, String> {
    let schema_root = if root.join("crates/script-js/schema/isolate.fbs").is_file() {
        root.join("crates/script-js/schema")
    } else {
        root.join("crates/script/schema")
    };
    let schema = schema_root.join("isolate.fbs");
    if !schema.is_file() {
        return Err(format!(
            "FlatBuffer schema is missing: {}",
            schema.display()
        ));
    }
    Ok(schema_root)
}

fn prepare_generated_dir(root: &Path, step_name: &str) -> Result<PathBuf, String> {
    let output = root
        .join("target/xtask-ci/generated")
        .join(format!("{}-{step_name}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    fs::create_dir_all(&output).map_err(io_error)?;
    Ok(output)
}

fn generate_and_diff(
    flatc: &Path,
    root: &Path,
    schema_root: &Path,
    output: &Path,
    log: &mut File,
) -> Result<i32, String> {
    let code = run_flatc(flatc, root, &schema_root.join("isolate.fbs"), output, log)?;
    if code != 0 {
        return Ok(code);
    }
    diff_generated(root, &schema_root.join("generated"), output, log)
}

fn run_flatc(
    flatc: &Path,
    root: &Path,
    schema: &Path,
    output: &Path,
    log: &mut File,
) -> Result<i32, String> {
    let stdout = log.try_clone().map_err(io_error)?;
    let stderr = log.try_clone().map_err(io_error)?;
    let status = Command::new(flatc)
        .args(["--rust", "-o"])
        .arg(output)
        .arg(schema)
        .current_dir(root)
        .stdout(stdout)
        .stderr(stderr)
        .status()
        .map_err(|error| format!("cannot start pinned flatc: {error}"))?;
    Ok(exit_code(status))
}

fn diff_generated(
    root: &Path,
    expected: &Path,
    actual: &Path,
    log: &mut File,
) -> Result<i32, String> {
    let stdout = log.try_clone().map_err(io_error)?;
    let stderr = log.try_clone().map_err(io_error)?;
    let status = Command::new("diff")
        .arg("-ru")
        .arg(expected)
        .arg(actual)
        .current_dir(root)
        .stdout(stdout)
        .stderr(stderr)
        .status()
        .map_err(|error| format!("cannot start diff: {error}"))?;
    Ok(exit_code(status))
}

fn flatc_expected_version(root: &Path) -> Result<String, String> {
    let manifest_path = root.join("crates/script-js/Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    flatc_version_from_manifest(&manifest).map_err(|error| {
        format!(
            "cannot read flatc version from {}: {error}",
            manifest_path.display()
        )
    })
}

pub(super) fn flatc_version_from_manifest(manifest: &str) -> Result<String, String> {
    let mut in_dependencies = false;
    for raw_line in manifest.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_dependencies = line == "[dependencies]";
            continue;
        }
        if !in_dependencies {
            continue;
        }
        let Some((name, dependency)) = line.split_once('=') else {
            continue;
        };
        if name.trim() == "flatbuffers" {
            return parse_flatbuffers_version(dependency.trim());
        }
    }
    Err("flatbuffers dependency is missing from [dependencies]".to_owned())
}

fn parse_flatbuffers_version(dependency: &str) -> Result<String, String> {
    let quoted = extract_version_quote(dependency)
        .ok_or_else(|| "flatbuffers dependency has no readable version pin".to_owned())?;
    let Some(version) = quoted.strip_prefix('=') else {
        return Err("flatbuffers dependency does not use an exact version pin".to_owned());
    };
    if !is_numeric_version(version) {
        return Err("flatbuffers dependency does not use an exact version pin".to_owned());
    }
    Ok(format!("flatc version {version}"))
}

fn extract_version_quote(dependency: &str) -> Option<&str> {
    let value = match dependency.split_once("version") {
        Some((_, rest)) => rest.split_once('=').map(|(_, rhs)| rhs.trim())?,
        None => dependency,
    };
    let rest = value.strip_prefix('"')?;
    let (version, _) = rest.split_once('"')?;
    Some(version)
}

fn is_numeric_version(version: &str) -> bool {
    !version.is_empty()
        && version
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
}

fn ensure_flatc(cache: &Path, expected_version: &str, log: &mut File) -> Result<PathBuf, String> {
    ensure_linux_x86_64("flatc")?;
    let bin_dir = cache.join("bin");
    let download_dir = cache.join("downloads");
    fs::create_dir_all(&bin_dir).map_err(io_error)?;
    fs::create_dir_all(&download_dir).map_err(io_error)?;
    let binary = bin_dir.join("flatc");
    if cached_flatc_matches(&bin_dir, &binary, expected_version, log)? {
        return Ok(binary);
    }
    clear_stale_flatc(&bin_dir, &binary, log)?;
    let archive = fetch_flatc_archive(&download_dir, log)?;
    install_flatc_from_archive(&archive, &download_dir, &bin_dir, expected_version, log)
}

fn cached_flatc_matches(
    bin_dir: &Path,
    binary: &Path,
    expected_version: &str,
    log: &mut File,
) -> Result<bool, String> {
    if !binary.is_file() {
        return Ok(false);
    }
    let archive_ok = fs::read_to_string(bin_dir.join("flatc.sha256"))
        .is_ok_and(|value| value.trim() == FLATC_ARCHIVE_SHA256);
    if !archive_ok {
        return Ok(false);
    }
    let Ok(expected_bin_sha) = fs::read_to_string(bin_dir.join("flatc.binary.sha256")) else {
        return Ok(false);
    };
    if file_sha256(binary, log)? != expected_bin_sha.trim() {
        return Ok(false);
    }
    let version = command_output(binary, &["--version"], Path::new("."), log)?;
    Ok(version.trim() == expected_version)
}

fn clear_stale_flatc(bin_dir: &Path, binary: &Path, log: &mut File) -> Result<(), String> {
    if binary.exists() {
        writeln!(
            log,
            "cached flatc did not match its pinned archive or version; replacing it"
        )
        .map_err(io_error)?;
        fs::remove_file(binary).map_err(io_error)?;
    }
    let _ = fs::remove_file(bin_dir.join("flatc.sha256"));
    let _ = fs::remove_file(bin_dir.join("flatc.binary.sha256"));
    Ok(())
}

fn fetch_flatc_archive(download_dir: &Path, log: &mut File) -> Result<PathBuf, String> {
    let archive = download_dir.join("flatc-linux.zip");
    if !archive.is_file() || file_sha256(&archive, log)? != FLATC_ARCHIVE_SHA256 {
        download(FLATC_URL, &archive, log)?;
        require_digest(&archive, FLATC_ARCHIVE_SHA256, "flatc archive", log)?;
    }
    Ok(archive)
}

fn install_flatc_from_archive(
    archive: &Path,
    download_dir: &Path,
    bin_dir: &Path,
    expected_version: &str,
    log: &mut File,
) -> Result<PathBuf, String> {
    let extract = download_dir.join(format!("flatc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&extract);
    fs::create_dir_all(&extract).map_err(io_error)?;
    unzip_archive(archive, &extract, log)?;
    let copied = stage_flatc_binary(&extract, bin_dir, expected_version, log)?;
    let binary = finalize_flatc_binary(&copied, bin_dir, log)?;
    let _ = fs::remove_dir_all(&extract);
    Ok(binary)
}

fn unzip_archive(archive: &Path, extract: &Path, log: &mut File) -> Result<(), String> {
    let status = Command::new("unzip")
        .arg("-q")
        .arg(archive)
        .arg("-d")
        .arg(extract)
        .stdout(log.try_clone().map_err(io_error)?)
        .stderr(log.try_clone().map_err(io_error)?)
        .status()
        .map_err(|error| format!("cannot start unzip for pinned flatc: {error}"))?;
    if !status.success() {
        let _ = fs::remove_dir_all(extract);
        return Err("unzip could not unpack the pinned flatc archive".to_owned());
    }
    Ok(())
}

fn stage_flatc_binary(
    extract: &Path,
    bin_dir: &Path,
    expected_version: &str,
    log: &mut File,
) -> Result<PathBuf, String> {
    let copied = bin_dir.join(format!("flatc-{}.tmp", std::process::id()));
    fs::copy(extract.join("flatc"), &copied)
        .map_err(|error| format!("flatc archive has no usable flatc binary: {error}"))?;
    set_executable(&copied)?;
    let version = command_output(&copied, &["--version"], Path::new("."), log)?;
    if version.trim() != expected_version {
        let _ = fs::remove_file(&copied);
        let _ = fs::remove_dir_all(extract);
        return Err(format!(
            "pinned flatc version mismatch: expected `{expected_version}`, found `{}`",
            version.trim()
        ));
    }
    Ok(copied)
}

fn finalize_flatc_binary(copied: &Path, bin_dir: &Path, log: &mut File) -> Result<PathBuf, String> {
    let binary = bin_dir.join("flatc");
    let binary_digest = file_sha256(copied, log)?;
    fs::rename(copied, &binary).map_err(io_error)?;
    fs::write(
        bin_dir.join("flatc.sha256"),
        format!("{FLATC_ARCHIVE_SHA256}\n"),
    )
    .map_err(io_error)?;
    fs::write(
        bin_dir.join("flatc.binary.sha256"),
        format!("{binary_digest}\n"),
    )
    .map_err(io_error)?;
    Ok(binary)
}

fn ensure_linux_x86_64(tool: &str) -> Result<(), String> {
    if env::consts::OS != "linux" || env::consts::ARCH != "x86_64" {
        return Err(format!(
            "the pinned {tool} build is available only for Linux x86_64; this host is {} {}",
            env::consts::OS,
            env::consts::ARCH
        ));
    }
    Ok(())
}

fn download(url: &str, destination: &Path, log: &mut File) -> Result<(), String> {
    let temporary = destination.with_extension(format!("download-{}", std::process::id()));
    let _ = fs::remove_file(&temporary);
    writeln!(
        log,
        "curl --fail --location --retry 3 --output {} {url}",
        temporary.display()
    )
    .map_err(io_error)?;
    let status = Command::new("curl")
        .args(["--fail", "--location", "--retry", "3", "--output"])
        .arg(&temporary)
        .arg(url)
        .stdout(log.try_clone().map_err(io_error)?)
        .stderr(log.try_clone().map_err(io_error)?)
        .status()
        .map_err(|error| format!("cannot start curl for pinned tool {url}: {error}"))?;
    if !status.success() {
        let _ = fs::remove_file(&temporary);
        return Err(format!("curl could not download pinned tool from {url}"));
    }
    fs::rename(&temporary, destination).map_err(io_error)
}

fn file_sha256(path: &Path, log: &mut File) -> Result<String, String> {
    let output = Command::new("sha256sum")
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(log.try_clone().map_err(io_error)?)
        .output()
        .map_err(|error| format!("cannot run sha256sum for {}: {error}", path.display()))?;
    if !output.status.success() {
        return Err(format!("sha256sum failed for {}", path.display()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| format!("sha256sum returned no digest for {}", path.display()))
}

fn require_digest(path: &Path, expected: &str, label: &str, log: &mut File) -> Result<(), String> {
    let actual = file_sha256(path, log)?;
    writeln!(log, "sha256 {label}: {actual}").map_err(io_error)?;
    if actual != expected {
        return Err(format!(
            "{label} SHA-256 mismatch: expected {expected}, found {actual}"
        ));
    }
    Ok(())
}

pub(super) fn command_output(
    executable: &Path,
    args: &[&str],
    cwd: &Path,
    log: &mut File,
) -> Result<String, String> {
    let output = Command::new(executable)
        .args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(log.try_clone().map_err(io_error)?)
        .output()
        .map_err(|error| format!("cannot run {}: {error}", executable.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} exited with {}",
            executable.display(),
            exit_code(output.status)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path).map_err(io_error)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).map_err(io_error)
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}
