//! Import-specifier scans over a bot source.

use super::specifiers::{is_curated_data_specifier, is_scripts_sibling_specifier};

/// Scan `source` for same-folder `./Name.js` import specifiers (quoted).
pub fn scan_same_folder_js_imports(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for quote in ['\'', '"'] {
        for spec in quoted_same_folder_specs(source, quote) {
            let import = format!("./{spec}");
            if !out.contains(&import) {
                out.push(import);
            }
        }
    }
    out
}

/// Every `./Name.js` specifier quoted with `quote`, in occurrence order.
fn quoted_same_folder_specs(source: &str, quote: char) -> Vec<&str> {
    let needle = format!("{quote}./");
    let mut specs = Vec::new();
    let mut rest = source;
    while let Some(idx) = rest.find(&needle) {
        let after = &rest[idx + needle.len()..];
        if let Some(end) = after.find(quote) {
            let spec = &after[..end];
            if is_plain_js_leaf(spec) {
                specs.push(spec);
            }
        }
        rest = &rest[idx + 1..];
    }
    specs
}

fn is_plain_js_leaf(spec: &str) -> bool {
    spec.ends_with(".js") && !spec.contains("..") && !spec.contains('/') && !spec.contains('\\')
}

/// Runtime import / re-export specifiers, first-seen source order. Type-only
/// declarations are skipped: the transpiled module never loads them.
pub fn scan_import_specifiers(source: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for import in crate::library::module_imports::module_imports(source) {
        if !import.is_runtime() {
            continue;
        }
        let specifier = import.into_specifier();
        if looks_like_module_specifier(&specifier) && !out.contains(&specifier) {
            out.push(specifier);
        }
    }
    out
}

fn looks_like_module_specifier(spec: &str) -> bool {
    spec.starts_with('.') || spec.starts_with('#') || spec.starts_with('@') || spec.starts_with('/')
}

pub fn scan_scripts_sibling_js_imports(source: &str) -> Vec<String> {
    scan_import_specifiers(source)
        .into_iter()
        .filter(|s| is_scripts_sibling_specifier(s))
        .collect()
}

pub fn scan_curated_data_js_imports(source: &str) -> Vec<String> {
    scan_import_specifiers(source)
        .into_iter()
        .filter(|s| is_curated_data_specifier(s))
        .collect()
}

/// Same-folder imports, then scripts-sibling imports, then curated data-table
/// imports, in that order. The curated imports resolve from the catalog tree;
/// the rest resolve against the card's own folder.
pub(super) fn sibling_js_imports(source: &str) -> Vec<String> {
    let mut imports = scan_same_folder_js_imports(source);
    imports.extend(scan_scripts_sibling_js_imports(source));
    imports.extend(scan_curated_data_js_imports(source));
    imports
}
