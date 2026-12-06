//! Static `import` / `export … from` declarations of a TS or JS module, read
//! from the `deno_ast` parse rather than a text scan. Type-only declarations
//! are flagged so load scans follow only what the transpiled module imports.

use super::ast::strip_bom;
use deno_ast::swc::ast::{
    ExportSpecifier, ImportDecl, ImportSpecifier, ModuleDecl, ModuleExportName, ModuleItem,
    NamedExport, Str,
};
use deno_ast::ProgramRef;

/// One static module dependency of a source, in source order.
pub struct ModuleImport {
    /// The quoted module specifier.
    pub(crate) specifier: String,
    /// `(local, exported)` bindings of an `import` (default imports bind
    /// their local name to itself). Empty for re-exports and side-effect imports.
    pub(crate) bindings: Vec<(String, String)>,
    /// False when TS strips the whole declaration (`import type`,
    /// `import { type A }`, `export type { A } from`).
    pub(crate) runtime: bool,
}

impl ModuleImport {
    pub fn into_specifier(self) -> String {
        self.specifier
    }

    pub fn is_runtime(&self) -> bool {
        self.runtime
    }
}

/// Every static dependency of `source`. A source that does not parse as
/// TypeScript has none here; the transpile at Load reports that failure.
pub fn module_imports(source: &str) -> Vec<ModuleImport> {
    let Some(parsed) = parse_typescript(source) else {
        return Vec::new();
    };
    let ProgramRef::Module(module) = parsed.program_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in &module.body {
        let ModuleItem::ModuleDecl(decl) = item else {
            continue;
        };
        out.extend(module_decl_import(decl));
    }
    out
}

fn parse_typescript(source: &str) -> Option<deno_ast::ParsedSource> {
    let (source, _) = strip_bom(source);
    let specifier = deno_ast::ModuleSpecifier::parse("file:///module.ts").ok()?;
    deno_ast::parse_module(deno_ast::ParseParams {
        specifier,
        text: source.into(),
        media_type: deno_ast::MediaType::TypeScript,
        capture_tokens: false,
        scope_analysis: false,
        maybe_syntax: None,
    })
    .ok()
}

fn module_decl_import(decl: &ModuleDecl) -> Option<ModuleImport> {
    match decl {
        ModuleDecl::Import(import) => Some(import_decl(import)),
        ModuleDecl::ExportAll(export) => Some(ModuleImport {
            specifier: specifier_text(&export.src),
            bindings: Vec::new(),
            runtime: !export.type_only,
        }),
        ModuleDecl::ExportNamed(export) => named_export_import(export),
        _ => None,
    }
}

fn import_decl(import: &ImportDecl) -> ModuleImport {
    ModuleImport {
        specifier: specifier_text(&import.src),
        bindings: import
            .specifiers
            .iter()
            .filter_map(import_binding)
            .collect(),
        runtime: !import.type_only && !all_type_only_imports(&import.specifiers),
    }
}

/// A re-export without a source (`export { a }`) imports nothing.
fn named_export_import(export: &NamedExport) -> Option<ModuleImport> {
    let src = export.src.as_ref()?;
    Some(ModuleImport {
        specifier: specifier_text(src),
        bindings: Vec::new(),
        runtime: !export.type_only && !all_type_only_exports(&export.specifiers),
    })
}

fn import_binding(spec: &ImportSpecifier) -> Option<(String, String)> {
    match spec {
        ImportSpecifier::Named(named) => {
            let local = named.local.sym.to_string();
            let exported = named
                .imported
                .as_ref()
                .map_or_else(|| local.clone(), export_name);
            Some((local, exported))
        }
        ImportSpecifier::Default(default) => {
            let local = default.local.sym.to_string();
            Some((local.clone(), local))
        }
        ImportSpecifier::Namespace(_) => None,
    }
}

fn all_type_only_imports(specs: &[ImportSpecifier]) -> bool {
    !specs.is_empty() && specs.iter().all(is_type_only_import)
}

fn is_type_only_import(spec: &ImportSpecifier) -> bool {
    matches!(spec, ImportSpecifier::Named(named) if named.is_type_only)
}

fn all_type_only_exports(specs: &[ExportSpecifier]) -> bool {
    !specs.is_empty() && specs.iter().all(is_type_only_export)
}

fn is_type_only_export(spec: &ExportSpecifier) -> bool {
    matches!(spec, ExportSpecifier::Named(named) if named.is_type_only)
}

fn specifier_text(src: &Str) -> String {
    src.value.to_string_lossy().into_owned()
}

fn export_name(name: &ModuleExportName) -> String {
    name.atom().to_string()
}
