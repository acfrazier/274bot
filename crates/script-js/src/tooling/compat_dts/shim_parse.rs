//! Shim module parsing: walk isolate JS sources into [`ShimModule`] export
//! tables, recording imports, exports, defaults and re-export placeholders.

use std::collections::{HashMap, HashSet};

use deno_ast::swc::ast::*;
use deno_ast::{MediaType, ParseParams, ParsedSource, ProgramRef};

use super::aliases::{rename_export, resolve_rel};
use super::model::{export_ident, method_body_refuses_not_impl, CompatExport, ShimModule};
use super::promises::infer_promises_in_source;
use super::shim_exports::{class_export, expr_as_export, fn_export, var_export};

pub fn parse_module_source(specifier: &str, source: &str) -> ShimModule {
    let Some(parsed) = parse_js(specifier, source, MediaType::JavaScript) else {
        return ShimModule {
            specifier: specifier.to_string(),
            exports: Vec::new(),
            default_export: None,
            privates: Vec::new(),
        };
    };
    let mut state = ParseState::new(specifier);
    match parsed.program_ref() {
        ProgramRef::Module(module) => {
            for item in &module.body {
                match item {
                    ModuleItem::ModuleDecl(decl) => collect_module_decl(&mut state, decl),
                    ModuleItem::Stmt(stmt) => collect_local_stmt(&mut state, stmt),
                }
            }
        }
        ProgramRef::Script(script) => {
            for stmt in &script.body {
                collect_script_stmt(stmt, &mut state.exports);
            }
        }
    }
    let exports = merge_reexport_placeholders(state.exports, state.pending);
    let privates = collect_private_supers(&exports, &state.locals);
    let mut module = ShimModule {
        specifier: specifier.to_string(),
        exports,
        default_export: state.default_export,
        privates,
    };
    infer_promises_in_source(&mut module, source);
    module
}

pub(super) fn parse_prelude(source: &str) -> Vec<CompatExport> {
    let Some(parsed) = parse_js("/prelude.js", source, MediaType::JavaScript) else {
        return Vec::new();
    };
    let mut exports = Vec::new();
    match parsed.program_ref() {
        ProgramRef::Script(script) => {
            for stmt in &script.body {
                collect_script_stmt(stmt, &mut exports);
            }
        }
        ProgramRef::Module(module) => {
            for item in &module.body {
                if let ModuleItem::Stmt(stmt) = item {
                    collect_script_stmt(stmt, &mut exports);
                }
            }
        }
    }
    exports
}

pub(super) fn is_barrel(specifier: &str) -> bool {
    specifier.ends_with("declared_surface.js") || specifier.ends_with("rs2b0t-api.js")
}

pub(super) fn parse_js(specifier: &str, source: &str, media: MediaType) -> Option<ParsedSource> {
    let url = deno_ast::ModuleSpecifier::parse(&format!("file://{specifier}")).ok()?;
    let (source, _) = crate::library::ast::strip_bom(source);
    deno_ast::parse_program(ParseParams {
        specifier: url,
        text: source.into(),
        media_type: media,
        capture_tokens: false,
        scope_analysis: false,
        maybe_syntax: None,
    })
    .ok()
}

struct PendingReexport {
    exported: String,
    orig: String,
    from: String,
}

pub(super) struct ParseState {
    specifier: String,
    exports: Vec<CompatExport>,
    pending: Vec<PendingReexport>,
    pub(super) imports: HashMap<String, (String, String)>,
    locals: HashMap<String, CompatExport>,
    default_export: Option<String>,
}

impl ParseState {
    pub(super) fn new(specifier: &str) -> Self {
        Self {
            specifier: specifier.to_string(),
            exports: Vec::new(),
            pending: Vec::new(),
            imports: HashMap::new(),
            locals: HashMap::new(),
            default_export: None,
        }
    }

    fn bind(&mut self, name: &str, exp: CompatExport) {
        self.locals.insert(name.to_string(), exp);
    }

    fn push_export(&mut self, exp: CompatExport) {
        let name = export_ident(&exp).to_string();
        self.locals.insert(name, exp.clone());
        self.exports.push(exp);
    }
}

fn collect_module_decl(state: &mut ParseState, decl: &ModuleDecl) {
    match decl {
        ModuleDecl::Import(import) => record_import(state, import),
        ModuleDecl::ExportDecl(ExportDecl { decl, .. }) => bind_export_decl(state, decl),
        ModuleDecl::ExportDefaultDecl(ExportDefaultDecl { decl, .. }) => {
            collect_default_export_decl(state, decl);
        }
        ModuleDecl::ExportDefaultExpr(expr) => {
            if let Expr::Ident(id) = expr.expr.as_ref() {
                state.default_export = Some(id.sym.to_string());
            }
        }
        ModuleDecl::ExportNamed(named) => collect_named_reexports(state, named),
        ModuleDecl::ExportAll(all) => {
            state.pending.push(PendingReexport {
                exported: "*".to_string(),
                orig: "*".to_string(),
                from: resolve_rel(&state.specifier, &all.src.value.to_string_lossy()),
            });
        }
        _ => {}
    }
}

fn collect_default_export_decl(state: &mut ParseState, decl: &DefaultDecl) {
    match decl {
        DefaultDecl::Class(class) => {
            let name = class
                .ident
                .as_ref()
                .map(|i| i.sym.to_string())
                .unwrap_or_else(|| "default".to_string());
            state.default_export = Some(name.clone());
            state.push_export(class_export(&name, &class.class, true));
        }
        DefaultDecl::Fn(func) if !method_body_refuses_not_impl(func.function.body.as_ref()) => {
            let name = func
                .ident
                .as_ref()
                .map(|i| i.sym.to_string())
                .unwrap_or_else(|| "default".to_string());
            state.default_export = Some(name.clone());
            state.push_export(fn_export(&name, &func.function));
        }
        DefaultDecl::Fn(_) => {}
        _ => {}
    }
}

fn collect_named_reexports(state: &mut ParseState, named: &NamedExport) {
    let from = named
        .src
        .as_ref()
        .map(|s| s.value.to_string_lossy().into_owned());
    for spec in &named.specifiers {
        let ExportSpecifier::Named(n) = spec else {
            continue;
        };
        if n.is_type_only {
            continue;
        }
        let orig = export_name(&n.orig);
        let exported = n
            .exported
            .as_ref()
            .map(export_name)
            .unwrap_or_else(|| orig.clone());
        if let Some(from) = &from {
            state.pending.push(PendingReexport {
                exported,
                orig,
                from: resolve_rel(&state.specifier, from),
            });
            continue;
        }
        if let Some((imported_orig, imported_from)) = state.imports.get(&orig).cloned() {
            state.pending.push(PendingReexport {
                exported,
                orig: imported_orig,
                from: imported_from,
            });
            continue;
        }
        if state.exports.iter().any(|e| export_ident(e) == exported) {
            continue;
        }
        if let Some(found) = state.locals.get(&orig).cloned() {
            state.exports.push(rename_export(found, &exported));
        } else {
            state.exports.push(CompatExport::Value { name: exported });
        }
    }
}

pub(super) fn record_import(state: &mut ParseState, import: &ImportDecl) {
    let from = resolve_rel(&state.specifier, &import.src.value.to_string_lossy());
    for spec in &import.specifiers {
        match spec {
            ImportSpecifier::Named(n) => {
                let orig = n
                    .imported
                    .as_ref()
                    .map(export_name)
                    .unwrap_or_else(|| n.local.sym.to_string());
                state
                    .imports
                    .insert(n.local.sym.to_string(), (orig, from.clone()));
            }
            ImportSpecifier::Default(d) => {
                state.imports.insert(
                    d.local.sym.to_string(),
                    ("default".to_string(), from.clone()),
                );
            }
            ImportSpecifier::Namespace(_) => {}
        }
    }
}

fn bind_export_decl(state: &mut ParseState, decl: &Decl) {
    match decl {
        Decl::Class(class) => {
            state.push_export(class_export(&class.ident.sym, &class.class, false));
        }
        Decl::Fn(func) if !method_body_refuses_not_impl(func.function.body.as_ref()) => {
            state.push_export(fn_export(&func.ident.sym, &func.function));
        }
        Decl::Fn(_) => {}
        Decl::Var(var) => {
            for d in &var.decls {
                if let Some(exp) = var_export(d, &state.locals) {
                    state.push_export(exp);
                }
            }
        }
        _ => {}
    }
}

fn collect_local_stmt(state: &mut ParseState, stmt: &Stmt) {
    let Stmt::Decl(decl) = stmt else {
        return;
    };
    match decl {
        Decl::Class(class) => {
            state.bind(
                &class.ident.sym,
                class_export(&class.ident.sym, &class.class, false),
            );
        }
        Decl::Fn(func) if !method_body_refuses_not_impl(func.function.body.as_ref()) => {
            state.bind(&func.ident.sym, fn_export(&func.ident.sym, &func.function));
        }
        Decl::Fn(_) => {}
        Decl::Var(var) => {
            for d in &var.decls {
                if let Some(exp) = var_export(d, &state.locals) {
                    let name = export_ident(&exp).to_string();
                    state.bind(&name, exp);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn export_name(n: &ModuleExportName) -> String {
    match n {
        ModuleExportName::Ident(i) => i.sym.to_string(),
        ModuleExportName::Str(s) => s.value.to_string_lossy().into_owned(),
    }
}

fn collect_script_stmt(stmt: &Stmt, exports: &mut Vec<CompatExport>) {
    let Stmt::Expr(expr_stmt) = stmt else {
        return;
    };
    let Expr::Assign(assign) = expr_stmt.expr.as_ref() else {
        return;
    };
    let Some(name) = globalthis_prop(&assign.left) else {
        return;
    };
    if let Some(exp) = expr_as_export(&name, &assign.right, &HashMap::new()) {
        exports.push(exp);
    }
}

fn globalthis_prop(left: &AssignTarget) -> Option<String> {
    let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = left else {
        return None;
    };
    let Expr::Ident(obj) = member.obj.as_ref() else {
        return None;
    };
    if obj.sym.as_ref() != "globalThis" {
        return None;
    }
    match &member.prop {
        MemberProp::Ident(id) => Some(id.sym.to_string()),
        _ => None,
    }
}

fn merge_reexport_placeholders(
    mut exports: Vec<CompatExport>,
    pending: Vec<PendingReexport>,
) -> Vec<CompatExport> {
    for re in pending {
        exports.push(CompatExport::Value {
            name: format!("__reexport__{}__{}__{}", re.exported, re.orig, re.from),
        });
    }
    exports
}

fn collect_private_supers(
    exports: &[CompatExport],
    locals: &HashMap<String, CompatExport>,
) -> Vec<CompatExport> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for exp in exports {
        let CompatExport::Class {
            super_name: Some(sup),
            ..
        } = exp
        else {
            continue;
        };
        if is_builtin_error_superclass(sup) || exports.iter().any(|e| export_ident(e) == sup) {
            continue;
        }
        if !seen.insert(sup.clone()) {
            continue;
        }
        if let Some(local) = locals.get(sup) {
            out.push(local.clone());
        } else {
            out.push(CompatExport::Class {
                name: sup.clone(),
                default: false,
                super_name: None,
                members: Vec::new(),
            });
        }
    }
    out
}

fn is_builtin_error_superclass(name: &str) -> bool {
    matches!(
        name,
        "AggregateError"
            | "Error"
            | "EvalError"
            | "RangeError"
            | "ReferenceError"
            | "SuppressedError"
            | "SyntaxError"
            | "TypeError"
            | "URIError"
    )
}
