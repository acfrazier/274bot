//! Syntax-based scanning for the navigation planner surface.
//!
//! This test helper walks attached Rust sources to check planner allowlists,
//! test-only scope, unsupported source forms, and unattached Rust files. It
//! follows modules, includes, imports, aliases, and macro tokens to support
//! those source-level checks.
//!
//! The scanner does not implement Rust name resolution and is not the action
//! capability deny list. Compiler-resolved Clippy lints enforce that boundary.

mod aliases;
mod attrs;
mod collector;
mod macros;
mod modules;
mod resolution;
mod roots;
mod source_files;
mod use_tree;
mod workspace;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use syn::visit::Visit;

use aliases::{file_aliases, top_level_modules};
use collector::PathCollector;
use modules::{load_units, Entry};
use resolution::normalize_path;
use roots::cargo_roots;
use source_files::{collect_rust_files, read_source_map};
use workspace::WorkspacePathCollector;

/// Source files keyed by paths relative to a package root.
pub type SourceMap = BTreeMap<PathBuf, String>;

/// Whether a source path can be compiled in a normal build or only in tests.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Scope {
    Production,
    Test,
}

/// The syntax form that supplied a resolved path.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum PathKind {
    Use,
    Qualified,
    Attribute,
    MacroToken,
    Glob,
}

/// A scanner finding or an unsupported source form.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum FindingKind {
    UsePath,
    QualifiedPath,
    AttributePath,
    MacroTokenPath,
    DeniedGlob,
    AncestorGlob,
    UnsupportedMacroForm,
    UnsupportedCfgAttr,
    UnattachedFile,
    UnsupportedReexportGlob,
    UnsupportedReexport,
    UnresolvedModule,
    ParseError,
    ReadError,
}

/// One path occurrence after alias and module-root resolution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourcePath {
    pub path: String,
    pub kind: PathKind,
    pub scope: Scope,
    pub file: PathBuf,
}

/// One scanner finding.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Finding {
    pub kind: FindingKind,
    pub path: Option<String>,
    pub scope: Scope,
    pub file: PathBuf,
    pub detail: String,
}

/// The complete result of one source scan.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScanReport {
    pub paths: Vec<SourcePath>,
    pub findings: Vec<Finding>,
}

/// One workspace path whose first segment matches a selected crate root.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct WorkspacePath {
    /// The source file that contains the path, relative to the workspace root.
    pub file: PathBuf,
    /// The complete path, including the selected root.
    pub path: String,
}

/// Scan all assigned Rust roots in a crate directory.
///
/// Roots are `src/main.rs`, `src/lib.rs`, each direct `src/bin/*.rs`, `build.rs`,
/// each direct `examples/*.rs`, and each direct `tests/*.rs`. Files under `src`
/// that no root reaches are findings.
pub fn scan_package(
    package_root: &Path,
    package_name: &str,
    relevant_roots: &[&str],
    denied_prefixes: &[&str],
) -> ScanReport {
    let (files, mut findings) = read_source_map(package_root);
    let mut report = scan_sources(&files, package_name, relevant_roots, denied_prefixes);
    report.findings.append(&mut findings);
    sort_report(&mut report);
    report
}

/// Scan an in-memory package tree with the normal Cargo source roots.
pub fn scan_sources(
    files: &SourceMap,
    package_name: &str,
    relevant_roots: &[&str],
    denied_prefixes: &[&str],
) -> ScanReport {
    let entries = cargo_roots(files, package_name);
    scan_entries(
        files,
        &entries,
        package_name,
        relevant_roots,
        denied_prefixes,
        true,
    )
}

/// Scan one in-memory source file as a crate root.
pub fn scan_text(
    source: &str,
    file: &str,
    package_name: &str,
    scope: Scope,
    relevant_roots: &[&str],
    denied_prefixes: &[&str],
) -> ScanReport {
    let path = normalize_path(Path::new(file));
    let mut files = SourceMap::new();
    files.insert(path.clone(), source.to_owned());
    let entry = Entry {
        module_dir: path.parent().unwrap_or_else(|| Path::new("")).to_path_buf(),
        root_file: path.clone(),
        file: path,
        module_path: vec![package_name.to_owned()],
        scope,
    };
    scan_entries(
        &files,
        &[entry],
        package_name,
        relevant_roots,
        denied_prefixes,
        false,
    )
}

/// Collect paths rooted at `crate_root` from every Rust file under workspace `crates/` and `tools/`.
///
/// This scan reports only parsed paths. It does not apply the planner scanner's
/// scope rules or reject syntax such as `cfg_attr` and `$crate`.
pub fn scan_workspace_paths(
    workspace_root: &Path,
    crate_root: &str,
) -> Result<Vec<WorkspacePath>, Vec<Finding>> {
    let mut files = SourceMap::new();
    let mut findings = Vec::new();
    for directory in ["crates", "tools"] {
        collect_rust_files(
            workspace_root,
            &workspace_root.join(directory),
            &mut files,
            &mut findings,
        );
    }
    match scan_workspace_sources(&files, crate_root) {
        Ok(mut paths) => {
            if findings.is_empty() {
                paths.sort();
                paths.dedup();
                Ok(paths)
            } else {
                findings.sort();
                Err(findings)
            }
        }
        Err(mut parse_findings) => {
            findings.append(&mut parse_findings);
            findings.sort();
            Err(findings)
        }
    }
}

/// Collect paths rooted at `crate_root` from an in-memory workspace source map.
pub fn scan_workspace_sources(
    files: &SourceMap,
    crate_root: &str,
) -> Result<Vec<WorkspacePath>, Vec<Finding>> {
    let mut paths = Vec::new();
    let mut findings = Vec::new();
    for (file, source) in files {
        match syn::parse_file(source) {
            Ok(syntax) => {
                let mut collector = WorkspacePathCollector {
                    crate_root,
                    file,
                    paths: &mut paths,
                };
                collector.visit_file(&syntax);
            }
            Err(error) => findings.push(Finding {
                kind: FindingKind::ParseError,
                path: None,
                scope: Scope::Production,
                file: file.clone(),
                detail: error.to_string(),
            }),
        }
    }
    paths.sort();
    paths.dedup();
    if findings.is_empty() {
        Ok(paths)
    } else {
        findings.sort();
        Err(findings)
    }
}

fn scan_entries(
    files: &SourceMap,
    entries: &[Entry],
    package_name: &str,
    relevant_roots: &[&str],
    denied_prefixes: &[&str],
    report_unattached: bool,
) -> ScanReport {
    let mut tree = load_units(files, entries);
    tree.modules
        .extend(relevant_roots.iter().map(|root| vec![(*root).to_owned()]));
    let mut report = ScanReport::default();
    report.findings.extend(tree.findings);
    let mut paths = Vec::new();
    let mut path_findings = Vec::new();
    let top_modules = top_level_modules(&tree.modules, package_name);

    let aliases = file_aliases(&tree.units, package_name, &top_modules, &tree.modules);
    for unit in &tree.units {
        let mut collector = PathCollector {
            package_name,
            relevant_roots,
            denied_prefixes,
            top_modules: &top_modules,
            modules: &tree.modules,
            aliases: &aliases[&unit.root_file],
            file: &unit.file,
            module_path: unit.module_path.clone(),
            scope: unit.scope,
            paths: &mut paths,
            findings: &mut path_findings,
        };
        collector.visit_file(&unit.ast);
    }
    report.paths = paths;
    report.findings.append(&mut path_findings);

    if report_unattached {
        for path in files.keys() {
            if path.starts_with("src")
                && path.extension().is_some_and(|ext| ext == "rs")
                && !tree.reached.contains(path)
            {
                report.findings.push(Finding {
                    kind: FindingKind::UnattachedFile,
                    path: None,
                    scope: Scope::Production,
                    file: path.clone(),
                    detail: "Rust source file under src is not attached to a crate root".to_owned(),
                });
            }
        }
    }
    sort_report(&mut report);
    report
}

fn sort_report(report: &mut ScanReport) {
    report.paths.sort_by(|left, right| {
        (&left.file, left.scope, left.kind, &left.path).cmp(&(
            &right.file,
            right.scope,
            right.kind,
            &right.path,
        ))
    });
    report.findings.sort();
}
