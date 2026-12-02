//! Operator file locations the front ends show, open or browse from: the
//! bot home and files under `~/.274bot`.

#[cfg(any(feature = "js", feature = "luau"))]
use std::path::Path;
use std::path::PathBuf;

/// The operator's home directory (the isolated home under tests).
pub fn bot_home() -> PathBuf {
    script::bot_home()
}

/// `~/.274bot/<name>`.
pub fn bot_file(name: &str) -> PathBuf {
    script::bot_file(name)
}

#[cfg(feature = "js")]
/// The registry index a catalogue root must contain.
pub fn registry_index_path(root: &Path) -> PathBuf {
    script_js::registry_index_path(root)
}

/// Merge persisted category order with categories present on cards. Unknown
/// categories from cards append after the saved order.
pub fn resolve_category_order(saved: &[String], present: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for cat in saved {
        if present.iter().any(|p| p == cat) && !out.iter().any(|x| x == cat) {
            out.push(cat.clone());
        }
    }
    for cat in present {
        if !out.iter().any(|x| x == cat) {
            out.push(cat.clone());
        }
    }
    out
}

/// The script runtimes a front end's Load picker offers: its own build
/// features (frontend-core's are unified across the workspace, so they say
/// nothing about the caller) and its runtime settings.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Debug, Clone, Copy)]
pub struct LoadRuntimes {
    pub js: bool,
    pub luau: bool,
}

/// Whether `name` is a script file the Load pickers offer for `runtimes`.
#[cfg(any(feature = "js", feature = "luau"))]
pub fn is_load_script_file(name: &str, runtimes: LoadRuntimes) -> bool {
    (runtimes.js && (name.ends_with(".ts") || name.ends_with(".js")))
        || (runtimes.luau && name.ends_with(".luau"))
}

/// One row in the out-of-tree Load file browser. Declaration order is the
/// listing order: `Up`, subdirectories, files.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoadBrowseEntry {
    Up,
    Subdir(String),
    File(String),
}

/// Rows for the Load picker over `dir`: `Up`, then the sorted non-dot
/// subdirectories, then the sorted script files. An unreadable directory
/// lists only `Up`.
#[cfg(any(feature = "js", feature = "luau"))]
pub fn load_browse_entries(dir: &Path, runtimes: LoadRuntimes) -> Vec<LoadBrowseEntry> {
    let mut entries = vec![LoadBrowseEntry::Up];
    if let Ok(read) = std::fs::read_dir(dir) {
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                entries.push(LoadBrowseEntry::Subdir(name));
            } else if is_load_script_file(&name, runtimes) {
                entries.push(LoadBrowseEntry::File(name));
            }
        }
    }
    entries[1..].sort_unstable();
    entries
}
