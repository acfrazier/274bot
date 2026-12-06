use super::errors::ExportReason;
use super::graph::{ModuleGraph, ModuleNode};
use deno_ast::swc::ast::{
    Decl, ExportSpecifier, Expr, Ident, ModuleDecl, ModuleExportName, ModuleItem, ObjectPatProp,
    Pat,
};
use deno_ast::swc::common::Span;
use deno_ast::swc::ecma_visit::{Visit, VisitWith};
use deno_ast::ProgramRef;
use std::collections::HashSet;
use std::ops::Range;

#[derive(Debug)]
pub(crate) struct ExportSupplier {
    pub span: Range<usize>,
    pub direct_const: Option<DirectConst>,
    pub reason: Option<ExportReason>,
    pub runtime: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct DirectConst {
    pub initializer: Option<Box<Expr>>,
    pub statement_span: Range<usize>,
    pub binding: Option<deno_ast::swc::ast::Id>,
}

impl ModuleGraph {
    pub fn has_runtime_export(&self, name: &str) -> bool {
        !self
            .origins(&self.entry, name, &mut HashSet::new())
            .is_empty()
    }

    pub fn has_runtime_default(&self) -> bool {
        self.has_runtime_export("default")
    }

    pub fn suppliers(&self, name: &str) -> Vec<ExportSupplier> {
        let entry = self.entry();
        let ProgramRef::Module(module) = entry.parsed.program_ref() else {
            return Vec::new();
        };
        let mut suppliers = Vec::new();
        for item in &module.body {
            let ModuleItem::ModuleDecl(declaration) = item else {
                continue;
            };
            match declaration {
                ModuleDecl::ExportDecl(export) => {
                    collect_export_decl_suppliers(entry, export, name, &mut suppliers);
                }
                ModuleDecl::ExportNamed(export) if !export.type_only => {
                    collect_reexport_suppliers(self, entry, export, name, &mut suppliers);
                }
                ModuleDecl::ExportAll(export) if !export.type_only => {
                    collect_export_all_suppliers(self, entry, export, name, &mut suppliers);
                }
                _ => {}
            }
        }
        suppliers
    }

    pub fn compat_shape(&self) -> Option<crate::library::shape::LoadShape> {
        use crate::library::shape::LoadShape;
        let entry = self.entry();
        let ProgramRef::Module(module) = entry.parsed.program_ref() else {
            return None;
        };
        let mut markers = CompatMarkers::default();
        module.visit_with(&mut markers);
        if markers.define_bot || markers.compat_property || markers.compat_declaration {
            return Some(LoadShape::CompatDefineBot);
        }
        for item in &module.body {
            let ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(export)) = item else {
                continue;
            };
            let deno_ast::swc::ast::DefaultDecl::Class(class) = &export.decl else {
                continue;
            };
            if let Some(super_class) = &class.class.super_class {
                if is_compat_bot_base(super_class) {
                    return Some(LoadShape::CompatClass);
                }
            }
        }
        None
    }
}

/// Suppliers from one `export const/var/let …` or `export function/class …`
/// declaration that names `name`.
fn collect_export_decl_suppliers(
    entry: &ModuleNode,
    export: &deno_ast::swc::ast::ExportDecl,
    name: &str,
    suppliers: &mut Vec<ExportSupplier>,
) {
    match &export.decl {
        Decl::Var(var) => {
            for declarator in &var.decls {
                if !pattern_idents(&declarator.name)
                    .iter()
                    .any(|ident| ident.sym.as_ref() == name)
                {
                    continue;
                }
                suppliers.push(var_declarator_supplier(entry, var, declarator, export.span));
            }
        }
        decl => {
            if declaration_all_idents(decl)
                .iter()
                .any(|ident| ident.sym.as_ref() == name)
            {
                suppliers.push(ExportSupplier {
                    span: statement_range(entry, export.span),
                    direct_const: None,
                    reason: Some(ExportReason::NotDirectConst),
                    runtime: declaration_is_runtime(decl),
                });
            }
        }
    }
}

/// One supplier for a matching `export const`/`var` declarator.
fn var_declarator_supplier(
    entry: &ModuleNode,
    var: &deno_ast::swc::ast::VarDecl,
    declarator: &deno_ast::swc::ast::VarDeclarator,
    export_span: Span,
) -> ExportSupplier {
    let direct = var.kind == deno_ast::swc::ast::VarDeclKind::Const
        && var.decls.len() == 1
        && matches!(declarator.name, Pat::Ident(_))
        && !var.declare;
    let span = statement_range(entry, export_span);
    ExportSupplier {
        span: span.clone(),
        direct_const: direct.then(|| DirectConst {
            initializer: declarator.init.clone(),
            statement_span: span,
            binding: match &declarator.name {
                Pat::Ident(binding) => Some(binding.id.to_id()),
                _ => None,
            },
        }),
        reason: if direct {
            declarator
                .init
                .is_none()
                .then_some(ExportReason::MissingInitializer)
        } else {
            Some(ExportReason::NotDirectConst)
        },
        runtime: !var.declare,
    }
}

/// Suppliers from one `export { … }` (with or without `from`) that re-exports
/// `name`.
fn collect_reexport_suppliers(
    graph: &ModuleGraph,
    entry: &ModuleNode,
    export: &deno_ast::swc::ast::NamedExport,
    name: &str,
    suppliers: &mut Vec<ExportSupplier>,
) {
    for specifier in &export.specifiers {
        let (exported, specifier_span, runtime) = reexport_specifier_identity(specifier);
        if exported != name || !runtime {
            continue;
        }
        if let Some(source) = &export.src {
            collect_source_reexport_supplier(
                graph,
                entry,
                specifier,
                source,
                specifier_span,
                suppliers,
            );
        } else if let ExportSpecifier::Named(named) = specifier {
            collect_local_reexport_supplier(graph, entry, named, name, specifier_span, suppliers);
        }
    }
}

/// The exported name, span, and runtime-ness of one re-export specifier.
fn reexport_specifier_identity(specifier: &ExportSpecifier) -> (String, Span, bool) {
    match specifier {
        ExportSpecifier::Named(named) => (
            export_name(named.exported.as_ref().unwrap_or(&named.orig)),
            named.span,
            !named.is_type_only,
        ),
        ExportSpecifier::Namespace(namespace) => {
            (export_name(&namespace.name), namespace.span, true)
        }
        ExportSpecifier::Default(default) => (
            default.exported.sym.to_string(),
            default.exported.span,
            true,
        ),
    }
}

/// A `export { … } from '…'` specifier whose target supplies `name`.
fn collect_source_reexport_supplier(
    graph: &ModuleGraph,
    entry: &ModuleNode,
    specifier: &ExportSpecifier,
    source: &deno_ast::swc::ast::Str,
    specifier_span: Span,
    suppliers: &mut Vec<ExportSupplier>,
) {
    let Some(target) = entry.targets.get(source.value.to_string_lossy().as_ref()) else {
        return;
    };
    let imported = match specifier {
        ExportSpecifier::Named(named) => export_name(&named.orig),
        ExportSpecifier::Default(_) => "default".to_owned(),
        ExportSpecifier::Namespace(_) => String::new(),
    };
    if matches!(specifier, ExportSpecifier::Namespace(_))
        || !graph.target_origins(target, &imported).is_empty()
    {
        suppliers.push(non_direct_supplier(entry.range(specifier_span)));
    }
}
/// A local `export { name }` specifier whose binding resolves at runtime.
fn collect_local_reexport_supplier(
    graph: &ModuleGraph,
    entry: &ModuleNode,
    named: &deno_ast::swc::ast::ExportNamedSpecifier,
    name: &str,
    specifier_span: Span,
    suppliers: &mut Vec<ExportSupplier>,
) {
    let ModuleExportName::Ident(local) = &named.orig else {
        return;
    };
    if entry.type_only.contains(&local.to_id()) {
        return;
    }
    if !graph
        .origins(&graph.entry, name, &mut HashSet::new())
        .is_empty()
    {
        suppliers.push(non_direct_supplier(entry.range(specifier_span)));
    }
}

/// Suppliers from one `export * from '…'` whose target supplies `name`.
fn collect_export_all_suppliers(
    graph: &ModuleGraph,
    entry: &ModuleNode,
    export: &deno_ast::swc::ast::ExportAll,
    name: &str,
    suppliers: &mut Vec<ExportSupplier>,
) {
    let Some(target) = entry
        .targets
        .get(export.src.value.to_string_lossy().as_ref())
    else {
        return;
    };
    if !graph.target_origins(target, name).is_empty() {
        suppliers.push(non_direct_supplier(entry.range(export.span)));
    }
}

/// Whether a default-exported class extends a supported compat base.
fn is_compat_bot_base(super_class: &Expr) -> bool {
    matches!(unwrap_expression(super_class), Expr::Ident(ident) if matches!(
        ident.sym.as_ref(),
        "LoopingBot" | "TaskBot" | "TreeBot" | "AgilityCourseBot" | "BankMagicBot"
            | "GatheringBot" | "HuntingBot"
    ))
}

fn non_direct_supplier(span: Range<usize>) -> ExportSupplier {
    ExportSupplier {
        span,
        direct_const: None,
        reason: Some(ExportReason::NotDirectConst),
        runtime: true,
    }
}

pub(super) fn export_name(name: &ModuleExportName) -> String {
    name.atom().to_string()
}

fn statement_range(node: &ModuleNode, span: Span) -> Range<usize> {
    let mut range = node.range(span);
    let bytes = node.source.as_bytes();
    let mut cursor = range.end.min(bytes.len());
    loop {
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t' | 0x0b | 0x0c) {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b';' {
            cursor += 1;
            range.end = cursor;
            continue;
        }
        if cursor + 1 < bytes.len() && bytes[cursor..cursor + 2] == *b"/*" {
            if let Some(end) = bytes[cursor + 2..]
                .windows(2)
                .position(|window| window == b"*/")
            {
                cursor += end + 4;
                range.end = cursor;
                continue;
            }
        }
        if cursor + 1 < bytes.len() && bytes[cursor..cursor + 2] == *b"//" {
            while cursor < bytes.len() && !matches!(bytes[cursor], b'\r' | b'\n') {
                cursor += 1;
            }
            range.end = cursor;
        }
        break;
    }
    range
}

fn declaration_all_idents(declaration: &Decl) -> Vec<&Ident> {
    match declaration {
        Decl::Var(var) => var
            .decls
            .iter()
            .flat_map(|decl| pattern_idents(&decl.name))
            .collect(),
        Decl::Fn(function) => vec![&function.ident],
        Decl::Class(class) => vec![&class.ident],
        Decl::TsEnum(declaration) => vec![&declaration.id],
        Decl::TsModule(declaration) => match &declaration.id {
            deno_ast::swc::ast::TsModuleName::Ident(ident) => vec![ident],
            deno_ast::swc::ast::TsModuleName::Str(_) => Vec::new(),
        },
        Decl::TsInterface(declaration) => vec![&declaration.id],
        Decl::TsTypeAlias(declaration) => vec![&declaration.id],
        Decl::Using(using) => using
            .decls
            .iter()
            .flat_map(|decl| pattern_idents(&decl.name))
            .collect(),
    }
}

pub(super) fn declaration_value_idents(declaration: &Decl) -> Vec<&Ident> {
    match declaration {
        Decl::Var(var) if !var.declare => var
            .decls
            .iter()
            .flat_map(|decl| pattern_idents(&decl.name))
            .collect(),
        Decl::Fn(function) if !function.declare => vec![&function.ident],
        Decl::Class(class) if !class.declare => vec![&class.ident],
        Decl::TsEnum(declaration) if !declaration.declare => vec![&declaration.id],
        Decl::TsModule(declaration) if !declaration.declare => match &declaration.id {
            deno_ast::swc::ast::TsModuleName::Ident(ident) => vec![ident],
            deno_ast::swc::ast::TsModuleName::Str(_) => Vec::new(),
        },
        Decl::Using(using) => using
            .decls
            .iter()
            .flat_map(|decl| pattern_idents(&decl.name))
            .collect(),
        _ => Vec::new(),
    }
}

fn declaration_is_runtime(declaration: &Decl) -> bool {
    !declaration_value_idents(declaration).is_empty()
}

pub(super) fn pattern_idents(pattern: &Pat) -> Vec<&Ident> {
    match pattern {
        Pat::Ident(binding) => vec![&binding.id],
        Pat::Array(array) => array
            .elems
            .iter()
            .flatten()
            .flat_map(pattern_idents)
            .collect(),
        Pat::Rest(rest) => pattern_idents(&rest.arg),
        Pat::Object(object) => object
            .props
            .iter()
            .flat_map(|property| match property {
                ObjectPatProp::KeyValue(property) => pattern_idents(&property.value),
                ObjectPatProp::Assign(property) => vec![&property.key.id],
                ObjectPatProp::Rest(property) => pattern_idents(&property.arg),
            })
            .collect(),
        Pat::Assign(assignment) => pattern_idents(&assignment.left),
        Pat::Invalid(_) | Pat::Expr(_) => Vec::new(),
    }
}

#[derive(Default)]
struct CompatMarkers {
    define_bot: bool,
    compat_property: bool,
    compat_declaration: bool,
}

impl Visit for CompatMarkers {
    fn visit_decl(&mut self, declaration: &Decl) {
        if declaration_value_idents(declaration)
            .iter()
            .any(|ident| ident.sym.as_ref() == "__rs2b0tManifest")
        {
            self.compat_declaration = true;
        }
        declaration.visit_children_with(self);
    }

    fn visit_call_expr(&mut self, call: &deno_ast::swc::ast::CallExpr) {
        if let deno_ast::swc::ast::Callee::Expr(callee) = &call.callee {
            if matches!(unwrap_expression(callee), Expr::Ident(ident) if ident.sym.as_ref() == "defineBot")
            {
                self.define_bot = true;
            }
        }
        call.visit_children_with(self);
    }

    fn visit_prop(&mut self, property: &deno_ast::swc::ast::Prop) {
        let key = match property {
            deno_ast::swc::ast::Prop::KeyValue(property) => Some(&property.key),
            deno_ast::swc::ast::Prop::Method(property) => Some(&property.key),
            deno_ast::swc::ast::Prop::Getter(property) => Some(&property.key),
            deno_ast::swc::ast::Prop::Setter(property) => Some(&property.key),
            deno_ast::swc::ast::Prop::Shorthand(_) | deno_ast::swc::ast::Prop::Assign(_) => None,
        };
        if key.is_some_and(|key| match key {
            deno_ast::swc::ast::PropName::Ident(ident) => ident.sym.as_ref() == "__rs2b0tManifest",
            deno_ast::swc::ast::PropName::Str(value) => {
                value.value.as_str() == Some("__rs2b0tManifest")
            }
            _ => false,
        }) {
            self.compat_property = true;
        }
        property.visit_children_with(self);
    }
}

pub(super) fn unwrap_expression(mut expr: &Expr) -> &Expr {
    loop {
        expr = match expr {
            Expr::Paren(wrapper) => &wrapper.expr,
            Expr::TsAs(wrapper) => &wrapper.expr,
            Expr::TsTypeAssertion(wrapper) => &wrapper.expr,
            Expr::TsConstAssertion(wrapper) => &wrapper.expr,
            Expr::TsSatisfies(wrapper) => &wrapper.expr,
            _ => return expr,
        };
    }
}
