use std::collections::BTreeSet;
use std::path::Path;

use syn::visit::Visit;
use syn::{Attribute, Item, ItemUse, Meta};

use super::aliases::{AliasMap, Resolution};
use super::attrs::{
    foreign_item_attrs, impl_item_attrs, item_attrs, parse_meta_list, scope_after_attrs,
    trait_item_attrs,
};
use super::macros::read_macro_tokens;
use super::resolution::{is_at_or_under, is_proper_prefix, join_path, resolve_path};
use super::use_tree::flatten_use_tree;
use super::{Finding, FindingKind, PathKind, Scope, SourcePath};

/// Walks one attached file, recording resolved paths and scope findings.
pub(super) struct PathCollector<'a> {
    pub package_name: &'a str,
    pub relevant_roots: &'a [&'a str],
    pub denied_prefixes: &'a [&'a str],
    pub top_modules: &'a BTreeSet<String>,
    pub modules: &'a BTreeSet<Vec<String>>,
    pub aliases: &'a AliasMap,
    pub file: &'a Path,
    pub module_path: Vec<String>,
    pub scope: Scope,
    pub paths: &'a mut Vec<SourcePath>,
    pub findings: &'a mut Vec<Finding>,
}

impl PathCollector<'_> {
    fn resolution(&self) -> Resolution<'_> {
        Resolution {
            package_name: self.package_name,
            top_modules: self.top_modules,
            modules: self.modules,
            aliases: self.aliases,
        }
    }

    fn record_path(&mut self, raw: &[String], kind: PathKind, scope: Scope) {
        let paths = resolve_path(raw, &self.module_path, scope, self.resolution(), 0);
        if paths.is_empty() && matches!(kind, PathKind::Use | PathKind::Glob) {
            self.findings.push(Finding {
                kind: FindingKind::UnsupportedReexport,
                path: Some(join_path(raw)),
                scope,
                file: self.file.to_path_buf(),
                detail: "import target does not resolve to a known item or extern crate".to_owned(),
            });
        }
        for path in paths {
            let rendered = join_path(&path);
            self.paths.push(SourcePath {
                path: rendered.clone(),
                kind,
                scope,
                file: self.file.to_path_buf(),
            });
            if scope != Scope::Production {
                continue;
            }
            let denied = self
                .denied_prefixes
                .iter()
                .any(|prefix| is_at_or_under(&rendered, prefix));
            if denied {
                let finding_kind = match kind {
                    PathKind::Use => FindingKind::UsePath,
                    PathKind::Qualified => FindingKind::QualifiedPath,
                    PathKind::Attribute => FindingKind::AttributePath,
                    PathKind::MacroToken => FindingKind::MacroTokenPath,
                    PathKind::Glob => continue,
                };
                self.findings.push(Finding {
                    kind: finding_kind,
                    path: Some(rendered),
                    scope,
                    file: self.file.to_path_buf(),
                    detail: "production source names a denied path".to_owned(),
                });
            }
        }
    }

    fn record_glob(&mut self, raw: &[String], scope: Scope) {
        let paths = resolve_path(raw, &self.module_path, scope, self.resolution(), 0);
        if paths.is_empty() {
            self.findings.push(Finding {
                kind: FindingKind::UnsupportedReexportGlob,
                path: Some(format!("{}::*", join_path(raw))),
                scope,
                file: self.file.to_path_buf(),
                detail: "glob target does not resolve to a known item or extern crate".to_owned(),
            });
        }
        for path in paths {
            let rendered = join_path(&path);
            self.paths.push(SourcePath {
                path: rendered.clone(),
                kind: PathKind::Glob,
                scope,
                file: self.file.to_path_buf(),
            });
            if scope != Scope::Production {
                continue;
            }
            let kind = if self
                .denied_prefixes
                .iter()
                .any(|prefix| is_at_or_under(&rendered, prefix))
            {
                Some(FindingKind::DeniedGlob)
            } else if self
                .denied_prefixes
                .iter()
                .any(|prefix| is_proper_prefix(&rendered, prefix))
            {
                Some(FindingKind::AncestorGlob)
            } else {
                None
            };
            if let Some(kind) = kind {
                self.findings.push(Finding {
                    kind,
                    path: Some(format!("{rendered}::*")),
                    scope,
                    file: self.file.to_path_buf(),
                    detail: "glob can expose a denied path".to_owned(),
                });
            }
        }
    }

    fn record_use_item(&mut self, item: &ItemUse, scope: Scope) {
        let mut leaves = Vec::new();
        flatten_use_tree(&item.tree, &mut Vec::new(), &mut leaves);
        for leaf in leaves {
            if leaf.glob {
                self.record_glob(&leaf.path, scope);
            } else {
                self.record_path(&leaf.path, PathKind::Use, scope);
            }
        }
    }

    fn record_meta(&mut self, meta: &Meta, scope: Scope) {
        match meta {
            Meta::Path(path) => {
                let raw = path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>();
                self.record_path(&raw, PathKind::Attribute, scope);
            }
            Meta::NameValue(value) => {
                let raw = value
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>();
                self.record_path(&raw, PathKind::Attribute, scope);
                self.visit_expr(&value.value);
            }
            Meta::List(list) => {
                let raw = list
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>();
                self.record_path(&raw, PathKind::Attribute, scope);
                if let Some(items) = parse_meta_list(&list.tokens) {
                    for nested in &items {
                        self.record_meta(nested, scope);
                    }
                }
            }
        }
    }

    fn record_macro(&mut self, mac: &syn::Macro, scope: Scope) {
        let result = read_macro_tokens(
            &mac.tokens,
            &self.module_path,
            scope,
            self.resolution(),
            self.relevant_roots,
        );
        for path in result.paths {
            if path.glob {
                self.record_glob(&path.path, scope);
            } else {
                self.record_path(&path.path, PathKind::MacroToken, scope);
            }
        }
        for issue in result.issues {
            self.findings.push(Finding {
                kind: FindingKind::UnsupportedMacroForm,
                path: issue.path,
                scope,
                file: self.file.to_path_buf(),
                detail: issue.detail,
            });
        }
    }

    fn with_attrs(&mut self, attrs: &[Attribute], visit: impl FnOnce(&mut Self)) {
        let previous = self.scope;
        self.scope = scope_after_attrs(attrs, previous);
        visit(self);
        self.scope = previous;
    }
}

impl<'ast> Visit<'ast> for PathCollector<'_> {
    fn visit_file(&mut self, node: &'ast syn::File) {
        self.with_attrs(&node.attrs, |this| syn::visit::visit_file(this, node));
    }

    fn visit_item(&mut self, node: &'ast Item) {
        self.with_attrs(item_attrs(node), |this| syn::visit::visit_item(this, node));
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if node.content.is_some() {
            self.module_path.push(node.ident.to_string());
            syn::visit::visit_item_mod(self, node);
            self.module_path.pop();
        } else {
            syn::visit::visit_item_mod(self, node);
        }
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        self.with_attrs(impl_item_attrs(node), |this| {
            syn::visit::visit_impl_item(this, node)
        });
    }

    fn visit_trait_item(&mut self, node: &'ast syn::TraitItem) {
        self.with_attrs(trait_item_attrs(node), |this| {
            syn::visit::visit_trait_item(this, node)
        });
    }

    fn visit_foreign_item(&mut self, node: &'ast syn::ForeignItem) {
        self.with_attrs(foreign_item_attrs(node), |this| {
            syn::visit::visit_foreign_item(this, node)
        });
    }

    fn visit_field(&mut self, node: &'ast syn::Field) {
        self.with_attrs(&node.attrs, |this| syn::visit::visit_field(this, node));
    }

    fn visit_variant(&mut self, node: &'ast syn::Variant) {
        self.with_attrs(&node.attrs, |this| syn::visit::visit_variant(this, node));
    }

    fn visit_stmt(&mut self, node: &'ast syn::Stmt) {
        match node {
            syn::Stmt::Local(local) => {
                self.with_attrs(&local.attrs, |this| syn::visit::visit_stmt(this, node))
            }
            syn::Stmt::Macro(mac) => {
                self.with_attrs(&mac.attrs, |this| syn::visit::visit_stmt(this, node))
            }
            _ => syn::visit::visit_stmt(self, node),
        }
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        self.record_use_item(node, self.scope);
        syn::visit::visit_item_use(self, node);
    }

    fn visit_item_extern_crate(&mut self, node: &'ast syn::ItemExternCrate) {
        self.record_path(&[node.ident.to_string()], PathKind::Use, self.scope);
        syn::visit::visit_item_extern_crate(self, node);
    }

    fn visit_attribute(&mut self, node: &'ast Attribute) {
        if node.path().is_ident("cfg_attr") {
            self.findings.push(Finding {
                kind: FindingKind::UnsupportedCfgAttr,
                path: None,
                scope: self.scope,
                file: self.file.to_path_buf(),
                detail: "cfg_attr changes source scope in a form the scanner does not resolve"
                    .to_owned(),
            });
        }
        self.record_meta(&node.meta, self.scope);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        let raw = node
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>();
        self.record_path(&raw, PathKind::Qualified, self.scope);
        syn::visit::visit_path(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        self.record_macro(node, self.scope);
        syn::visit::visit_macro(self, node);
    }
}
