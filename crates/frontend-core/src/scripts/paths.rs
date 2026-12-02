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

/// Whether `name` is a script file the Load pickers offer: `.ts`/`.js` with
/// the `js` feature, `.luau` with the `luau` feature and its runtime setting.
#[cfg(any(feature = "js", feature = "luau"))]
pub fn is_load_script_file(name: &str, luau_enabled: bool) -> bool {
    (cfg!(feature = "js") && (name.ends_with(".ts") || name.ends_with(".js")))
        || (cfg!(feature = "luau") && luau_enabled && name.ends_with(".luau"))
}

/// One row in the out-of-tree Load file browser.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadBrowseEntry {
    Up,
    Subdir(String),
    File(String),
}

/// Rows for the Load picker over `dir`: `Up`, then the sorted non-dot
/// subdirectories, then the sorted script files. An unreadable directory
/// lists only `Up`.
#[cfg(any(feature = "js", feature = "luau"))]
pub fn load_browse_entries(dir: &Path, luau_enabled: bool) -> Vec<LoadBrowseEntry> {
    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(read) = std::fs::read_dir(dir) {
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                subdirs.push(name);
            } else if is_load_script_file(&name, luau_enabled) {
                files.push(name);
            }
        }
    }
    subdirs.sort();
    files.sort();
    std::iter::once(LoadBrowseEntry::Up)
        .chain(subdirs.into_iter().map(LoadBrowseEntry::Subdir))
        .chain(files.into_iter().map(LoadBrowseEntry::File))
        .collect()
}
