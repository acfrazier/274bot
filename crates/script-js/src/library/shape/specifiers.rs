//! Classification of import specifiers against the loader's supported forms.

use std::path::Path;

use super::resolve::resolve_sibling_path;
use super::scan::{scan_import_specifiers, sibling_js_imports};

/// Catalog data tables outside the flat `src/bot/data/` folder. Every
/// `src/bot/data/<name>` module is admitted by [`curated_data_module_rel`]; the
/// tables listed here are the only other modules a card may resolve from the
/// user's `--catalog` tree. Paths are relative to `src/bot/`.
pub(crate) const CURATED_API_DATA_MODULES: &[&str] = &["api/bank/bankQuestJunk"];

/// Whether `spec` is a relative import (`../…`) naming a catalog data table.
/// Any number of leading `../` qualifies; the path resolved against the
/// importing module decides whether the file exists.
pub(crate) fn is_curated_data_specifier(spec: &str) -> bool {
    curated_data_module_rel(spec).is_some()
}

/// The `src/bot/`-relative `.js` path (e.g. `data/cookingRanges.js`) a catalog
/// data import names, or `None`. A data table is any single-segment module
/// under `data/`, or one of [`CURATED_API_DATA_MODULES`]. Type extensions
/// normalize to `.js` through [`specifier_js`], matching the on-disk `.ts` twin.
/// A table an embedded shim already serves stays on the shim; the sibling graph
/// reads the catalog copy only for the rest, and with no catalog the import
/// still fails closed at load with `Module not found`.
pub fn curated_data_module_rel(spec: &str) -> Option<String> {
    if !spec.starts_with("../") {
        return None;
    }
    let js = specifier_js(spec);
    let rest = strip_relative_prefix(&js);
    if rest.is_empty() || rest.starts_with('/') || rest.contains("..") || rest.contains('\\') {
        return None;
    }
    let is_data_table = rest
        .strip_prefix("data/")
        .and_then(|leaf| leaf.strip_suffix(".js"))
        .is_some_and(|stem| !stem.is_empty() && !stem.contains('/'));
    let is_curated_api = CURATED_API_DATA_MODULES
        .iter()
        .any(|module| rest == format!("{module}.js"));
    (is_data_table || is_curated_api).then(|| rest.to_string())
}

pub(crate) fn specifier_remaps_to_shim(spec: &str) -> bool {
    let js = specifier_js(spec);
    let suffix = match js.strip_prefix("#/bot/") {
        Some(rest) => rest.to_string(),
        None => strip_relative_prefix(&js).to_string(),
    };
    if suffix.is_empty() || suffix.starts_with('/') {
        return false;
    }
    for module in crate::shim::shim_modules().iter() {
        if let Some(url) = module.filename().to_str() {
            if url.ends_with(&suffix) || url.ends_with(&format!("/{suffix}")) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn is_host_shim_specifier(spec: &str) -> bool {
    spec == "@rs2b0t/api" || specifier_remaps_to_shim(spec)
}

fn is_same_folder_specifier(spec: &str) -> bool {
    let Some(name) = spec.strip_prefix("./") else {
        return false;
    };
    (spec.ends_with(".js") || spec.ends_with(".ts"))
        && !spec.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
}

fn specifier_js(spec: &str) -> String {
    if let Some(stem) = spec.strip_suffix(".ts") {
        format!("{stem}.js")
    } else {
        spec.to_string()
    }
}

fn strip_relative_prefix(spec: &str) -> &str {
    let mut p = spec;
    loop {
        if let Some(rest) = p.strip_prefix("../") {
            p = rest;
            continue;
        }
        if let Some(rest) = p.strip_prefix("./") {
            p = rest;
            continue;
        }
        break;
    }
    p
}

fn specifier_is_ok(spec: &str) -> bool {
    spec == "@rs2b0t/api"
        || is_same_folder_specifier(spec)
        || is_scripts_sibling_specifier(spec)
        || is_curated_data_specifier(spec)
        || specifier_remaps_to_shim(spec)
}

/// `../HerbCleaner/HerbCleanerLogic.js` from a script folder: one hop up
/// into `src/bot/scripts`, not out of the clone.
pub(super) fn is_scripts_sibling_specifier(spec: &str) -> bool {
    let Some(rest) = spec.strip_prefix("../") else {
        return false;
    };
    if rest.contains("..") {
        return false;
    }
    let mut parts = rest.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(folder), Some(file), None)
            if !folder.is_empty()
                && (file.ends_with(".js") || file.ends_with(".ts"))
    )
}

/// Find the first import that the generic loader cannot resolve.
pub fn first_unloadable_specifier(source: &str) -> Option<String> {
    scan_import_specifiers(source)
        .into_iter()
        .find(|s| !specifier_is_ok(s))
}

/// Card-level scan: the origin, then each supported sibling origin that exists.
pub fn first_unloadable_for_card(origin: &str, card_path: &Path) -> Option<String> {
    if let Some(spec) = first_unloadable_specifier(origin) {
        return Some(spec);
    }
    let dir = card_path.parent()?;
    first_unloadable_in_siblings(dir, sibling_js_imports(origin))
}

fn first_unloadable_in_siblings(dir: &Path, imports: Vec<String>) -> Option<String> {
    for rel in imports {
        let Some(sib) = resolve_sibling_path(dir, &rel) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&sib) else {
            continue;
        };
        if let Some(spec) = first_unloadable_specifier(&text) {
            return Some(spec);
        }
    }
    None
}

/// Map a supported same-folder or scripts-sibling import to its synthetic URL.
pub fn sibling_module_url(import_rel: &str) -> Option<String> {
    if let Some(name) = import_rel.strip_prefix("./") {
        if name.contains("..") || name.contains('/') || name.contains('\\') {
            return None;
        }
        return Some(format!("/rs2b0t/bot/scripts/bot/{name}"));
    }
    if is_scripts_sibling_specifier(import_rel) {
        let js = specifier_js(import_rel.trim_start_matches("../"));
        return Some(format!("/rs2b0t/bot/scripts/{js}"));
    }
    None
}
