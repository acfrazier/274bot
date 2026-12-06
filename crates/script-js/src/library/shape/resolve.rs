//! Disk resolution of same-folder and scripts-sibling imports.

use std::path::{Path, PathBuf};

use super::specifiers::is_scripts_sibling_specifier;

/// Resolve a same-folder import or a scripts sibling.
pub fn resolve_sibling_path(card_dir: &Path, import_rel: &str) -> Option<PathBuf> {
    if let Some(rel) = import_rel.strip_prefix("./") {
        if rel.contains("..") {
            return None;
        }
        let verbatim = card_dir.join(rel);
        let candidate = file_or_ts_twin(card_dir, rel, verbatim)?;
        return canonical_under_dir(card_dir, &candidate);
    }
    if is_scripts_sibling_specifier(import_rel) {
        let rest = import_rel.strip_prefix("../")?;
        let scripts_root = card_dir.parent()?;
        let verbatim = scripts_root.join(rest);
        let candidate = file_or_ts_twin(scripts_root, rest, verbatim)?;
        return canonical_under_dir(scripts_root, &candidate);
    }
    None
}

fn file_or_ts_twin(root: &Path, rel: &str, verbatim: PathBuf) -> Option<PathBuf> {
    if verbatim.is_file() {
        return Some(verbatim);
    }
    let stem = rel.strip_suffix(".js")?;
    let ts = root.join(format!("{stem}.ts"));
    ts.is_file().then_some(ts)
}

fn canonical_under_dir(dir: &Path, path: &Path) -> Option<PathBuf> {
    if !path.starts_with(dir) {
        return None;
    }
    if let (Ok(canon_dir), Ok(canon_path)) = (dir.canonicalize(), path.canonicalize()) {
        if !canon_path.starts_with(&canon_dir) {
            return None;
        }
        return Some(canon_path);
    }
    Some(path.to_path_buf())
}

pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}
