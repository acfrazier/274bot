//! Whole-graph entry points that drive the preparation work units to completion.

use std::collections::HashSet;
use std::path::Path;

use super::resolve::{resolve_sibling_path, same_path};
use super::scan::sibling_js_imports;
use super::work::{FirstUnloadableWork, PreparationFingerprintWork, SiblingCompilationWork};
use super::MAX_PREPARATION_SOURCE_BYTES;
use crate::library::js_cache::{CacheMeta, JsCache};

/// Same-folder `./Foo.js` imports beside `card_path`: read the `.ts` twin
/// (or `.js` origin), cache under `js-cache`, return `(module_url, js)` pairs
/// for the card's extra modules at Start.
pub fn resolve_sibling_modules(
    card_path: &Path,
    origin: &str,
    cache: &JsCache,
    meta: CacheMeta,
) -> Result<Vec<(String, String)>, String> {
    resolve_sibling_modules_bounded(
        card_path,
        origin,
        cache,
        meta,
        0,
        MAX_PREPARATION_SOURCE_BYTES,
    )
}

/// Resolve the supported sibling graph with source and result bounds. The
/// entry script's JavaScript output is included in `current_result_bytes`.
pub(crate) fn resolve_sibling_modules_bounded(
    card_path: &Path,
    origin: &str,
    cache: &JsCache,
    meta: CacheMeta,
    current_result_bytes: usize,
    source_limit: usize,
) -> Result<Vec<(String, String)>, String> {
    let mut work = SiblingCompilationWork::new(
        card_path,
        origin,
        JsCache::new(cache.root().to_path_buf()),
        meta,
        current_result_bytes,
        source_limit,
    )?;
    loop {
        if let Some(siblings) = work.step()? {
            return Ok(siblings);
        }
    }
}

/// Raw entry plus the supported sibling graph fingerprint, under the same
/// source/count limits as candidate preparation.
pub(crate) fn raw_content_fingerprint_bounded(
    card_path: &Path,
    origin: &str,
    source_limit: usize,
) -> Result<String, String> {
    let mut work = PreparationFingerprintWork::new(card_path, origin, source_limit)?;
    loop {
        if let Some(fingerprint) = work.step(origin)? {
            return Ok(fingerprint);
        }
    }
}

/// Bounded counterpart used only while preparing or revalidating a reload.
pub(crate) fn first_unloadable_for_card_bounded(
    origin: &str,
    card_path: &Path,
    source_limit: usize,
) -> Result<Option<String>, String> {
    let mut work = FirstUnloadableWork::new(origin, card_path, source_limit)?;
    loop {
        if let Some(result) = work.step()? {
            return Ok(result);
        }
    }
}

/// Raw entry + supported sibling hashes, no transpile.
pub fn collect_raw_sibling_hashes(card_path: &Path, origin: &str) -> Vec<(String, String)> {
    let Some(card_dir) = card_path.parent() else {
        return Vec::new();
    };
    let mut pending: Vec<String> = sibling_js_imports(origin);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    while let Some(import_rel) = pending.pop() {
        if !seen.insert(import_rel.clone()) {
            continue;
        }
        let Some(path) = resolve_sibling_path(card_dir, &import_rel) else {
            continue;
        };
        if same_path(&path, card_path) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let origin_text = String::from_utf8_lossy(&bytes).into_owned();
        pending.extend(sibling_js_imports(&origin_text));
        out.push((import_rel, script::identity::raw_sha(&bytes)));
    }
    out
}

pub fn raw_content_fingerprint(card_path: &Path, origin: &str) -> String {
    let entry = script::identity::raw_sha(origin.as_bytes());
    let siblings = collect_raw_sibling_hashes(card_path, origin);
    script::identity::combine_fingerprints(&entry, &siblings)
}
