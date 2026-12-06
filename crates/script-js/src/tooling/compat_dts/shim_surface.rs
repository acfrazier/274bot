//! Shim surface collection: entry points that walk the isolate's shim
//! modules and prelude into a [`CompatSurface`].

use crate::shim::{shim_modules, PRELUDE};

use super::aliases::resolve_aliases;
use super::model::CompatSurface;
use super::promises::infer_imported_promises;
use super::shim_parse::{is_barrel, parse_module_source, parse_prelude};

/// Specifier + source for every isolate shim module (barrels included).
pub fn shim_source_pairs() -> Vec<(String, String)> {
    shim_modules()
        .into_iter()
        .map(|m| {
            (
                m.filename().to_string_lossy().into_owned(),
                m.contents().to_string(),
            )
        })
        .collect()
}

/// Walk the isolate's shim modules and prelude.
pub fn collect_compat_surface() -> CompatSurface {
    let pairs = shim_source_pairs();
    let sources: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(specifier, source)| (specifier.as_str(), source.as_str()))
        .collect();
    collect_compat_surface_from(&sources)
}

/// Build a surface from explicit (specifier, source) pairs plus the live
/// prelude. Used by the drift-gate proof so a method can be added to a
/// shim source without touching the worktree files.
pub fn collect_compat_surface_from(sources: &[(&str, &str)]) -> CompatSurface {
    let prelude = parse_prelude(PRELUDE);
    let mut modules = Vec::new();
    for (specifier, source) in sources {
        if is_barrel(specifier) {
            continue;
        }
        modules.push(parse_module_source(specifier, source));
    }
    resolve_aliases(&mut modules, &prelude);
    infer_imported_promises(&mut modules, sources);
    CompatSurface { modules, prelude }
}
