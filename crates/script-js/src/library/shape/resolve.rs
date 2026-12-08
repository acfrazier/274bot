//! Disk resolution of same-folder, scripts-sibling and curated data imports.

use std::path::{Path, PathBuf};

use super::specifiers::{curated_data_module_rel, is_scripts_sibling_specifier};

/// Resolve a same-folder import, a scripts sibling, or a curated data table.
/// The curated table resolves against `src/bot/` (the card folder's grandparent)
/// and never escapes it.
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
    if let Some(rel) = curated_data_module_rel(import_rel) {
        return resolve_curated_data_path(card_dir, &rel);
    }
    None
}

/// Resolve a curated data module's own same-folder import (`./Y.js`) against
/// the module's folder, so `data/fishingLocations.ts` importing
/// `./cookingRanges.js` lands on `src/bot/data/cookingRanges.ts`. Returns
/// `None` when the file is not there, letting the caller fall back to the
/// card folder.
pub fn resolve_data_sibling_path(data_dir: &Path, import_rel: &str) -> Option<PathBuf> {
    let rel = import_rel.strip_prefix("./")?;
    if rel.contains("..") || rel.contains('/') || rel.contains('\\') {
        return None;
    }
    let verbatim = data_dir.join(rel);
    let candidate = file_or_ts_twin(data_dir, rel, verbatim)?;
    canonical_under_dir(data_dir, &candidate)
}

/// Resolve a curated data table's `src/bot/`-relative path (e.g.
/// `data/woodcuttingLocations.js`) to its on-disk file under the catalog's
/// `src/bot/` tree, preferring the `.ts` twin when the `.js` file is absent.
fn resolve_curated_data_path(card_dir: &Path, module_rel: &str) -> Option<PathBuf> {
    let bot_root = card_dir.parent()?.parent()?;
    let verbatim = bot_root.join(module_rel);
    let candidate = file_or_ts_twin(bot_root, module_rel, verbatim)?;
    canonical_under_dir(bot_root, &candidate)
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
