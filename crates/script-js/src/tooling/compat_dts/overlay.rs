//! Overlay and preserved-member policy: which declaration-only members an
//! overlay explicitly preserves, and the not-impl method-body detection
//! shared with the shim parse.

use std::collections::HashSet;
use std::sync::LazyLock;

use deno_ast::swc::ast::*;
use deno_ast::{MediaType, ProgramRef};

use super::model::method_body_refuses_not_impl;
use super::shim_exports::prop_name;
use super::shim_parse::parse_js;

/// Declaration-only members are allowed only where an overlay explicitly
/// preserves an upstream public class surface.
pub(super) fn compat_overlay_entries() -> &'static [serde_json::Value] {
    static ENTRIES: LazyLock<Vec<serde_json::Value>> = LazyLock::new(load_overlay_entries);
    ENTRIES.as_slice()
}

fn load_overlay_entries() -> Vec<serde_json::Value> {
    [
        include_str!("../../../compat-js/overlay.json"),
        include_str!("../../../compat-js/overlay-native.json"),
        include_str!("../../../compat-js/overlay-not-impl.json"),
        include_str!("../../../compat-js/overlay-scene.json"),
    ]
    .into_iter()
    .flat_map(parse_overlay_source)
    .collect()
}

fn parse_overlay_source(source: &str) -> Vec<serde_json::Value> {
    serde_json::from_str::<Vec<serde_json::Value>>(source).expect("parse compatibility overlay")
}

pub(super) fn preserved_overlay_members() -> &'static [(String, String)] {
    static MEMBERS: LazyLock<Vec<(String, String)>> =
        LazyLock::new(collect_preserved_overlay_members);
    MEMBERS.as_slice()
}

fn collect_preserved_overlay_members() -> Vec<(String, String)> {
    compat_overlay_entries()
        .iter()
        .filter(|entry| entry["preserveMembers"].as_bool() == Some(true))
        .map(preserved_overlay_member_pair)
        .collect()
}

fn preserved_overlay_member_pair(entry: &serde_json::Value) -> (String, String) {
    (
        format!("*{}", entry["module"].as_str().expect("overlay module")),
        entry["selector"]
            .as_str()
            .expect("overlay selector")
            .to_owned(),
    )
}

pub(super) fn preserved_overlay_has_not_impl_member(
    label: &str,
    owner: &str,
    member: &str,
) -> bool {
    let module = label.strip_prefix('*').unwrap_or(label);
    compat_overlay_entries()
        .iter()
        .any(|entry| entry_preserves_not_impl_member(entry, module, owner, member))
}

fn entry_preserves_not_impl_member(
    entry: &serde_json::Value,
    module: &str,
    owner: &str,
    member: &str,
) -> bool {
    entry["operation"] == "not-impl"
        && entry["module"].as_str() == Some(module)
        && entry["selector"]
            .as_str()
            .and_then(|selector| selector.strip_prefix(owner))
            .and_then(|suffix| suffix.strip_prefix('.'))
            == Some(member)
}

pub(super) fn arrow_body_refuses_not_impl(arrow: &ArrowExpr) -> bool {
    matches!(
        arrow.body.as_ref(),
        BlockStmtOrExpr::BlockStmt(body) if method_body_refuses_not_impl(Some(body))
    )
}

/// PaintFrame's declared class is a public view of the object returned from
/// `Paint.begin`; retain only methods that exist on its runtime frame object.
pub(super) fn paint_frame_runtime_members() -> &'static HashSet<String> {
    static MEMBERS: LazyLock<HashSet<String>> = LazyLock::new(paint_frame_runtime_member_set);
    &MEMBERS
}

fn paint_frame_runtime_member_set() -> HashSet<String> {
    let Some(parsed) = parse_js(
        "/paint/Paint.js",
        include_str!("../../shim/paint.js"),
        MediaType::JavaScript,
    ) else {
        return HashSet::new();
    };
    let ProgramRef::Module(module) = parsed.program_ref() else {
        return HashSet::new();
    };
    for item in &module.body {
        let ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) = item else {
            continue;
        };
        let Decl::Var(variables) = &export.decl else {
            continue;
        };
        for variable in &variables.decls {
            if let Some(names) = paint_export_variable_names(variable) {
                return names;
            }
        }
    }
    HashSet::new()
}

fn paint_export_variable_names(variable: &VarDeclarator) -> Option<HashSet<String>> {
    let Pat::Ident(name) = &variable.name else {
        return None;
    };
    if name.id.sym.as_ref() != "Paint" {
        return None;
    }
    let Some(Expr::Object(paint)) = variable.init.as_deref() else {
        return None;
    };
    paint_begin_frame_names(paint)
}

fn paint_begin_frame_names(paint: &ObjectLit) -> Option<HashSet<String>> {
    for property in &paint.props {
        let PropOrSpread::Prop(property) = property else {
            continue;
        };
        let Prop::Method(begin) = property.as_ref() else {
            continue;
        };
        if prop_name(&begin.key).as_deref() != Some("begin") {
            continue;
        }
        let Some(body) = &begin.function.body else {
            continue;
        };
        for statement in &body.stmts {
            let Stmt::Decl(Decl::Var(locals)) = statement else {
                continue;
            };
            for local in &locals.decls {
                if let Some(names) = paint_frame_local_names(local) {
                    return Some(names);
                }
            }
        }
    }
    None
}

fn paint_frame_local_names(local: &VarDeclarator) -> Option<HashSet<String>> {
    let Pat::Ident(name) = &local.name else {
        return None;
    };
    if name.id.sym.as_ref() != "frame" {
        return None;
    }
    let Some(Expr::Object(frame)) = local.init.as_deref() else {
        return None;
    };
    Some(
        frame
            .props
            .iter()
            .filter_map(frame_property_method_name)
            .collect(),
    )
}

fn frame_property_method_name(property: &PropOrSpread) -> Option<String> {
    let PropOrSpread::Prop(property) = property else {
        return None;
    };
    let Prop::Method(method) = property.as_ref() else {
        return None;
    };
    if method_body_refuses_not_impl(method.function.body.as_ref()) {
        return None;
    }
    prop_name(&method.key)
}

pub(super) fn preserved_native_frame_member(label: &str, owner: &str, member: &str) -> bool {
    label == "*paint/Paint.js"
        && owner == "PaintFrame"
        && paint_frame_runtime_members().contains(member)
}

pub(super) fn preserved_native_inventory_member(label: &str, owner: &str, member: &str) -> bool {
    label == "*api/inventory/Inventory.js"
        && owner == "InvItem"
        && (member == "snap"
            || crate::shim::INV_ITEM_FIELDS
                .iter()
                .any(|(name, _)| *name == member))
}
