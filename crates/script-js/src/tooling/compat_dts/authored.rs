//! Authored compat declarations: load `compat-js/index.d.ts` plus sidecar
//! `.d.ts` files, split ambient modules, and collect their typed exports.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use deno_ast::swc::ast::*;
use deno_ast::{MediaType, ProgramRef};

use super::aliases::resolve_aliases;
use super::model::{
    export_ident, AuthoredModule, AuthoredSurface, CompatExport, FnParam, Member, MemberKind,
    ShimModule,
};
use super::shim_exports::{expr_as_export, finish_params, pat_to_param, prop_name, sanitize_ident};
use super::shim_parse::{export_name, parse_js};

pub fn authored_dts_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("compat-js")
}

pub fn load_authored_dts() -> Result<AuthoredSurface, String> {
    load_authored_dts_from(&authored_dts_dir())
}

pub fn load_authored_dts_from(dir: &Path) -> Result<AuthoredSurface, String> {
    let index = dir.join("index.d.ts");
    let src =
        std::fs::read_to_string(&index).map_err(|e| format!("read {}: {e}", index.display()))?;
    let preamble_end = src.find("declare module").ok_or_else(|| {
        format!(
            "no ambient module declaration in authored index {}",
            index.display()
        )
    })?;
    let preamble = src[..preamble_end].to_string();
    let mut modules = parse_authored_source(&src, false)?;
    load_sidecar_modules(dir, &mut modules)?;
    let mut aliases: Vec<ShimModule> = modules
        .iter()
        .map(|m| ShimModule {
            specifier: m.specifier.clone(),
            exports: m.exports.clone(),
            privates: m.privates.clone(),
            default_export: m.default_export.clone(),
        })
        .collect();
    resolve_aliases(&mut aliases, &[]);
    for (module, resolved) in modules.iter_mut().zip(aliases) {
        module.exports = resolved.exports;
    }
    Ok(AuthoredSurface { modules, preamble })
}

fn load_sidecar_modules(dir: &Path, modules: &mut Vec<AuthoredModule>) -> Result<(), String> {
    let mut files = Vec::new();
    collect_dts_files(dir, &mut files)?;
    files.sort();
    for path in files {
        if path.file_name().is_some_and(|n| n == "index.d.ts") {
            continue;
        }
        let src =
            std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let rel = path
            .strip_prefix(dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let parsed = parse_authored_source(&src, true)?;
        if parsed
            .iter()
            .any(|m| m.specifier == "@rs2b0t/api" || m.specifier.starts_with('*'))
        {
            modules.extend(parsed);
            continue;
        }
        let spec = file_rel_to_specifier(&rel);
        let mut module = parse_dts_module(&spec, &src)?;
        module.body = src;
        module.extension_file = true;
        modules.push(module);
    }
    Ok(())
}

fn file_rel_to_specifier(rel: &str) -> String {
    let trimmed = rel.strip_prefix("./").unwrap_or(rel);
    let stem = trimmed.strip_suffix(".d.ts").unwrap_or(trimmed);
    format!("*{stem}.js")
}

fn collect_dts_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
    for ent in entries {
        let ent = ent.map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
        let path = ent.path();
        if path.is_dir() && path.file_name().is_some_and(|n| n != "node_modules") {
            collect_dts_files(&path, out)?;
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".d.ts"))
        {
            out.push(path);
        }
    }
    Ok(())
}

fn parse_authored_source(src: &str, extension_file: bool) -> Result<Vec<AuthoredModule>, String> {
    let mut out = Vec::new();
    for (spec, body) in split_ambient_modules(src) {
        let mut module = parse_dts_module(&spec, &body)?;
        module.body = body.trim().to_string();
        if !module.body.is_empty() && !module.body.ends_with('\n') {
            module.body.push('\n');
        }
        module.extension_file = extension_file;
        out.push(module);
    }
    Ok(out)
}

fn split_ambient_modules(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let rest = &src[i..];
        let Some(rel) = rest.find("declare module ") else {
            break;
        };
        i += rel + "declare module ".len();
        i = skip_ws_bytes(src, i);
        let Some(&q) = src.as_bytes().get(i) else {
            break;
        };
        if q != b'\'' && q != b'"' {
            continue;
        }
        i += 1;
        let start = i;
        while i < src.len() && src.as_bytes()[i] != q {
            i += 1;
        }
        if i >= src.len() {
            break;
        }
        let name = src[start..i].to_string();
        i += 1;
        i = skip_ws_bytes(src, i);
        if src.as_bytes().get(i) != Some(&b'{') {
            continue;
        }
        let Some(end) = match_brace(src, i) else {
            break;
        };
        let body = src[i + 1..end].to_string();
        out.push((name, body));
        i = end + 1;
    }
    out
}

fn skip_ws_bytes(src: &str, mut i: usize) -> usize {
    while i < src.len() && src.as_bytes()[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn match_brace(src: &str, open: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(open) != Some(&b'{') {
        return None;
    }
    let mut scan = BraceScan {
        depth: 0,
        i: open,
        in_str: None,
        in_line: false,
        in_block: false,
    };
    while scan.i < bytes.len() {
        if let Some(closed) = scan.step(bytes) {
            return Some(closed);
        }
    }
    None
}

struct BraceScan {
    depth: i32,
    i: usize,
    in_str: Option<u8>,
    in_line: bool,
    in_block: bool,
}

impl BraceScan {
    fn step(&mut self, bytes: &[u8]) -> Option<usize> {
        if self.in_line {
            return self.step_line(bytes);
        }
        if self.in_block {
            return self.step_block(bytes);
        }
        if self.in_str.is_some() {
            return self.step_string(bytes);
        }
        self.step_plain(bytes)
    }

    fn step_line(&mut self, bytes: &[u8]) -> Option<usize> {
        if bytes[self.i] == b'\n' {
            self.in_line = false;
        }
        self.i += 1;
        None
    }

    fn step_block(&mut self, bytes: &[u8]) -> Option<usize> {
        if bytes[self.i] == b'*' && bytes.get(self.i + 1) == Some(&b'/') {
            self.in_block = false;
            self.i += 2;
            return None;
        }
        self.i += 1;
        None
    }

    fn step_string(&mut self, bytes: &[u8]) -> Option<usize> {
        let b = bytes[self.i];
        if b == b'\\' {
            self.i += 2;
            return None;
        }
        if Some(b) == self.in_str {
            self.in_str = None;
        }
        self.i += 1;
        None
    }

    fn step_plain(&mut self, bytes: &[u8]) -> Option<usize> {
        let b = bytes[self.i];
        if b == b'/' && bytes.get(self.i + 1) == Some(&b'/') {
            self.in_line = true;
            self.i += 2;
            return None;
        }
        if b == b'/' && bytes.get(self.i + 1) == Some(&b'*') {
            self.in_block = true;
            self.i += 2;
            return None;
        }
        if b == b'\'' || b == b'"' || b == b'`' {
            self.in_str = Some(b);
            self.i += 1;
            return None;
        }
        if b == b'{' {
            self.depth += 1;
            self.i += 1;
            return None;
        }
        if b == b'}' {
            self.depth -= 1;
            if self.depth == 0 {
                return Some(self.i);
            }
        }
        self.i += 1;
        None
    }
}

fn parse_dts_module(specifier: &str, body: &str) -> Result<AuthoredModule, String> {
    let dummy: String = specifier
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '/' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dummy = format!("/{dummy}.d.ts");
    let Some(parsed) = parse_js(&dummy, body, MediaType::Dts) else {
        return Err(format!("parse dts module {specifier}"));
    };
    let mut exports = Vec::new();
    let mut privates = Vec::new();
    let mut default_export = None;
    match parsed.program_ref() {
        ProgramRef::Module(module) => {
            for item in &module.body {
                collect_dts_item(item, &mut exports, &mut privates, &mut default_export);
            }
        }
        ProgramRef::Script(script) => {
            for stmt in &script.body {
                if let Stmt::Decl(decl) = stmt {
                    collect_dts_decl(decl, false, &mut exports, &mut privates);
                }
            }
        }
    }
    Ok(AuthoredModule {
        specifier: specifier.to_string(),
        body: body.to_string(),
        exports,
        privates,
        default_export,
        extension_file: false,
    })
}

fn collect_dts_item(
    item: &ModuleItem,
    exports: &mut Vec<CompatExport>,
    privates: &mut Vec<CompatExport>,
    default_export: &mut Option<String>,
) {
    match item {
        ModuleItem::ModuleDecl(decl) => {
            collect_dts_module_decl(decl, exports, privates, default_export)
        }
        ModuleItem::Stmt(Stmt::Decl(decl)) => collect_dts_decl(decl, false, exports, privates),
        _ => {}
    }
}

fn collect_dts_module_decl(
    decl: &ModuleDecl,
    exports: &mut Vec<CompatExport>,
    privates: &mut Vec<CompatExport>,
    default_export: &mut Option<String>,
) {
    match decl {
        ModuleDecl::ExportDecl(ExportDecl { decl, .. }) => {
            collect_dts_decl(decl, true, exports, privates);
        }
        ModuleDecl::ExportDefaultDecl(ExportDefaultDecl { decl, .. }) => {
            collect_dts_default_decl(decl, exports, default_export);
        }
        ModuleDecl::ExportDefaultExpr(expr) => {
            if let Expr::Ident(id) = expr.expr.as_ref() {
                *default_export = Some(id.sym.to_string());
            }
        }
        ModuleDecl::ExportNamed(named) if !named.type_only => {
            collect_dts_named_exports(named, exports);
        }
        _ => {}
    }
}

fn collect_dts_default_decl(
    decl: &DefaultDecl,
    exports: &mut Vec<CompatExport>,
    default_export: &mut Option<String>,
) {
    match decl {
        DefaultDecl::Class(class) => {
            let name = class
                .ident
                .as_ref()
                .map(|i| i.sym.to_string())
                .unwrap_or_else(|| "default".to_string());
            *default_export = Some(name.clone());
            exports.push(dts_class_export(&name, &class.class, true));
        }
        DefaultDecl::Fn(func) => {
            let name = func
                .ident
                .as_ref()
                .map(|i| i.sym.to_string())
                .unwrap_or_else(|| "default".to_string());
            *default_export = Some(name.clone());
            exports.push(dts_fn_export(&name, &func.function));
        }
        _ => {}
    }
}

fn collect_dts_named_exports(named: &NamedExport, exports: &mut Vec<CompatExport>) {
    for spec in &named.specifiers {
        let ExportSpecifier::Named(n) = spec else {
            continue;
        };
        if n.is_type_only {
            continue;
        }
        let exported = n
            .exported
            .as_ref()
            .map(export_name)
            .unwrap_or_else(|| export_name(&n.orig));
        if exports.iter().any(|e| export_ident(e) == exported) {
            continue;
        }
        let name = named.src.as_ref().map_or_else(
            || exported.clone(),
            |src| {
                format!(
                    "__reexport__{exported}__{}__{}",
                    export_name(&n.orig),
                    src.value.to_string_lossy()
                )
            },
        );
        exports.push(CompatExport::Value { name });
    }
}

fn collect_dts_decl(
    decl: &Decl,
    exported: bool,
    exports: &mut Vec<CompatExport>,
    privates: &mut Vec<CompatExport>,
) {
    match decl {
        Decl::Class(class) => {
            let exp = dts_class_export(&class.ident.sym, &class.class, false);
            if exported {
                exports.push(exp);
            } else {
                privates.push(exp);
            }
        }
        Decl::Fn(func) => {
            if exported {
                exports.push(dts_fn_export(&func.ident.sym, &func.function));
            }
        }
        Decl::Var(var) => {
            if !exported {
                return;
            }
            for d in &var.decls {
                if let Some(exp) = dts_var_export(d) {
                    exports.push(exp);
                }
            }
        }
        Decl::TsInterface(_) | Decl::TsTypeAlias(_) | Decl::TsEnum(_) | Decl::TsModule(_) => {}
        _ => {}
    }
}

fn dts_fn_export(name: &str, func: &Function) -> CompatExport {
    let return_type = func.return_type.as_deref();
    CompatExport::Function {
        name: name.to_string(),
        params: finish_params(func.params.iter().map(|p| pat_to_param(&p.pat)).collect()),
        is_async: func.is_async || return_type.is_some_and(type_ann_is_promise),
        allows_non_promise: !func.is_async && return_type.is_none_or(type_ann_allows_non_promise),
    }
}

fn dts_class_export(name: &str, class: &Class, default: bool) -> CompatExport {
    let super_name = class.super_class.as_ref().and_then(|e| match e.as_ref() {
        Expr::Ident(id) => Some(id.sym.to_string()),
        _ => None,
    });
    CompatExport::Class {
        name: name.to_string(),
        default,
        super_name,
        members: dts_class_members(class),
    }
}

fn dts_class_members(class: &Class) -> Vec<Member> {
    let mut out = Vec::new();
    for member in &class.body {
        match member {
            ClassMember::Constructor(ctor) => {
                let params = finish_params(
                    ctor.params
                        .iter()
                        .filter_map(|p| match p {
                            ParamOrTsParamProp::Param(param) => Some(pat_to_param(&param.pat)),
                            ParamOrTsParamProp::TsParamProp(_) => None,
                        })
                        .collect(),
                );
                out.push(Member {
                    name: "constructor".to_string(),
                    kind: MemberKind::Constructor,
                    params,
                    is_async: false,
                    allows_non_promise: true,
                    is_static: false,
                    is_abstract: false,
                });
            }
            ClassMember::Method(method) => {
                let Some(name) = prop_name(&method.key) else {
                    continue;
                };
                let kind = match method.kind {
                    MethodKind::Getter => MemberKind::Getter,
                    MethodKind::Setter => MemberKind::Setter,
                    MethodKind::Method => MemberKind::Method,
                };
                let return_type = method.function.return_type.as_deref();
                let is_async =
                    method.function.is_async || return_type.is_some_and(type_ann_is_promise);
                let allows_non_promise = !method.function.is_async
                    && return_type.is_none_or(type_ann_allows_non_promise);
                out.push(Member {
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
                    is_async,
                    allows_non_promise,
                    is_static: method.is_static,
                    is_abstract: method.is_abstract,
                });
            }
            ClassMember::ClassProp(prop) => {
                let Some(name) = prop_name(&prop.key) else {
                    continue;
                };
                out.push(Member {
                    name,
                    kind: MemberKind::Field,
                    params: Vec::new(),
                    is_async: false,
                    allows_non_promise: true,
                    is_static: prop.is_static,
                    is_abstract: false,
                });
            }
            _ => {}
        }
    }
    out
}

fn dts_var_export(decl: &VarDeclarator) -> Option<CompatExport> {
    let Pat::Ident(id) = &decl.name else {
        return None;
    };
    let name = id.id.sym.to_string();
    if let Some(ann) = id.type_ann.as_deref() {
        if let Some(members) = dts_type_members(&ann.type_ann) {
            return Some(CompatExport::Object { name, members });
        }
        if let TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(fun)) =
            ann.type_ann.as_ref()
        {
            return Some(CompatExport::Function {
                name,
                params: finish_params(fun.params.iter().map(ts_fn_param).collect()),
                is_async: type_ann_is_promise(&fun.type_ann),
                allows_non_promise: type_ann_allows_non_promise(&fun.type_ann),
            });
        }
    }
    if let Some(init) = decl.init.as_deref() {
        return expr_as_export(&name, init, &HashMap::new());
    }
    Some(CompatExport::Value { name })
}

fn dts_type_members(ty: &TsType) -> Option<Vec<Member>> {
    match ty {
        TsType::TsTypeLit(lit) => Some(dts_type_lit_members(&lit.members)),
        TsType::TsParenthesizedType(p) => dts_type_members(&p.type_ann),
        _ => None,
    }
}

fn dts_type_lit_members(elements: &[TsTypeElement]) -> Vec<Member> {
    let mut out = Vec::new();
    for el in elements {
        match el {
            TsTypeElement::TsMethodSignature(m) => {
                push_dts_method_signature(m, &mut out);
            }
            TsTypeElement::TsGetterSignature(g) => {
                push_dts_getter_signature(g, &mut out);
            }
            TsTypeElement::TsSetterSignature(s) => {
                push_dts_setter_signature(s, &mut out);
            }
            TsTypeElement::TsPropertySignature(p) => {
                push_dts_property_signature(p, &mut out);
            }
            TsTypeElement::TsConstructSignatureDecl(c) => {
                out.push(Member {
                    name: "constructor".to_string(),
                    kind: MemberKind::Constructor,
                    params: finish_params(c.params.iter().map(ts_fn_param).collect()),
                    is_async: false,
                    allows_non_promise: true,
                    is_static: false,
                    is_abstract: false,
                });
            }
            _ => {}
        }
    }
    out
}

fn push_dts_method_signature(m: &TsMethodSignature, out: &mut Vec<Member>) {
    let Some(name) = expr_key_name(&m.key) else {
        return;
    };
    let return_type = m.type_ann.as_deref();
    out.push(Member {
        name,
        kind: MemberKind::Method,
        params: finish_params(m.params.iter().map(ts_fn_param).collect()),
        is_async: return_type.is_some_and(type_ann_is_promise),
        allows_non_promise: return_type.is_none_or(type_ann_allows_non_promise),
        is_static: false,
        is_abstract: false,
    });
}

fn push_dts_getter_signature(g: &TsGetterSignature, out: &mut Vec<Member>) {
    let Some(name) = expr_key_name(&g.key) else {
        return;
    };
    out.push(Member {
        name,
        kind: MemberKind::Getter,
        params: Vec::new(),
        is_async: false,
        allows_non_promise: true,
        is_static: false,
        is_abstract: false,
    });
}

fn push_dts_setter_signature(s: &TsSetterSignature, out: &mut Vec<Member>) {
    let Some(name) = expr_key_name(&s.key) else {
        return;
    };
    out.push(Member {
        name,
        kind: MemberKind::Setter,
        params: vec![ts_fn_param(&s.param)],
        is_async: false,
        allows_non_promise: true,
        is_static: false,
        is_abstract: false,
    });
}

fn push_dts_property_signature(p: &TsPropertySignature, out: &mut Vec<Member>) {
    let Some(name) = expr_key_name(&p.key) else {
        return;
    };
    if let Some(ann) = p.type_ann.as_deref() {
        if let TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(f)) =
            ann.type_ann.as_ref()
        {
            out.push(Member {
                name,
                kind: MemberKind::Method,
                params: finish_params(f.params.iter().map(ts_fn_param).collect()),
                is_async: type_ann_is_promise(&f.type_ann),
                allows_non_promise: type_ann_allows_non_promise(&f.type_ann),
                is_static: false,
                is_abstract: false,
            });
            return;
        }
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

fn ts_fn_param(p: &TsFnParam) -> FnParam {
    match p {
        TsFnParam::Ident(id) => FnParam {
            name: sanitize_ident(&id.id.sym),
            optional: id.id.optional,
            rest: false,
        },
        TsFnParam::Rest(rest) => {
            let mut p = pat_to_param(&rest.arg);
            p.rest = true;
            p
        }
        TsFnParam::Object(_) => FnParam {
            name: "opts".to_string(),
            optional: false,
            rest: false,
        },
        TsFnParam::Array(_) => FnParam {
            name: "items".to_string(),
            optional: false,
            rest: false,
        },
    }
}

fn expr_key_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(id) => Some(id.sym.to_string()),
        Expr::Lit(Lit::Str(s)) => Some(s.value.to_string_lossy().into_owned()),
        _ => None,
    }
}

fn type_ann_is_promise(ann: &TsTypeAnn) -> bool {
    type_is_promise(&ann.type_ann)
}

fn type_ann_allows_non_promise(ann: &TsTypeAnn) -> bool {
    type_allows_non_promise(&ann.type_ann)
}

fn type_allows_non_promise(ty: &TsType) -> bool {
    match ty {
        TsType::TsTypeRef(r) => match &r.type_name {
            TsEntityName::Ident(id) => id.sym.as_ref() != "Promise",
            TsEntityName::TsQualifiedName(_) => true,
        },
        TsType::TsParenthesizedType(p) => type_allows_non_promise(&p.type_ann),
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsUnionType(u)) => {
            u.types.iter().any(|t| type_allows_non_promise(t))
        }
        _ => true,
    }
}

fn type_is_promise(ty: &TsType) -> bool {
    match ty {
        TsType::TsTypeRef(r) => match &r.type_name {
            TsEntityName::Ident(id) => id.sym.as_ref() == "Promise",
            TsEntityName::TsQualifiedName(_) => false,
        },
        TsType::TsParenthesizedType(p) => type_is_promise(&p.type_ann),
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsUnionType(u)) => {
            u.types.iter().any(|t| type_is_promise(t))
        }
        _ => false,
    }
}
