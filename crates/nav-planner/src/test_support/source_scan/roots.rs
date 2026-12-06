use std::path::{Path, PathBuf};

use super::modules::Entry;
use super::{Scope, SourceMap};

/// The Cargo source roots of a package, in scan order: `build.rs`,
/// `src/main.rs`, `src/lib.rs`, then the sorted `src/bin`, `examples` and
/// `tests` targets.
pub(super) fn cargo_roots(files: &SourceMap, package_name: &str) -> Vec<Entry> {
    let mut roots = Vec::new();
    for (path, scope) in cargo_root_paths(files) {
        if files.contains_key(&path) {
            roots.push(Entry {
                module_dir: path.parent().unwrap_or_else(|| Path::new("")).to_path_buf(),
                root_file: path.clone(),
                file: path,
                module_path: vec![package_name.to_owned()],
                scope,
            });
        }
    }
    roots
}

/// The candidate root files with their compile scope, in scan order.
fn cargo_root_paths(files: &SourceMap) -> Vec<(PathBuf, Scope)> {
    let mut paths = vec![
        (PathBuf::from("build.rs"), Scope::Production),
        (PathBuf::from("src/main.rs"), Scope::Production),
        (PathBuf::from("src/lib.rs"), Scope::Production),
    ];
    paths.extend(rust_source_roots(files, "src/bin", Scope::Production));
    paths.extend(rust_source_roots(files, "examples", Scope::Production));
    paths.extend(rust_source_roots(files, "tests", Scope::Test));
    paths
}

/// The sorted `.rs` files directly inside `dir`, paired with `scope`.
fn rust_source_roots(files: &SourceMap, dir: &str, scope: Scope) -> Vec<(PathBuf, Scope)> {
    let parent = Path::new(dir);
    let mut found: Vec<_> = files
        .keys()
        .filter(|path| path.parent() == Some(parent) && is_rust_source(path))
        .cloned()
        .collect();
    found.sort();
    found.into_iter().map(|path| (path, scope)).collect()
}

fn is_rust_source(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "rs")
}
