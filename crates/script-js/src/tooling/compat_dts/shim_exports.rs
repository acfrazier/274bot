//! Export and member extraction: turn parsed JS expressions, classes and
//! object literals into [`CompatExport`]s and their [`Member`] tables.

use std::collections::HashMap;

use deno_ast::swc::ast::*;

use super::model::{method_body_refuses_not_impl, CompatExport, FnParam, Member, MemberKind};
use super::overlay::arrow_body_refuses_not_impl;

pub(super) fn var_export(
    decl: &VarDeclarator,
    locals: &HashMap<String, CompatExport>,
) -> Option<CompatExport> {
    let Pat::Ident(id) = &decl.name else {
        return None;
    };
    let name = id.id.sym.to_string();
    let init = decl.init.as_deref()?;
    expr_as_export(&name, init, locals)
}

pub(super) fn expr_as_export(
    name: &str,
    expr: &Expr,
    locals: &HashMap<String, CompatExport>,
) -> Option<CompatExport> {
    match expr {
        Expr::Paren(p) => expr_as_export(name, &p.expr, locals),
        Expr::Class(class) => Some(class_export(name, &class.class, false)),
        Expr::Fn(func) if !method_body_refuses_not_impl(func.function.body.as_ref()) => {
            Some(fn_export(name, &func.function))
        }
        Expr::Fn(_) => None,
        Expr::Arrow(arrow) => arrow_guarded_export(name, arrow),
        Expr::New(new_expr) => Some(new_dispatch_export(name, new_expr, locals)),
        Expr::Call(call) => Some(proxy_call_guarded_export(name, call, locals)),
        Expr::Object(obj) => Some(CompatExport::Object {
            name: name.to_string(),
            members: object_lit_members(obj, locals),
        }),
        Expr::Member(member) => Some(member_value_export(name, member)),
        _ => Some(CompatExport::Value {
            name: name.to_string(),
        }),
    }
}

fn new_dispatch_export(
    name: &str,
    new_expr: &NewExpr,
    locals: &HashMap<String, CompatExport>,
) -> CompatExport {
    if is_ident(&new_expr.callee, "Proxy") {
        return proxy_export(name, new_expr, locals);
    }
    new_ident_export(name, new_expr, locals)
}

fn proxy_call_guarded_export(
    name: &str,
    call: &CallExpr,
    locals: &HashMap<String, CompatExport>,
) -> CompatExport {
    if is_callee_ident(&call.callee, "proxy") {
        return proxy_call_export(name, call, locals);
    }
    CompatExport::Value {
        name: name.to_string(),
    }
}

fn arrow_guarded_export(name: &str, arrow: &ArrowExpr) -> Option<CompatExport> {
    if arrow_body_refuses_not_impl(arrow) {
        return None;
    }
    Some(arrow_expr_export(name, arrow))
}

fn arrow_expr_export(name: &str, arrow: &ArrowExpr) -> CompatExport {
    CompatExport::Function {
        name: name.to_string(),
        params: finish_params(pats_to_params(&arrow.params)),
        is_async: arrow.is_async,
        allows_non_promise: !arrow.is_async,
    }
}

fn proxy_call_export(
    name: &str,
    call: &CallExpr,
    locals: &HashMap<String, CompatExport>,
) -> CompatExport {
    let members = call
        .args
        .get(1)
        .and_then(|a| object_members(&a.expr, locals))
        .unwrap_or_default();
    members_export(name, members)
}

fn members_export(name: &str, members: Vec<Member>) -> CompatExport {
    if members.is_empty() {
        CompatExport::Value {
            name: name.to_string(),
        }
    } else {
        CompatExport::Object {
            name: name.to_string(),
            members,
        }
    }
}

fn member_value_export(name: &str, member: &MemberExpr) -> CompatExport {
    // `export const LoopingBot = globalThis.LoopingBot`
    if let (Expr::Ident(obj), MemberProp::Ident(prop)) = (member.obj.as_ref(), &member.prop) {
        if obj.sym.as_ref() == "globalThis" {
            return CompatExport::Value {
                name: format!("__alias__{name}__{}", prop.sym),
            };
        }
    }
    CompatExport::Value {
        name: name.to_string(),
    }
}

fn proxy_export(
    name: &str,
    new_expr: &NewExpr,
    locals: &HashMap<String, CompatExport>,
) -> CompatExport {
    let members = new_expr
        .args
        .as_ref()
        .and_then(|a| a.first())
        .and_then(|a| object_members(&a.expr, locals))
        .unwrap_or_default();
    members_export(name, members)
}

fn new_ident_export(
    name: &str,
    new_expr: &NewExpr,
    locals: &HashMap<String, CompatExport>,
) -> CompatExport {
    if let Expr::Ident(id) = new_expr.callee.as_ref() {
        if let Some(CompatExport::Class { members, .. }) = locals.get(id.sym.as_ref()) {
            let instance = members
                .iter()
                .filter(|m| !m.is_static && m.kind != MemberKind::Constructor)
                .cloned()
                .collect::<Vec<_>>();
            if !instance.is_empty() {
                return CompatExport::Object {
                    name: name.to_string(),
                    members: instance,
                };
            }
        }
    }
    CompatExport::Value {
        name: name.to_string(),
    }
}

pub(super) fn is_ident(expr: &Expr, want: &str) -> bool {
    matches!(expr, Expr::Ident(id) if id.sym.as_ref() == want)
}

pub(super) fn is_callee_ident(callee: &Callee, want: &str) -> bool {
    matches!(callee, Callee::Expr(expr) if is_ident(expr, want))
}

pub(super) fn class_export(name: &str, class: &Class, default: bool) -> CompatExport {
    let super_name = class.super_class.as_ref().and_then(|e| match e.as_ref() {
        Expr::Ident(id) => Some(id.sym.to_string()),
        Expr::Member(m) => match (m.obj.as_ref(), &m.prop) {
            (Expr::Ident(obj), MemberProp::Ident(prop)) if obj.sym.as_ref() == "globalThis" => {
                Some(prop.sym.to_string())
            }
            _ => None,
        },
        _ => None,
    });
    CompatExport::Class {
        name: name.to_string(),
        default,
        super_name,
        members: class_members(class),
    }
}

pub(super) fn fn_export(name: &str, func: &Function) -> CompatExport {
    CompatExport::Function {
        name: name.to_string(),
        params: finish_params(func.params.iter().map(|p| pat_to_param(&p.pat)).collect()),
        is_async: func.is_async,
        allows_non_promise: !func.is_async,
    }
}

pub(super) fn finish_params(mut params: Vec<FnParam>) -> Vec<FnParam> {
    let mut seen_optional = false;
    for p in &mut params {
        if p.rest {
            continue;
        }
        if p.optional {
            seen_optional = true;
        } else if seen_optional {
            p.optional = true;
        }
    }
    params
}

fn class_members(class: &Class) -> Vec<Member> {
    let mut out = Vec::new();
    for member in &class.body {
        match member {
            ClassMember::Constructor(ctor) => {
                out.push(constructor_member(ctor));
                for field in constructor_this_fields(ctor) {
                    if !out.iter().any(|m| m.name == field.name) {
                        out.push(field);
                    }
                }
            }
            ClassMember::Method(method) => {
                if let Some(member) = method_member(method) {
                    out.push(member);
                }
            }
            ClassMember::ClassProp(prop) => {
                if let Some(member) = class_prop_member(prop) {
                    out.push(member);
                }
            }
            _ => {}
        }
    }
    out
}

fn constructor_member(ctor: &Constructor) -> Member {
    let params = finish_params(
        ctor.params
            .iter()
            .filter_map(|p| match p {
                ParamOrTsParamProp::Param(param) => Some(pat_to_param(&param.pat)),
                ParamOrTsParamProp::TsParamProp(_) => None,
            })
            .collect(),
    );
    Member {
        name: "constructor".to_string(),
        kind: MemberKind::Constructor,
        params,
        is_async: false,
        allows_non_promise: true,
        is_static: false,
        is_abstract: false,
    }
}

fn method_member(method: &ClassMethod) -> Option<Member> {
    if method_body_refuses_not_impl(method.function.body.as_ref()) {
        return None;
    }
    let name = prop_name(&method.key)?;
    if name.starts_with('_') {
        return None;
    }
    let kind = match method.kind {
        MethodKind::Getter => MemberKind::Getter,
        MethodKind::Setter => MemberKind::Setter,
        MethodKind::Method => MemberKind::Method,
    };
    Some(Member {
        name,
        kind,
        params: finish_params(
            method
                .function
                .params
                .iter()
                .map(|p| pat_to_param(&p.pat))
                .collect(),
        ),
        is_async: method.function.is_async,
        allows_non_promise: !method.function.is_async,
        is_static: method.is_static,
        is_abstract: false,
    })
}

fn class_prop_member(prop: &ClassProp) -> Option<Member> {
    let name = prop_name(&prop.key)?;
    if name.starts_with('_') {
        return None;
    }
    Some(Member {
        name,
        kind: MemberKind::Field,
        params: Vec::new(),
        is_async: false,
        allows_non_promise: true,
        is_static: prop.is_static,
        is_abstract: false,
    })
}

fn constructor_this_fields(ctor: &Constructor) -> Vec<Member> {
    let Some(body) = &ctor.body else {
        return Vec::new();
    };
    let mut out: Vec<Member> = Vec::new();
    for stmt in &body.stmts {
        let Stmt::Expr(expr_stmt) = stmt else {
            continue;
        };
        let Expr::Assign(assign) = expr_stmt.expr.as_ref() else {
            continue;
        };
        let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left else {
            continue;
        };
        if !matches!(member.obj.as_ref(), Expr::This(_)) {
            continue;
        }
        let name = match &member.prop {
            MemberProp::Ident(id) => id.sym.to_string(),
            _ => continue,
        };
        if name.starts_with('_') || out.iter().any(|m| m.name == name) {
            continue;
        }
        out.push(Member {
            name,
            kind: MemberKind::Field,
            params: Vec::new(),
            is_async: false,
            allows_non_promise: true,
            is_static: false,
            is_abstract: false,
        });
    }
    out
}

fn object_members(expr: &Expr, locals: &HashMap<String, CompatExport>) -> Option<Vec<Member>> {
    match expr {
        Expr::Object(obj) => Some(object_lit_members(obj, locals)),
        Expr::Paren(p) => object_members(&p.expr, locals),
        _ => None,
    }
}

fn object_lit_members(obj: &ObjectLit, locals: &HashMap<String, CompatExport>) -> Vec<Member> {
    let mut out = Vec::new();
    for prop in &obj.props {
        let PropOrSpread::Prop(prop) = prop else {
            continue;
        };
        match prop.as_ref() {
            Prop::KeyValue(kv) => {
                if let Some(members) = object_kv_members(kv, locals) {
                    out.extend(members);
                }
            }
            _ => {
                if let Some(member) = prop_member(prop.as_ref(), locals) {
                    out.push(member);
                }
            }
        }
    }
    out
}

fn prop_member(prop: &Prop, locals: &HashMap<String, CompatExport>) -> Option<Member> {
    match prop {
        Prop::Method(m) => object_method_member(m),
        Prop::Getter(g) => object_getter_member(g),
        Prop::Setter(s) => object_setter_member(s),
        Prop::Shorthand(id) => Some(shorthand_member(id, locals)),
        _ => None,
    }
}

fn shorthand_member(id: &Ident, locals: &HashMap<String, CompatExport>) -> Member {
    let name = id.sym.to_string();
    member_from_local(&name, locals).unwrap_or_else(|| field_member(name))
}

fn object_method_member(m: &MethodProp) -> Option<Member> {
    if method_body_refuses_not_impl(m.function.body.as_ref()) {
        return None;
    }
    let name = prop_name(&m.key)?;
    Some(Member {
        name,
        kind: MemberKind::Method,
        params: finish_params(
            m.function
                .params
                .iter()
                .map(|p| pat_to_param(&p.pat))
                .collect(),
        ),
        is_async: m.function.is_async,
        allows_non_promise: !m.function.is_async,
        is_static: false,
        is_abstract: false,
    })
}

fn object_getter_member(g: &GetterProp) -> Option<Member> {
    if method_body_refuses_not_impl(g.body.as_ref()) {
        return None;
    }
    let name = prop_name(&g.key)?;
    Some(Member {
        name,
        kind: MemberKind::Getter,
        params: Vec::new(),
        is_async: false,
        allows_non_promise: true,
        is_static: false,
        is_abstract: false,
    })
}

fn object_setter_member(s: &SetterProp) -> Option<Member> {
    if method_body_refuses_not_impl(s.body.as_ref()) {
        return None;
    }
    let name = prop_name(&s.key)?;
    Some(Member {
        name,
        kind: MemberKind::Setter,
        params: vec![pat_to_param(&s.param)],
        is_async: false,
        allows_non_promise: true,
        is_static: false,
        is_abstract: false,
    })
}

fn object_kv_members(
    kv: &KeyValueProp,
    locals: &HashMap<String, CompatExport>,
) -> Option<Vec<Member>> {
    let name = prop_name(&kv.key)?;
    object_kv_member(name, kv.value.as_ref(), locals).map(|m| vec![m])
}

fn object_kv_member(
    name: String,
    value: &Expr,
    locals: &HashMap<String, CompatExport>,
) -> Option<Member> {
    match value {
        Expr::Fn(func) if method_body_refuses_not_impl(func.function.body.as_ref()) => None,
        Expr::Fn(func) => Some(Member {
            name,
            kind: MemberKind::Method,
            params: finish_params(
                func.function
                    .params
                    .iter()
                    .map(|p| pat_to_param(&p.pat))
                    .collect(),
            ),
            is_async: func.function.is_async,
            allows_non_promise: !func.function.is_async,
            is_static: false,
            is_abstract: false,
        }),
        Expr::Arrow(arrow) if arrow_body_refuses_not_impl(arrow) => None,
        Expr::Arrow(arrow) => Some(Member {
            name,
            kind: MemberKind::Method,
            params: finish_params(pats_to_params(&arrow.params)),
            is_async: arrow.is_async,
            allows_non_promise: !arrow.is_async,
            is_static: false,
            is_abstract: false,
        }),
        Expr::Ident(id) => {
            if let Some(member) = member_from_local(id.sym.as_ref(), locals) {
                Some(Member {
                    name,
                    kind: member.kind,
                    params: member.params,
                    is_async: member.is_async,
                    allows_non_promise: member.allows_non_promise,
                    is_static: false,
                    is_abstract: false,
                })
            } else {
                Some(field_member(name))
            }
        }
        _ => Some(field_member(name)),
    }
}

fn field_member(name: String) -> Member {
    Member {
        name,
        kind: MemberKind::Field,
        params: Vec::new(),
        is_async: false,
        allows_non_promise: true,
        is_static: false,
        is_abstract: false,
    }
}

fn member_from_local(name: &str, locals: &HashMap<String, CompatExport>) -> Option<Member> {
    match locals.get(name) {
        Some(CompatExport::Function {
            params,
            is_async,
            allows_non_promise,
            ..
        }) => Some(Member {
            name: name.to_string(),
            kind: MemberKind::Method,
            params: params.clone(),
            is_async: *is_async,
            allows_non_promise: *allows_non_promise,
            is_static: false,
            is_abstract: false,
        }),
        Some(CompatExport::Class { members, .. }) => {
            let ctor = members.iter().find(|m| m.kind == MemberKind::Constructor);
            Some(Member {
                name: name.to_string(),
                kind: MemberKind::Field,
                params: ctor.map(|c| c.params.clone()).unwrap_or_default(),
                is_async: false,
                allows_non_promise: true,
                is_static: false,
                is_abstract: false,
            })
        }
        Some(CompatExport::Object { .. } | CompatExport::Value { .. }) => Some(Member {
            name: name.to_string(),
            kind: MemberKind::Field,
            params: Vec::new(),
            is_async: false,
            allows_non_promise: true,
            is_static: false,
            is_abstract: false,
        }),
        None => None,
    }
}

pub(super) fn prop_name(name: &PropName) -> Option<String> {
    match name {
        PropName::Ident(id) => Some(id.sym.to_string()),
        PropName::Str(s) => Some(s.value.to_string_lossy().into_owned()),
        _ => None,
    }
}

fn pats_to_params(pats: &[Pat]) -> Vec<FnParam> {
    pats.iter().map(pat_to_param).collect()
}

pub(super) fn pat_to_param(pat: &Pat) -> FnParam {
    match pat {
        Pat::Ident(id) => FnParam {
            name: sanitize_ident(&id.id.sym),
            optional: id.id.optional,
            rest: false,
        },
        Pat::Assign(assign) => {
            let mut p = pat_to_param(&assign.left);
            p.optional = true;
            p
        }
        Pat::Rest(rest) => {
            let mut p = pat_to_param(&rest.arg);
            p.rest = true;
            p
        }
        Pat::Object(_) => FnParam {
            name: "opts".to_string(),
            optional: false,
            rest: false,
        },
        Pat::Array(_) => FnParam {
            name: "items".to_string(),
            optional: false,
            rest: false,
        },
        _ => FnParam {
            name: "arg".to_string(),
            optional: false,
            rest: false,
        },
    }
}

pub(super) fn sanitize_ident(raw: &str) -> String {
    if is_ts_ident(raw) {
        raw.to_string()
    } else {
        "arg".to_string()
    }
}

fn is_ts_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
