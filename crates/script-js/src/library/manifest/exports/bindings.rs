use deno_ast::swc::ast::{Decl, ImportSpecifier, ModuleDecl, ModuleItem};
use deno_ast::{ParsedSource, ProgramRef};
use std::collections::HashSet;

use super::suppliers::pattern_idents;

pub(super) fn type_only_bindings(parsed: &ParsedSource) -> HashSet<deno_ast::swc::ast::Id> {
    let ProgramRef::Module(module) = parsed.program_ref() else {
        return HashSet::new();
    };
    let mut types = HashSet::new();
    let mut values = HashSet::new();
    for item in &module.body {
        match item {
            ModuleItem::ModuleDecl(ModuleDecl::Import(import)) => {
                for specifier in &import.specifiers {
                    let id = import_local(specifier).to_id();
                    if import.type_only || specifier.is_type_only() {
                        types.insert(id);
                    } else {
                        values.insert(id);
                    }
                }
            }
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => {
                collect_decl_bindings(&export.decl, &mut types, &mut values);
            }
            ModuleItem::Stmt(deno_ast::swc::ast::Stmt::Decl(declaration)) => {
                collect_decl_bindings(declaration, &mut types, &mut values);
            }
            _ => {}
        }
    }
    types.retain(|id| !values.contains(id));
    types
}

fn collect_decl_bindings(
    declaration: &Decl,
    types: &mut HashSet<deno_ast::swc::ast::Id>,
    values: &mut HashSet<deno_ast::swc::ast::Id>,
) {
    collect_declared_binding(declaration, types);
    collect_runtime_binding(declaration, values);
}

/// The `declare`-only declarations: interfaces, type aliases, and declared
/// var/fn/class/enum/module bindings.
fn collect_declared_binding(declaration: &Decl, types: &mut HashSet<deno_ast::swc::ast::Id>) {
    match declaration {
        Decl::TsInterface(declaration) => {
            types.insert(declaration.id.to_id());
        }
        Decl::TsTypeAlias(declaration) => {
            types.insert(declaration.id.to_id());
        }
        Decl::Var(var) if var.declare => {
            types.extend(
                var.decls
                    .iter()
                    .flat_map(|decl| pattern_idents(&decl.name))
                    .map(|ident| ident.to_id()),
            );
        }
        Decl::Fn(function) if function.declare => {
            types.insert(function.ident.to_id());
        }
        Decl::Class(class) if class.declare => {
            types.insert(class.ident.to_id());
        }
        Decl::TsEnum(declaration) if declaration.declare => {
            types.insert(declaration.id.to_id());
        }
        Decl::TsModule(declaration) if declaration.declare => {
            if let deno_ast::swc::ast::TsModuleName::Ident(ident) = &declaration.id {
                types.insert(ident.to_id());
            }
        }
        _ => {}
    }
}

/// The runtime-value declarations: plain var/fn/class/enum/module and using.
fn collect_runtime_binding(declaration: &Decl, values: &mut HashSet<deno_ast::swc::ast::Id>) {
    match declaration {
        Decl::Var(var) if !var.declare => {
            values.extend(
                var.decls
                    .iter()
                    .flat_map(|decl| pattern_idents(&decl.name))
                    .map(|ident| ident.to_id()),
            );
        }
        Decl::Fn(function) if !function.declare => {
            values.insert(function.ident.to_id());
        }
        Decl::Class(class) if !class.declare => {
            values.insert(class.ident.to_id());
        }
        Decl::TsEnum(declaration) if !declaration.declare => {
            values.insert(declaration.id.to_id());
        }
        Decl::TsModule(declaration) if !declaration.declare => {
            if let deno_ast::swc::ast::TsModuleName::Ident(ident) = &declaration.id {
                values.insert(ident.to_id());
            }
        }
        Decl::Using(using) => {
            values.extend(
                using
                    .decls
                    .iter()
                    .flat_map(|decl| pattern_idents(&decl.name))
                    .map(|ident| ident.to_id()),
            );
        }
        _ => {}
    }
}

pub(super) fn import_local(specifier: &ImportSpecifier) -> &deno_ast::swc::ast::Ident {
    match specifier {
        ImportSpecifier::Named(named) => &named.local,
        ImportSpecifier::Default(default) => &default.local,
        ImportSpecifier::Namespace(namespace) => &namespace.local,
    }
}
