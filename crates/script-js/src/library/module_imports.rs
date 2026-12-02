//! Static `import` / `export … from` declarations of a TS or JS module, read
//! from the `deno_ast` parse rather than a text scan. Type-only declarations
//! are flagged so load scans follow only what the transpiled module imports.

use super::ast::strip_bom;
use deno_ast::swc::ast::ExportSpecifier;
use deno_ast::swc::ast::{ImportSpecifier, ModuleDecl, ModuleExportName, ModuleItem};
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
    let (source, _) = strip_bom(source);
    let Ok(specifier) = deno_ast::ModuleSpecifier::parse("file:///module.ts") else {
        return Vec::new();
    };
    let Ok(parsed) = deno_ast::parse_module(deno_ast::ParseParams {
        specifier,
        text: source.into(),
        media_type: deno_ast::MediaType::TypeScript,
        capture_tokens: false,
        scope_analysis: false,
        maybe_syntax: None,
    }) else {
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
        match decl {
            ModuleDecl::Import(import) => {
                let bindings = import
                    .specifiers
                    .iter()
                    .filter_map(|spec| match spec {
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
                    })
                    .collect();

                let all_type_only = !import.specifiers.is_empty()
                    && import.specifiers.iter().all(
                        |spec| matches!(spec, ImportSpecifier::Named(named) if named.is_type_only),
                    );
                out.push(ModuleImport {
                    specifier: import.src.value.to_string_lossy().into_owned(),
                    bindings,

                    runtime: !import.type_only && !all_type_only,
                });
            }
            ModuleDecl::ExportAll(export) => out.push(ModuleImport {
                specifier: export.src.value.to_string_lossy().into_owned(),
                bindings: Vec::new(),

                runtime: !export.type_only,
            }),
            ModuleDecl::ExportNamed(export) => {
                let Some(src) = export.src.as_ref() else {
                    continue;
                };

                let all_type_only = !export.specifiers.is_empty()
                    && export.specifiers.iter().all(
                        |spec| matches!(spec, ExportSpecifier::Named(named) if named.is_type_only),
                    );
                out.push(ModuleImport {
                    specifier: src.value.to_string_lossy().into_owned(),
                    bindings: Vec::new(),

                    runtime: !export.type_only && !all_type_only,
                });
            }
            _ => {}
        }
    }
    out
}

fn export_name(name: &ModuleExportName) -> String {
    name.atom().to_string()
}
