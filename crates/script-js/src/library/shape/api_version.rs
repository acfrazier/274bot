//! The optional `apiVersion` export of a compat script.

use super::VersionDiag;
use deno_ast::swc::ast::{
    Decl, Expr, Lit, ModuleDecl, ModuleItem, Pat, VarDeclKind, VarDeclarator,
};
use deno_ast::ProgramRef;

/// Parse a compat script's optional exported `const apiVersion = <numeric>`.
/// Only an admitted compat shape reaches this check; native routing never
/// reads a standalone `apiVersion`.
///
/// Comments and string literals are ignored. Numeric literal `1.0` equals `1`.
pub(crate) fn compat_declared_api_version(source: &str) -> Result<Option<u32>, VersionDiag> {
    parse_declared_api_version_ast(source)
}

fn parse_declared_api_version_ast(source: &str) -> Result<Option<u32>, VersionDiag> {
    let (source, _) = crate::library::ast::strip_bom(source);

    let specifier = deno_ast::ModuleSpecifier::parse("file:///bot.ts")
        .map_err(|_| VersionDiag::Malformed("specifier"))?;
    let parsed = match deno_ast::parse_module(deno_ast::ParseParams {
        specifier,
        text: source.to_string().into(),
        media_type: deno_ast::MediaType::TypeScript,
        capture_tokens: false,
        scope_analysis: false,
        maybe_syntax: None,
    }) {
        Ok(parsed) => parsed,
        Err(_) => return Ok(None),
    };

    let ProgramRef::Module(module) = parsed.program_ref() else {
        return Ok(None);
    };
    let mut found: Option<Result<u32, VersionDiag>> = None;
    for item in &module.body {
        let ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) = item else {
            continue;
        };
        for outcome in export_decl_outcomes(&export.decl) {
            if found.is_some() {
                return Err(VersionDiag::Malformed("multiple apiVersion exports"));
            }
            found = Some(outcome);
        }
    }

    match found {
        None => Ok(None),
        Some(Ok(n @ 1 | n @ 2)) => Ok(Some(n)),
        Some(Ok(other)) => Err(VersionDiag::Unsupported(other)),
        Some(Err(d)) => Err(d),
    }
}

/// Every `apiVersion` binding a single exported declaration introduces.
fn export_decl_outcomes(decl: &Decl) -> Vec<Result<u32, VersionDiag>> {
    match decl {
        Decl::Var(var) => var
            .decls
            .iter()
            .filter_map(|declarator| declarator_outcome(var.kind, declarator))
            .collect(),
        Decl::Fn(fun) if fun.ident.sym.as_str() == "apiVersion" => {
            vec![Err(not_export_const())]
        }
        Decl::Class(class) if class.ident.sym.as_str() == "apiVersion" => {
            vec![Err(not_export_const())]
        }
        _ => Vec::new(),
    }
}

fn declarator_outcome(
    kind: VarDeclKind,
    declarator: &VarDeclarator,
) -> Option<Result<u32, VersionDiag>> {
    let Pat::Ident(ident) = &declarator.name else {
        return None;
    };
    if ident.id.sym.as_str() != "apiVersion" {
        return None;
    }
    if kind != VarDeclKind::Const {
        return Some(Err(not_export_const()));
    }
    let Some(init) = declarator.init.as_deref() else {
        return Some(Err(VersionDiag::Malformed("apiVersion has no initializer")));
    };
    Some(numeric_literal_version(init))
}

fn not_export_const() -> VersionDiag {
    VersionDiag::Malformed("apiVersion must be export const")
}

fn numeric_literal_version(expr: &Expr) -> Result<u32, VersionDiag> {
    let inner = unwrap_ts_assertion(expr);
    match inner {
        Expr::Lit(Lit::Num(n)) => {
            if !n.value.is_finite() || n.value < 0.0 || n.value.fract() != 0.0 {
                return Err(VersionDiag::Malformed(
                    "apiVersion must be an integer numeric literal",
                ));
            }
            if n.value > u32::MAX as f64 {
                return Err(VersionDiag::Malformed("apiVersion out of range"));
            }
            Ok(n.value as u32)
        }
        Expr::Lit(Lit::Str(_)) => Err(VersionDiag::Malformed("apiVersion must not be a string")),
        Expr::Lit(Lit::Bool(_)) => Err(VersionDiag::Malformed("apiVersion must not be a boolean")),
        _ => Err(VersionDiag::Malformed(
            "apiVersion must be a numeric literal",
        )),
    }
}

fn unwrap_ts_assertion(expr: &Expr) -> &Expr {
    match expr {
        Expr::TsAs(n) => unwrap_ts_assertion(&n.expr),
        Expr::TsTypeAssertion(n) => unwrap_ts_assertion(&n.expr),
        Expr::TsConstAssertion(n) => unwrap_ts_assertion(&n.expr),
        Expr::TsSatisfies(n) => unwrap_ts_assertion(&n.expr),
        other => other,
    }
}
