use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use super::aliases::Resolution;
use super::Scope;

/// Normalizes a path by dropping `.` components and resolving `..` against
/// normal components, keeping the result relative or rooted as written.
pub(super) fn normalize_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match result.components().next_back() {
                Some(Component::Normal(_)) => {
                    result.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => result.push(component.as_os_str()),
            },
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => {
                result.push(component.as_os_str());
            }
        }
    }
    result
}

/// Joins path segments with `::` for reporting.
pub(super) fn join_path(path: &[String]) -> String {
    path.join("::")
}

/// True when `path` equals `prefix` or continues under it with `::`.
pub(super) fn is_at_or_under(path: &str, prefix: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|suffix| suffix.starts_with("::"))
}

/// True when `path` is a strict prefix of `full` across a `::` boundary.
pub(super) fn is_proper_prefix(path: &str, full: &str) -> bool {
    full.strip_prefix(path)
        .is_some_and(|suffix| suffix.starts_with("::"))
}

/// Resolves one raw path against its module path, alias map and known module
/// roots, following alias targets recursively up to a fixed depth.
pub(super) fn resolve_path(
    raw: &[String],
    module_path: &[String],
    scope: Scope,
    resolution: Resolution<'_>,
    depth: usize,
) -> Vec<Vec<String>> {
    if raw.is_empty() || depth > 16 {
        return Vec::new();
    }
    if raw[0].is_empty() {
        return vec![raw[1..].to_vec()];
    }
    let (first, mut base) = leading_segments(raw, module_path, resolution.package_name);
    if first > 0 {
        base.extend(raw[first..].iter().cloned());
        return vec![base];
    }
    if let Some(resolved) = resolve_via_aliases(raw, module_path, scope, resolution, depth) {
        return resolved;
    }
    resolve_plain_path(raw, module_path, resolution)
}

/// Consumes leading `crate`, `self` and `super` segments, returning how many
/// were consumed and the module path they resolve to.
fn leading_segments(
    raw: &[String],
    module_path: &[String],
    package_name: &str,
) -> (usize, Vec<String>) {
    let mut first = 0;
    let mut base = module_path.to_vec();
    while first < raw.len() {
        match raw[first].as_str() {
            "crate" => {
                base = vec![package_name.to_owned()];
                first += 1;
            }
            "self" => first += 1,
            "super" => {
                if base.len() > 1 {
                    base.pop();
                }
                first += 1;
            }
            _ => break,
        }
    }
    (first, base)
}

/// Expands the path through alias targets when the leading segment is a
/// known local alias; test scope also sees production aliases.
fn resolve_via_aliases(
    raw: &[String],
    module_path: &[String],
    scope: Scope,
    resolution: Resolution<'_>,
    depth: usize,
) -> Option<Vec<Vec<String>>> {
    let leading = &raw[0];
    let mut targets = BTreeSet::new();
    if scope == Scope::Test {
        if let Some(production) =
            resolution
                .aliases
                .get(&(module_path.to_vec(), leading.clone(), Scope::Production))
        {
            targets.extend(production.iter().cloned());
        }
    }
    if let Some(current) = resolution
        .aliases
        .get(&(module_path.to_vec(), leading.clone(), scope))
    {
        targets.extend(current.iter().cloned());
    }
    if targets.is_empty() {
        return None;
    }
    let mut resolved = Vec::new();
    for target in targets {
        let mut expanded = target;
        expanded.extend(raw.iter().skip(1).cloned());
        resolved.extend(resolve_path(
            &expanded,
            module_path,
            scope,
            resolution,
            depth + 1,
        ));
    }
    Some(resolved)
}

/// Resolves a path that matched no alias: known crate/module roots first,
/// then the longest known local module prefix, then the raw fallback.
fn resolve_plain_path(
    raw: &[String],
    module_path: &[String],
    resolution: Resolution<'_>,
) -> Vec<Vec<String>> {
    if let Some(path) = resolve_known_root(raw, resolution) {
        return vec![path];
    }
    if let Some(path) = resolve_local_module(raw, module_path, resolution) {
        return vec![path];
    }
    fallback_path(raw)
}

/// Resolves a path whose leading segment names the package, a top-level
/// module, or a known module, prefixing the package root when needed.
fn resolve_known_root(raw: &[String], resolution: Resolution<'_>) -> Option<Vec<String>> {
    let leading = &raw[0];
    if !(leading == resolution.package_name
        || resolution.top_modules.contains(leading)
        || resolution.modules.contains(&vec![leading.clone()]))
    {
        return None;
    }
    Some(known_root_path(raw, resolution))
}

fn known_root_path(raw: &[String], resolution: Resolution<'_>) -> Vec<String> {
    let leading = &raw[0];
    if leading == resolution.package_name || resolution.modules.contains(&vec![leading.clone()]) {
        raw.to_vec()
    } else {
        let mut path = vec![resolution.package_name.to_owned()];
        path.extend(raw.iter().cloned());
        path
    }
}

/// Resolves a path against the longest known local module prefix.
fn resolve_local_module(
    raw: &[String],
    module_path: &[String],
    resolution: Resolution<'_>,
) -> Option<Vec<String>> {
    for prefix_len in (1..=raw.len()).rev() {
        let mut local_candidate = module_path.to_vec();
        local_candidate.extend(raw[..prefix_len].iter().cloned());
        if resolution.modules.contains(&local_candidate) {
            local_candidate.extend(raw[prefix_len..].iter().cloned());
            return Some(local_candidate);
        }
    }
    None
}

/// Falls back to the raw path for multi-segment paths and prelude names.
fn fallback_path(raw: &[String]) -> Vec<Vec<String>> {
    if raw.len() > 1 || is_prelude_name(&raw[0]) {
        vec![raw.to_vec()]
    } else {
        Vec::new()
    }
}

fn is_prelude_name(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "char"
            | "str"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
            | "Box"
            | "Vec"
            | "String"
            | "Option"
            | "Result"
            | "Send"
            | "Sync"
            | "Sized"
            | "Unpin"
            | "Copy"
            | "Clone"
            | "Drop"
            | "Fn"
            | "FnMut"
            | "FnOnce"
            | "IntoIterator"
            | "Iterator"
            | "DoubleEndedIterator"
            | "ExactSizeIterator"
            | "Extend"
            | "FromIterator"
            | "From"
            | "Into"
            | "TryFrom"
            | "TryInto"
            | "AsRef"
            | "AsMut"
            | "Default"
            | "Eq"
            | "PartialEq"
            | "Ord"
            | "PartialOrd"
            | "ToOwned"
            | "ToString"
    )
}
