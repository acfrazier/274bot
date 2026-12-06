use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use syn::parse::Parser;
use syn::Item;

use super::attrs::{item_attrs, scope_after_attrs};
use super::resolution::normalize_path;
use super::{Finding, FindingKind, Scope, SourceMap};

/// Reads every `.rs` file under `root`, then follows `include!` paths found
/// in the parsed sources, reading included files from disk as needed.
pub(super) fn read_source_map(root: &Path) -> (SourceMap, Vec<Finding>) {
    let mut files = SourceMap::new();
    let mut findings = Vec::new();
    collect_rust_files(root, root, &mut files, &mut findings);
    // Includes can have any extension and can be outside the source directory.
    let mut pending: Vec<_> = files.keys().cloned().collect();
    let mut visited = HashSet::new();
    while let Some(file) = pending.pop() {
        if !visited.insert(file.clone()) {
            continue;
        }
        let Ok(ast) = syn::parse_file(&files[&file]) else {
            continue;
        };
        let mut includes = Vec::new();
        collect_include_files(&ast.items, &file, Scope::Production, &mut includes);
        for included in includes {
            if !files.contains_key(&included) {
                match fs::read_to_string(root.join(&included)) {
                    Ok(source) => {
                        files.insert(included.clone(), source);
                    }
                    Err(error) => {
                        findings.push(Finding {
                            kind: FindingKind::ReadError,
                            path: None,
                            scope: Scope::Production,
                            file: included,
                            detail: error.to_string(),
                        });
                        continue;
                    }
                }
            }
            pending.push(included);
        }
    }
    (files, findings)
}

/// Recursively collects every `.rs` file under `dir` into `files`, keyed by
/// its path relative to `root`. Directory-read failures become findings.
pub(super) fn collect_rust_files(
    root: &Path,
    dir: &Path,
    files: &mut SourceMap,
    findings: &mut Vec<Finding>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            findings.push(read_error(root, dir, error));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                findings.push(read_error(root, dir, error));
                continue;
            }
        };
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                findings.push(read_error(root, &path, error));
                continue;
            }
        };
        if file_type.is_dir() {
            collect_rust_files(root, &path, files, findings);
        } else if file_type.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            let relative = normalize_path(path.strip_prefix(root).unwrap_or(&path));
            match fs::read_to_string(&path) {
                Ok(source) => {
                    files.insert(relative, source);
                }
                Err(error) => findings.push(Finding {
                    kind: FindingKind::ReadError,
                    path: None,
                    scope: Scope::Production,
                    file: relative,
                    detail: error.to_string(),
                }),
            }
        }
    }
}

/// Collects the `include!` target files reachable from `items`, honoring the
/// `cfg(test)` scope of each declaration.
fn collect_include_files(
    items: &[Item],
    file: &Path,
    inherited_scope: Scope,
    output: &mut Vec<PathBuf>,
) {
    for item in items {
        let scope = scope_after_attrs(item_attrs(item), inherited_scope);
        if scope != Scope::Production {
            continue;
        }
        match item {
            Item::Macro(invocation) if is_include(invocation) => {
                if let Ok(included) = include_file(invocation, file) {
                    output.push(included);
                }
            }
            Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    collect_include_files(items, file, scope, output);
                }
            }
            _ => {}
        }
    }
}

/// True when the macro invocation is a plain or `std::`-qualified `include!`.
pub(super) fn is_include(invocation: &syn::ItemMacro) -> bool {
    invocation.ident.is_none()
        && (invocation.mac.path.is_ident("include")
            || invocation
                .mac
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .eq(["std", "include"]))
}

/// Resolves one `include!` invocation to its normalized target path.
pub(super) fn include_file(invocation: &syn::ItemMacro, file: &Path) -> Result<PathBuf, String> {
    let parser = syn::punctuated::Punctuated::<syn::LitStr, syn::Token![,]>::parse_terminated;
    let paths = parser
        .parse2(invocation.mac.tokens.clone())
        .map_err(|error| format!("include! requires one literal source path: {error}"))?;
    if paths.len() != 1 {
        return Err("include! requires one literal source path".to_owned());
    }
    let directory = file.parent().unwrap_or_else(|| Path::new(""));
    Ok(normalize_path(&directory.join(paths[0].value())))
}

fn read_error(root: &Path, dir: &Path, error: std::io::Error) -> Finding {
    Finding {
        kind: FindingKind::ReadError,
        path: None,
        scope: Scope::Production,
        file: dir.strip_prefix(root).unwrap_or(dir).to_path_buf(),
        detail: error.to_string(),
    }
}
