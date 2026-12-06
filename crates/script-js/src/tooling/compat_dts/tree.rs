//! Declaration-tree export: write one `.d.ts` per authored module under a
//! root, rewriting quoted star imports to relative paths, plus the barrel
//! value-export scan used by the drift gate.

use std::collections::HashSet;
use std::path::Path;

use super::authored::load_authored_dts;
use super::model::{module_suffix, AuthoredSurface};

/// Write one `.d.ts` per authored module under `root`, mirroring `/rs2b0t/bot/`.
/// Catalog scripts import relative `../../api/game/Game.js`; TypeScript
/// resolves those to files, not ambient wildcards. Extra O-SCRIPT-API
/// modules are included when they appear in the authored surface.
pub fn write_compat_dts_tree(root: &Path) -> Result<(), String> {
    write_authored_dts_tree(&load_authored_dts()?, root)
}

pub fn write_authored_dts_tree(authored: &AuthoredSurface, root: &Path) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("mkdir {}: {e}", root.display()))?;
    for module in &authored.modules {
        if module.specifier == "@rs2b0t/api" {
            continue;
        }
        let Some(rel) = tree_rel(&module.specifier) else {
            continue;
        };
        let path = root.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        let mut src = String::with_capacity(authored.preamble.len() + module.body.len());
        src.push_str(&authored.preamble);
        let from_dir = Path::new(&rel)
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        src.push_str(&rewrite_quoted_star_imports(
            module.body.trim_start(),
            &from_dir,
        ));
        if !src.ends_with('\n') {
            src.push('\n');
        }
        std::fs::write(&path, src).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(())
}

fn tree_rel(specifier: &str) -> Option<String> {
    let suffix = specifier
        .strip_prefix('*')
        .or_else(|| module_suffix(specifier))?;
    let file = suffix
        .strip_suffix(".js")
        .or_else(|| suffix.strip_suffix(".ts"))
        .unwrap_or(suffix);
    Some(format!("{file}.d.ts"))
}

fn rewrite_quoted_star_imports(body: &str, from_dir: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    let bytes = body.as_bytes();
    while i < bytes.len() {
        let q = bytes[i];
        if (q == b'\'' || q == b'"') && bytes.get(i + 1) == Some(&b'*') {
            if let Some(end) = body[i + 2..].find(q as char) {
                let inner = &body[i + 2..i + 2 + end];
                if !inner.contains('\n') && (inner.ends_with(".js") || inner.ends_with(".ts")) {
                    out.push(q as char);
                    out.push_str(&relative_from_dir(from_dir, inner));
                    out.push(q as char);
                    i = i + 3 + end;
                    continue;
                }
            }
        }
        let ch = body[i..]
            .chars()
            .next()
            .expect("body contains a character at this UTF-8 byte offset");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn relative_from_dir(from_dir: &str, target: &str) -> String {
    if from_dir.is_empty() {
        return format!("./{target}");
    }
    let from: Vec<&str> = from_dir.split('/').filter(|s| !s.is_empty()).collect();
    let to: Vec<&str> = target.split('/').filter(|s| !s.is_empty()).collect();
    let mut i = 0;
    while i < from.len() && i < to.len() && from[i] == to[i] {
        i += 1;
    }
    let mut parts: Vec<&str> = std::iter::repeat_n("..", from.len() - i).collect();
    parts.extend(to[i..].iter().copied());
    let relative = parts.join("/");
    if parts.first().is_some_and(|part| *part == "..") {
        relative
    } else if relative.is_empty() {
        format!("./{}", to.last().copied().unwrap_or(target))
    } else {
        format!("./{relative}")
    }
}

pub(super) fn barrel_duplicate_value_exports(body: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut dups = Vec::new();
    for name in barrel_value_export_names(body) {
        if !seen.insert(name.clone()) {
            dups.push(name);
        }
    }
    dups.sort();
    dups.dedup();
    dups
}

fn barrel_value_export_names(body: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("export type ") {
            continue;
        }
        if let Some(rest) = t.strip_prefix("export {") {
            push_brace_export_names(rest, &mut names);
            continue;
        }
        if let Some(rest) = t.strip_prefix("export const ") {
            push_const_export_name(rest, &mut names);
            continue;
        }
        if let Some(rest) = t.strip_prefix("export function ") {
            push_function_export_name(rest, &mut names);
            continue;
        }
        if let Some(rest) = t.strip_prefix("export class ") {
            push_class_export_name(rest, &mut names);
        }
    }
    names
}

fn push_brace_export_names(rest: &str, names: &mut Vec<String>) {
    if let Some(inside) = rest.split('}').next() {
        for n in inside.split(',') {
            let n = n.trim();
            if !n.is_empty() {
                names.push(n.to_string());
            }
        }
    }
}

fn push_const_export_name(rest: &str, names: &mut Vec<String>) {
    if let Some(n) = rest.split(|c: char| c == ':' || c.is_whitespace()).next() {
        if !n.is_empty() {
            names.push(n.to_string());
        }
    }
}

fn push_function_export_name(rest: &str, names: &mut Vec<String>) {
    if let Some(n) = rest.split('(').next() {
        let n = n.trim();
        if !n.is_empty() {
            names.push(n.to_string());
        }
    }
}

fn push_class_export_name(rest: &str, names: &mut Vec<String>) {
    if let Some(n) = rest.split(|c: char| c.is_whitespace() || c == '{').next() {
        if !n.is_empty() {
            names.push(n.to_string());
        }
    }
}
