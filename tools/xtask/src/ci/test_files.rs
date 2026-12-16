//! Keeps unit tests out of production source files.
//!
//! A production file may declare its tests with `#[cfg(test)] mod name;` but
//! must not hold a `#[test]` function or an inline `#[cfg(test)] mod name {`.

use std::fs;
use std::path::Path;

use super::env::io_error;

const SCANNED_ROOTS: &[&str] = &["crates", "tools"];
const SKIPPED_PREFIXES: &[&str] = &["crates/client", "crates/script-js/schema/generated"];
const SKIPPED_DIRS: &[&str] = &["target", "node_modules"];

/// Lists every inline test in a production source file under `crates/` or `tools/`.
pub(super) fn layout_violations(root: &Path) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    for scanned in SCANNED_ROOTS {
        collect_rust_sources(root, &root.join(scanned), &mut files)?;
    }
    files.sort();
    let mut violations = Vec::new();
    for relative in &files {
        let text = fs::read_to_string(root.join(relative)).map_err(io_error)?;
        violations.extend(inline_test_violations(relative, &text));
    }
    Ok(violations)
}

fn collect_rust_sources(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(io_error)? {
        let path = entry.map_err(io_error)?.path();
        let relative = relative_path(root, &path)?;
        if path.is_dir() {
            if !is_skipped_dir(&path, &relative) {
                collect_rust_sources(root, &path, out)?;
            }
        } else if is_source_file(&path, &relative) {
            out.push(relative);
        }
    }
    Ok(())
}

fn relative_path(root: &Path, path: &Path) -> Result<String, String> {
    let relative = path.strip_prefix(root).map_err(|error| error.to_string())?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

fn is_skipped_dir(path: &Path, relative: &str) -> bool {
    let name = path.file_name().map(|name| name.to_string_lossy());
    let hidden = name.as_deref().is_some_and(|name| name.starts_with('.'));
    hidden
        || name
            .as_deref()
            .is_some_and(|name| SKIPPED_DIRS.contains(&name))
        || SKIPPED_PREFIXES
            .iter()
            .any(|prefix| relative.starts_with(prefix))
}

fn is_source_file(path: &Path, relative: &str) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
        && relative.split('/').any(|component| component == "src")
}

/// Test-only files are exempt: a name containing `test` or `_live`, or any path under `tests/` or `test_support/`.
fn is_exempt(relative: &str) -> bool {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    name.contains("test")
        || name.contains("_live")
        || relative.contains("/tests/")
        || relative.contains("/test_support/")
}

/// Returns one `path:line: reason` entry per inline test in a production file.
pub(super) fn inline_test_violations(relative: &str, text: &str) -> Vec<String> {
    if is_exempt(relative) {
        return Vec::new();
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut violations = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let reason = if line.trim_start().starts_with("#[test]") {
            "inline #[test] function"
        } else if is_inline_test_module(&lines, index) {
            "inline #[cfg(test)] mod block"
        } else {
            continue;
        };
        violations.push(format!(
            "{relative}:{}: {reason}; move it to a sibling *_tests.rs file",
            index + 1
        ));
    }
    violations
}

fn is_inline_test_module(lines: &[&str], index: usize) -> bool {
    let line = lines[index].trim();
    if !(line.starts_with("mod ") || line.starts_with("pub mod ")) || !line.ends_with('{') {
        return false;
    }
    lines[..index]
        .iter()
        .rev()
        .take_while(|previous| previous.trim_start().starts_with("#["))
        .any(|previous| previous.trim() == "#[cfg(test)]")
}
