//! Surface and export data model shared by every compat-dts domain module.

use deno_ast::swc::ast::*;
use std::path::PathBuf;
#[derive(Debug, Clone)]
pub struct CompatSurface {
    pub modules: Vec<ShimModule>,
    pub prelude: Vec<CompatExport>,
}

#[derive(Debug, Clone)]
pub struct ShimModule {
    pub specifier: String,
    pub exports: Vec<CompatExport>,
    /// `export default Name` when the default is an already-exported binding
    /// (`export default Navigator`), not `export default class`.
    pub default_export: Option<String>,
    /// Unexported local classes that exported classes `extends` (e.g. HuntTask).
    pub privates: Vec<CompatExport>,
}

#[derive(Debug, Clone)]
pub enum CompatExport {
    Class {
        name: String,
        default: bool,
        super_name: Option<String>,
        members: Vec<Member>,
    },
    Object {
        name: String,
        members: Vec<Member>,
    },
    Function {
        name: String,
        params: Vec<FnParam>,
        is_async: bool,
        /// True when the contract accepts a non-Promise result.
        allows_non_promise: bool,
    },
    Value {
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberKind {
    Method,
    Getter,
    Setter,
    Field,
    Constructor,
}

#[derive(Debug, Clone)]
pub struct Member {
    pub name: String,
    pub kind: MemberKind,
    pub params: Vec<FnParam>,
    pub is_async: bool,
    /// True when the contract accepts a non-Promise result.
    pub allows_non_promise: bool,
    pub is_static: bool,
    /// True when an authored abstract method has no runtime implementation.
    pub is_abstract: bool,
}

#[derive(Debug, Clone)]
pub struct FnParam {
    pub name: String,
    pub optional: bool,
    pub rest: bool,
}

/// Authored compat declarations: types live here; the shim walk gates names.
#[derive(Debug, Clone)]
pub struct AuthoredSurface {
    pub modules: Vec<AuthoredModule>,
    /// Shared generated-file header from the authored index.
    pub preamble: String,
}

#[derive(Debug, Clone)]
pub struct AuthoredModule {
    pub specifier: String,
    pub body: String,
    pub exports: Vec<CompatExport>,
    pub privates: Vec<CompatExport>,
    pub default_export: Option<String>,
    /// True when the module came from a sidecar `.d.ts` file, not `index.d.ts`.
    pub extension_file: bool,
}

/// `crates/script-js/compat-js/index.d.ts`
pub fn compat_dts_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("compat-js/index.d.ts")
}

pub(super) fn module_suffix(specifier: &str) -> Option<&str> {
    specifier.strip_prefix("/rs2b0t/bot/")
}
/// Every member name an export contributes to the declared surface.
pub fn member_names(exp: &CompatExport) -> Vec<&str> {
    match exp {
        CompatExport::Class { members, .. } | CompatExport::Object { members, .. } => {
            members.iter().map(|m| m.name.as_str()).collect()
        }
        CompatExport::Function { name, .. } | CompatExport::Value { name } => vec![name.as_str()],
    }
}

/// Find a named export on the collected surface (any module or prelude).
pub fn find_export<'a>(surface: &'a CompatSurface, name: &str) -> Option<&'a CompatExport> {
    surface
        .modules
        .iter()
        .flat_map(|m| m.exports.iter())
        .chain(surface.prelude.iter())
        .find(|e| export_ident(e) == name)
}
pub(super) fn export_ident(exp: &CompatExport) -> &str {
    match exp {
        CompatExport::Class { name, .. }
        | CompatExport::Object { name, .. }
        | CompatExport::Function { name, .. }
        | CompatExport::Value { name } => name,
    }
}

/// Declaration-only members are allowed only where an overlay explicitly
/// preserves an upstream public class surface.
pub(super) fn method_body_refuses_not_impl(body: Option<&BlockStmt>) -> bool {
    let Some(body) = body else {
        return false;
    };
    if body.stmts.len() != 1 {
        return false;
    }
    let Stmt::Throw(throw) = &body.stmts[0] else {
        return false;
    };
    let Expr::Call(call) = throw.arg.as_ref() else {
        return false;
    };
    matches!(
        &call.callee,
        Callee::Expr(callee)
            if matches!(callee.as_ref(), Expr::Ident(id) if id.sym.as_ref() == "notImpl")
    )
}
