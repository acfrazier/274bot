//! Promise-contract inference: walk shim sources to a fixpoint of async
//! facts, then stamp them onto exports and members.

use std::collections::HashMap;

use deno_ast::swc::ast::*;
use deno_ast::{MediaType, ParsedSource, ProgramRef};

use super::model::{export_ident, CompatExport, Member as SurfaceMember, MemberKind, ShimModule};
use super::shim_exports::{is_callee_ident, is_ident, prop_name};
use super::shim_parse::{parse_js, record_import, ParseState};
pub(super) fn infer_promises_in_source(module: &mut ShimModule, source: &str) {
    infer_promises_in_source_with_import_facts(module, source, &HashMap::new());
}

pub(super) fn infer_promises_in_source_with_import_facts(
    module: &mut ShimModule,
    source: &str,
    imported_facts: &HashMap<(String, String), bool>,
) {
    let Some(parsed) = parse_js(&module.specifier, source, MediaType::JavaScript) else {
        return;
    };
    let mut facts = HashMap::new();
    seed_module_facts(module, &mut facts);
    if !imported_facts.is_empty() {
        seed_imported_promise_facts(&parsed, &module.specifier, imported_facts, &mut facts);
    }
    for _ in 0..12 {
        if !walk_parsed(&parsed, &mut facts) {
            break;
        }
    }
    apply_promise_facts(module, &facts);
}

fn seed_module_facts(module: &ShimModule, facts: &mut HashMap<String, bool>) {
    for exp in module.exports.iter().chain(module.privates.iter()) {
        seed_export_facts(exp, facts);
    }
}

fn seed_export_facts(exp: &CompatExport, facts: &mut HashMap<String, bool>) {
    match exp {
        CompatExport::Function { name, is_async, .. } => {
            if *is_async {
                facts.insert(name.clone(), true);
            }
        }
        CompatExport::Object { name, members } | CompatExport::Class { name, members, .. } => {
            for m in members {
                if m.is_async && m.kind == MemberKind::Method {
                    facts.insert(format!("{name}.{}", m.name), true);
                }
            }
        }
        CompatExport::Value { .. } => {}
    }
}

fn apply_promise_facts(module: &mut ShimModule, facts: &HashMap<String, bool>) {
    for exp in module.exports.iter_mut().chain(module.privates.iter_mut()) {
        match exp {
            CompatExport::Function {
                name,
                is_async,
                allows_non_promise,
                ..
            } => {
                if facts.get(name).copied().unwrap_or(false) {
                    *is_async = true;
                    *allows_non_promise = false;
                }
            }
            CompatExport::Object { name, members } | CompatExport::Class { name, members, .. } => {
                for m in members {
                    if m.kind == MemberKind::Method
                        && facts
                            .get(&format!("{name}.{}", m.name))
                            .copied()
                            .unwrap_or(false)
                    {
                        m.is_async = true;
                        m.allows_non_promise = false;
                    }
                }
            }
            CompatExport::Value { .. } => {}
        }
    }
}

pub(super) fn infer_imported_promises(modules: &mut [ShimModule], sources: &[(&str, &str)]) {
    let imported_facts = seed_imported_facts(modules);
    if imported_facts.is_empty() {
        return;
    }
    let source_by_specifier: HashMap<&str, &str> = sources.iter().copied().collect();
    for module in modules {
        if let Some(source) = source_by_specifier.get(module.specifier.as_str()) {
            infer_promises_in_source_with_import_facts(module, source, &imported_facts);
        }
    }
}

fn seed_imported_facts(modules: &[ShimModule]) -> HashMap<(String, String), bool> {
    let mut imported_facts = HashMap::new();
    for module in modules {
        for export in &module.exports {
            seed_export_import_facts(module, export, &mut imported_facts);
        }
    }
    imported_facts
}

fn seed_export_import_facts(
    module: &ShimModule,
    export: &CompatExport,
    imported_facts: &mut HashMap<(String, String), bool>,
) {
    let symbol = export_ident(export).to_string();
    let mut names = vec![symbol.clone()];
    if module.default_export.as_deref() == Some(symbol.as_str()) && symbol != "default" {
        names.push("default".to_string());
    }
    match export {
        CompatExport::Function { is_async: true, .. } => {
            for name in names {
                imported_facts.insert((module.specifier.clone(), name), true);
            }
        }
        CompatExport::Object { members, .. } | CompatExport::Class { members, .. } => {
            for name in names {
                seed_async_member_facts(module, &name, members, imported_facts);
            }
        }
        _ => {}
    }
}

fn seed_async_member_facts(
    module: &ShimModule,
    name: &str,
    members: &[SurfaceMember],
    imported_facts: &mut HashMap<(String, String), bool>,
) {
    for member in members
        .iter()
        .filter(|member| member.kind == MemberKind::Method && member.is_async)
    {
        imported_facts.insert(
            (module.specifier.clone(), format!("{name}.{}", member.name)),
            true,
        );
    }
}

fn seed_imported_promise_facts(
    parsed: &ParsedSource,
    specifier: &str,
    imported_facts: &HashMap<(String, String), bool>,
    facts: &mut HashMap<String, bool>,
) {
    let ProgramRef::Module(source) = parsed.program_ref() else {
        return;
    };
    let mut state = ParseState::new(specifier);
    for item in &source.body {
        if let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item {
            record_import(&mut state, import);
        }
    }
    for (local, (imported, from)) in state.imports {
        if imported_facts
            .get(&(from.clone(), imported.clone()))
            .copied()
            .unwrap_or(false)
        {
            facts.insert(local.clone(), true);
        }
        let member_prefix = format!("{imported}.");
        for ((target_specifier, target_symbol), is_promise) in imported_facts {
            if *is_promise && target_specifier == &from {
                if let Some(member) = target_symbol.strip_prefix(&member_prefix) {
                    facts.insert(format!("{local}.{member}"), true);
                }
            }
        }
    }
}

fn walk_parsed(parsed: &ParsedSource, facts: &mut HashMap<String, bool>) -> bool {
    let mut changed = false;
    match parsed.program_ref() {
        ProgramRef::Module(module) => {
            for item in &module.body {
                changed |= walk_item(item, facts);
            }
        }
        ProgramRef::Script(script) => {
            for stmt in &script.body {
                changed |= walk_stmt(stmt, facts);
            }
        }
    }
    changed
}

fn walk_item(item: &ModuleItem, facts: &mut HashMap<String, bool>) -> bool {
    match item {
        ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(ExportDecl { decl, .. })) => {
            walk_decl(decl, facts)
        }
        ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(ExportDefaultDecl {
            decl, ..
        })) => match decl {
            DefaultDecl::Fn(func) => {
                let name = func
                    .ident
                    .as_ref()
                    .map(|i| i.sym.to_string())
                    .unwrap_or_else(|| "default".to_string());
                set_promise_fact(facts, name, function_returns_promise(&func.function, facts))
            }
            DefaultDecl::Class(class) => walk_class(
                class
                    .ident
                    .as_ref()
                    .map(|i| i.sym.as_ref())
                    .unwrap_or("default"),
                &class.class,
                facts,
            ),
            _ => false,
        },
        ModuleItem::Stmt(stmt) => walk_stmt(stmt, facts),
        _ => false,
    }
}

fn walk_stmt(stmt: &Stmt, facts: &mut HashMap<String, bool>) -> bool {
    match stmt {
        Stmt::Decl(decl) => walk_decl(decl, facts),
        _ => false,
    }
}

fn walk_decl(decl: &Decl, facts: &mut HashMap<String, bool>) -> bool {
    match decl {
        Decl::Fn(func) => set_promise_fact(
            facts,
            func.ident.sym.to_string(),
            function_returns_promise(&func.function, facts),
        ),
        Decl::Class(class) => walk_class(&class.ident.sym, &class.class, facts),
        Decl::Var(var) => {
            let mut changed = false;
            for d in &var.decls {
                changed |= walk_var_declarator(d, facts);
            }
            changed
        }
        _ => false,
    }
}

fn walk_class(name: &str, class: &Class, facts: &mut HashMap<String, bool>) -> bool {
    let mut changed = false;
    for member in &class.body {
        if let ClassMember::Method(method) = member {
            let Some(mname) = prop_name(&method.key) else {
                continue;
            };
            if method.kind != MethodKind::Method {
                continue;
            }
            changed |= set_promise_fact(
                facts,
                format!("{name}.{mname}"),
                function_returns_promise(&method.function, facts),
            );
        }
    }
    changed
}

fn walk_var_declarator(decl: &VarDeclarator, facts: &mut HashMap<String, bool>) -> bool {
    let Pat::Ident(id) = &decl.name else {
        return false;
    };
    let name = id.id.sym.to_string();
    let Some(init) = decl.init.as_deref() else {
        return false;
    };
    walk_binding_expr(&name, init, facts)
}

fn walk_binding_expr(name: &str, expr: &Expr, facts: &mut HashMap<String, bool>) -> bool {
    match expr {
        Expr::Paren(p) => walk_binding_expr(name, &p.expr, facts),
        Expr::Fn(func) => set_promise_fact(
            facts,
            name.to_string(),
            function_returns_promise(&func.function, facts),
        ),
        Expr::Arrow(arrow) => {
            set_promise_fact(facts, name.to_string(), arrow_returns_promise(arrow, facts))
        }
        Expr::Object(obj) => walk_object_lit(name, obj, facts),
        Expr::Call(call) if is_callee_ident(&call.callee, "proxy") => call
            .args
            .get(1)
            .map(|a| walk_binding_expr(name, &a.expr, facts))
            .unwrap_or(false),
        Expr::New(new_expr) if is_ident(&new_expr.callee, "Proxy") => new_expr
            .args
            .as_ref()
            .and_then(|a| a.first())
            .map(|a| walk_binding_expr(name, &a.expr, facts))
            .unwrap_or(false),
        _ => false,
    }
}

fn walk_object_lit(obj_name: &str, obj: &ObjectLit, facts: &mut HashMap<String, bool>) -> bool {
    let mut changed = false;
    for prop in &obj.props {
        let PropOrSpread::Prop(prop) = prop else {
            continue;
        };
        match prop.as_ref() {
            Prop::Method(m) => {
                let Some(name) = prop_name(&m.key) else {
                    continue;
                };
                changed |= set_promise_fact(
                    facts,
                    format!("{obj_name}.{name}"),
                    function_returns_promise(&m.function, facts),
                );
            }
            Prop::KeyValue(kv) => {
                let Some(name) = prop_name(&kv.key) else {
                    continue;
                };
                let key = format!("{obj_name}.{name}");
                match kv.value.as_ref() {
                    Expr::Fn(func) => {
                        changed |= set_promise_fact(
                            facts,
                            key,
                            function_returns_promise(&func.function, facts),
                        );
                    }
                    Expr::Arrow(arrow) => {
                        changed |=
                            set_promise_fact(facts, key, arrow_returns_promise(arrow, facts));
                    }
                    Expr::Ident(id) if facts.get(id.sym.as_ref()).copied().unwrap_or(false) => {
                        changed |= set_promise_fact(facts, key, true);
                    }
                    _ => {}
                }
            }
            Prop::Shorthand(id) if facts.get(id.sym.as_ref()).copied().unwrap_or(false) => {
                changed |= set_promise_fact(facts, format!("{obj_name}.{}", id.sym), true);
            }
            _ => {}
        }
    }
    changed
}

fn set_promise_fact(facts: &mut HashMap<String, bool>, key: String, val: bool) -> bool {
    if !val {
        return false;
    }
    match facts.get(&key) {
        Some(true) => false,
        _ => {
            facts.insert(key, true);
            true
        }
    }
}

fn function_returns_promise(func: &Function, facts: &HashMap<String, bool>) -> bool {
    if func.is_async {
        return true;
    }
    let Some(body) = &func.body else {
        return false;
    };
    block_returns_promise(&body.stmts, facts)
}

fn arrow_returns_promise(arrow: &ArrowExpr, facts: &HashMap<String, bool>) -> bool {
    if arrow.is_async {
        return true;
    }
    match arrow.body.as_ref() {
        BlockStmtOrExpr::Expr(expr) => expr_is_promise(expr, facts),
        BlockStmtOrExpr::BlockStmt(block) => block_returns_promise(&block.stmts, facts),
    }
}

fn block_returns_promise(stmts: &[Stmt], facts: &HashMap<String, bool>) -> bool {
    let mut returns = Vec::new();
    for stmt in stmts {
        collect_returns(stmt, &mut returns);
    }
    if returns.is_empty() {
        return false;
    }
    returns
        .iter()
        .all(|expr| optional_expr_is_promise(*expr, facts))
}

fn optional_expr_is_promise(expr: Option<&Expr>, facts: &HashMap<String, bool>) -> bool {
    match expr {
        Some(expr) => expr_is_promise(expr, facts),
        None => false,
    }
}

fn collect_returns<'a>(stmt: &'a Stmt, out: &mut Vec<Option<&'a Expr>>) {
    if let Some(body) = loop_body_stmt(stmt) {
        collect_returns(body, out);
        return;
    }
    match stmt {
        Stmt::Return(r) => out.push(r.arg.as_deref()),
        Stmt::Block(b) => collect_returns_block(&b.stmts, out),
        Stmt::If(i) => collect_returns_if(i, out),
        Stmt::Try(t) => collect_returns_try(t, out),
        Stmt::Switch(s) => collect_returns_switch(s, out),
        _ => {}
    }
}

fn loop_body_stmt(stmt: &Stmt) -> Option<&Stmt> {
    match stmt {
        Stmt::While(w) => Some(&w.body),
        Stmt::DoWhile(d) => Some(&d.body),
        Stmt::For(f) => Some(&f.body),
        Stmt::ForIn(f) => Some(&f.body),
        Stmt::ForOf(f) => Some(&f.body),
        Stmt::Labeled(l) => Some(&l.body),
        _ => None,
    }
}

fn collect_returns_block<'a>(stmts: &'a [Stmt], out: &mut Vec<Option<&'a Expr>>) {
    for s in stmts {
        collect_returns(s, out);
    }
}

fn collect_returns_if<'a>(i: &'a IfStmt, out: &mut Vec<Option<&'a Expr>>) {
    collect_returns(&i.cons, out);
    if let Some(alt) = &i.alt {
        collect_returns(alt, out);
    }
}

fn collect_returns_try<'a>(t: &'a TryStmt, out: &mut Vec<Option<&'a Expr>>) {
    collect_returns_block(&t.block.stmts, out);
    if let Some(h) = &t.handler {
        collect_returns_block(&h.body.stmts, out);
    }
    if let Some(f) = &t.finalizer {
        collect_returns_block(&f.stmts, out);
    }
}

fn collect_returns_switch<'a>(s: &'a SwitchStmt, out: &mut Vec<Option<&'a Expr>>) {
    for c in &s.cases {
        collect_returns_block(&c.cons, out);
    }
}

fn expr_is_promise(expr: &Expr, facts: &HashMap<String, bool>) -> bool {
    match expr {
        Expr::Paren(p) => expr_is_promise(&p.expr, facts),
        Expr::New(n) if is_ident(&n.callee, "Promise") => true,
        Expr::Call(c) => call_is_promise(c, facts),
        Expr::Cond(c) => expr_is_promise(&c.cons, facts) && expr_is_promise(&c.alt, facts),
        _ => false,
    }
}

fn call_is_promise(call: &CallExpr, facts: &HashMap<String, bool>) -> bool {
    match &call.callee {
        Callee::Expr(e) => match e.as_ref() {
            Expr::Ident(id) => facts.get(id.sym.as_ref()).copied().unwrap_or(false),
            Expr::Member(m) => member_call_is_promise(m, facts),
            _ => false,
        },
        _ => false,
    }
}

fn member_call_is_promise(m: &MemberExpr, facts: &HashMap<String, bool>) -> bool {
    let MemberProp::Ident(prop) = &m.prop else {
        return false;
    };
    let Expr::Ident(obj) = m.obj.as_ref() else {
        return false;
    };
    if obj.sym.as_ref() == "Promise" && matches!(prop.sym.as_ref(), "resolve" | "reject") {
        return true;
    }
    facts
        .get(&format!("{}.{}", obj.sym, prop.sym))
        .copied()
        .unwrap_or(false)
}
