//! Alias and re-export placeholder resolution: `__alias__` globalThis hops
//! and `__reexport__` named/star re-export merging.

use std::collections::HashMap;

use super::model::{export_ident, CompatExport, ShimModule};

pub(super) fn resolve_aliases(modules: &mut [ShimModule], prelude: &[CompatExport]) {
    for module in modules.iter_mut() {
        module.exports = resolve_module_aliases(&module.exports, prelude);
    }
    let by_spec: HashMap<String, Vec<CompatExport>> = modules
        .iter()
        .map(|m| (m.specifier.clone(), m.exports.clone()))
        .collect();
    for module in modules.iter_mut() {
        module.exports = resolve_reexports(&module.exports, &by_spec);
    }
}

fn resolve_module_aliases(exports: &[CompatExport], prelude: &[CompatExport]) -> Vec<CompatExport> {
    let mut next = Vec::new();
    for exp in exports {
        if let CompatExport::Value { name } = exp {
            if let Some((local, target)) = alias_target(name) {
                next.push(resolve_alias_target(prelude, local, target));
                continue;
            }
        }
        next.push(exp.clone());
    }
    next
}

fn alias_target(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("__alias__")
        .and_then(|s| s.split_once("__"))
}

fn resolve_alias_target(prelude: &[CompatExport], local: &str, target: &str) -> CompatExport {
    match find_named(prelude, target) {
        Some(found) => rename_export(found, local),
        None => CompatExport::Value {
            name: local.to_string(),
        },
    }
}

fn resolve_reexports(
    exports: &[CompatExport],
    by_spec: &HashMap<String, Vec<CompatExport>>,
) -> Vec<CompatExport> {
    let mut next = Vec::new();
    for exp in exports {
        if let CompatExport::Value { name } = exp {
            if let Some(re) = reexport_parts(name) {
                push_reexport_resolved(&mut next, &re, by_spec);
                continue;
            }
        }
        next.push(exp.clone());
    }
    next
}

struct ReexportParts {
    exported: String,
    orig: String,
    from: String,
}

fn reexport_parts(name: &str) -> Option<ReexportParts> {
    let rest = name.strip_prefix("__reexport__")?;
    let mut parts = rest.splitn(3, "__");
    let exported = parts.next()?;
    let orig = parts.next()?;
    let from = parts.next()?;
    Some(ReexportParts {
        exported: exported.to_string(),
        orig: orig.to_string(),
        from: from.to_string(),
    })
}

fn push_reexport_resolved(
    next: &mut Vec<CompatExport>,
    re: &ReexportParts,
    by_spec: &HashMap<String, Vec<CompatExport>>,
) {
    if re.orig == "*" {
        push_star_reexport(next, by_spec, &re.from);
        return;
    }
    match by_spec
        .get(&re.from)
        .and_then(|exps| find_named(exps, &re.orig))
    {
        Some(found) => next.push(rename_export(found, &re.exported)),
        None => next.push(CompatExport::Value {
            name: re.exported.clone(),
        }),
    }
}

fn push_star_reexport(
    next: &mut Vec<CompatExport>,
    by_spec: &HashMap<String, Vec<CompatExport>>,
    from: &str,
) {
    let Some(found) = by_spec.get(from) else {
        return;
    };
    for exp in found {
        if next.iter().any(|e| export_ident(e) == export_ident(exp)) {
            continue;
        }
        next.push(exp.clone());
    }
}

fn find_named(exports: &[CompatExport], name: &str) -> Option<CompatExport> {
    if name == "default" {
        return exports
            .iter()
            .find(|e| matches!(e, CompatExport::Class { default: true, .. }))
            .cloned();
    }
    exports.iter().find(|e| export_ident(e) == name).cloned()
}

pub(super) fn rename_export(exp: CompatExport, name: &str) -> CompatExport {
    match exp {
        CompatExport::Class {
            default,
            super_name,
            members,
            ..
        } => CompatExport::Class {
            name: name.to_string(),
            default,
            super_name,
            members,
        },
        CompatExport::Object { members, .. } => CompatExport::Object {
            name: name.to_string(),
            members,
        },
        CompatExport::Function {
            params,
            is_async,
            allows_non_promise,
            ..
        } => CompatExport::Function {
            name: name.to_string(),
            params,
            is_async,
            allows_non_promise,
        },
        CompatExport::Value { .. } => CompatExport::Value {
            name: name.to_string(),
        },
    }
}

pub(super) fn resolve_rel(from_file: &str, spec: &str) -> String {
    if !spec.starts_with('.') {
        return spec.to_string();
    }
    let dir = from_file.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in spec.split('/') {
        match seg {
            "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let mut out = String::new();
    if from_file.starts_with('/') {
        out.push('/');
    }
    out.push_str(&parts.join("/"));
    out
}
