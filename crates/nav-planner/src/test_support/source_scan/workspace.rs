use std::path::Path;

use syn::visit::Visit;
use syn::ItemUse;

use super::macros::{is_double_colon, is_keyword};
use super::resolution::join_path;
use super::use_tree::flatten_use_tree;
use super::WorkspacePath;
/// Collects every path whose first segment names `crate_root` from one file.
pub(super) struct WorkspacePathCollector<'a> {
    pub(super) crate_root: &'a str,
    pub(super) file: &'a Path,
    pub(super) paths: &'a mut Vec<WorkspacePath>,
}

impl WorkspacePathCollector<'_> {
    fn matches_root(&self, segment: &str) -> bool {
        segment.strip_prefix("r#").unwrap_or(segment) == self.crate_root
    }

    fn record(&mut self, segments: &[String]) {
        self.paths.push(WorkspacePath {
            file: self.file.to_path_buf(),
            path: join_path(segments),
        });
    }
}

impl Visit<'_> for WorkspacePathCollector<'_> {
    fn visit_item_use(&mut self, node: &ItemUse) {
        let mut leaves = Vec::new();
        flatten_use_tree(&node.tree, &mut Vec::new(), &mut leaves);
        for mut leaf in leaves {
            if leaf
                .path
                .first()
                .is_some_and(|segment| self.matches_root(segment))
            {
                if leaf.glob {
                    leaf.path.push("*".to_owned());
                }
                self.record(&leaf.path);
            }
        }
        syn::visit::visit_item_use(self, node);
    }

    fn visit_item_extern_crate(&mut self, node: &syn::ItemExternCrate) {
        if self.matches_root(&node.ident.to_string()) {
            self.record(&[self.crate_root.to_owned()]);
        }
        syn::visit::visit_item_extern_crate(self, node);
    }

    fn visit_path(&mut self, node: &syn::Path) {
        let segments = node
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>();
        if segments.len() > 1 && self.matches_root(&segments[0]) {
            self.record(&segments);
        }
        syn::visit::visit_path(self, node);
    }

    fn visit_macro(&mut self, node: &syn::Macro) {
        collect_macro_workspace_paths(&node.tokens, self.crate_root, self.file, self.paths);
        syn::visit::visit_macro(self, node);
    }
}

/// Collects crate-root paths hidden inside macro token trees: bare `use`
/// and `extern crate` forms plus `crate_root::...` paths, recursing into
/// nested token groups.
fn collect_macro_workspace_paths(
    tokens: &proc_macro2::TokenStream,
    crate_root: &str,
    file: &Path,
    paths: &mut Vec<WorkspacePath>,
) {
    use proc_macro2::TokenTree;

    let trees = tokens.clone().into_iter().collect::<Vec<_>>();
    let mut index = 0;
    while index < trees.len() {
        scan_use_form(&trees, index, crate_root, file, paths);
        scan_extern_crate_form(&trees, index, crate_root, file, paths);
        scan_rooted_path(&trees, index, crate_root, file, paths);
        if let Some(TokenTree::Group(group)) = trees.get(index) {
            collect_macro_workspace_paths(&group.stream(), crate_root, file, paths);
        }
        index += 1;
    }
}

/// Records the bare `use crate_root;` form at `index`, if present.
fn scan_use_form(
    trees: &[proc_macro2::TokenTree],
    index: usize,
    crate_root: &str,
    file: &Path,
    paths: &mut Vec<WorkspacePath>,
) {
    if !is_keyword(trees, index, "use") {
        return;
    }
    if let Some(proc_macro2::TokenTree::Ident(root)) = trees.get(index + 1) {
        if root_matches(root, crate_root) && !is_double_colon(trees, index + 2) {
            record_crate_root(file, paths, crate_root);
        }
    }
}

/// Records the `extern crate crate_root;` form at `index`, if present.
fn scan_extern_crate_form(
    trees: &[proc_macro2::TokenTree],
    index: usize,
    crate_root: &str,
    file: &Path,
    paths: &mut Vec<WorkspacePath>,
) {
    if !(is_keyword(trees, index, "extern") && is_keyword(trees, index + 1, "crate")) {
        return;
    }
    if let Some(proc_macro2::TokenTree::Ident(root)) = trees.get(index + 2) {
        if root_matches(root, crate_root) {
            record_crate_root(file, paths, crate_root);
        }
    }
}

/// Records a `crate_root::segment::...` path starting at `index`, if present.
fn scan_rooted_path(
    trees: &[proc_macro2::TokenTree],
    index: usize,
    crate_root: &str,
    file: &Path,
    paths: &mut Vec<WorkspacePath>,
) {
    let Some(proc_macro2::TokenTree::Ident(root)) = trees.get(index) else {
        return;
    };
    if !root_matches(root, crate_root) || !is_double_colon(trees, index + 1) {
        return;
    }
    let mut segments = vec![crate_root.to_owned()];
    let mut next = index + 3;
    while let Some(proc_macro2::TokenTree::Ident(segment)) = trees.get(next) {
        segments.push(segment.to_string());
        next += 1;
        if is_double_colon(trees, next) {
            next += 2;
        } else {
            break;
        }
    }
    paths.push(WorkspacePath {
        file: file.to_path_buf(),
        path: join_path(&segments),
    });
}

fn root_matches(ident: &proc_macro2::Ident, crate_root: &str) -> bool {
    let name = ident.to_string();
    name.strip_prefix("r#").unwrap_or(&name) == crate_root
}

fn record_crate_root(file: &Path, paths: &mut Vec<WorkspacePath>, crate_root: &str) {
    paths.push(WorkspacePath {
        file: file.to_path_buf(),
        path: crate_root.to_owned(),
    });
}
