use syn::ItemUse;

use super::aliases::{AliasMap, Resolution};
use super::resolution::{join_path, resolve_path};
use super::use_tree::{flatten_use_tree, UseLeaf};
use super::Scope;

/// One path occurrence recovered from macro tokens.
#[derive(Clone)]
pub(super) struct MacroPath {
    pub path: Vec<String>,
    pub glob: bool,
}

/// One unsupported macro form the scanner could not resolve.
pub(super) struct MacroIssue {
    pub path: Option<String>,
    pub detail: String,
}

/// The paths and unsupported forms recovered from one macro invocation.
#[derive(Default)]
pub(super) struct MacroRead {
    pub paths: Vec<MacroPath>,
    pub issues: Vec<MacroIssue>,
}

/// Context shared by the macro-token scan of one invocation.
struct MacroScan<'a> {
    module_path: &'a [String],
    scope: Scope,
    resolution: Resolution<'a>,
    relevant_roots: &'a [&'a str],
    stack: Vec<proc_macro2::TokenStream>,
    result: MacroRead,
}

/// Walks macro token trees, collecting resolvable paths and unsupported
/// forms; nested token groups are pushed back onto the scan stack.
pub(super) fn read_macro_tokens(
    tokens: &proc_macro2::TokenStream,
    module_path: &[String],
    scope: Scope,
    resolution: Resolution<'_>,
    relevant_roots: &[&str],
) -> MacroRead {
    let mut scan = MacroScan {
        module_path,
        scope,
        resolution,
        relevant_roots,
        stack: vec![tokens.clone()],
        result: MacroRead::default(),
    };
    while let Some(stream) = scan.stack.pop() {
        let trees: Vec<_> = stream.into_iter().collect();
        scan.scan_trees(&trees);
    }
    scan.result
}

impl MacroScan<'_> {
    /// Scans one token slice, stopping at the first token it cannot resolve
    /// in place; the caller's loop supplies the remaining tokens.
    fn scan_trees(&mut self, trees: &[proc_macro2::TokenTree]) {
        let mut i = 0;
        while i < trees.len() {
            self.scan_special_forms(trees, i);
            match trees.get(i) {
                Some(proc_macro2::TokenTree::Ident(_)) => {
                    i = self.scan_ident_path(trees, i);
                }
                _ => {
                    if let Some(proc_macro2::TokenTree::Group(group)) = trees.get(i) {
                        self.stack.push(group.stream());
                    }
                    i += 1;
                }
            }
        }
    }

    /// Reports `$crate`, `extern crate`, and crate-root `use ... as` forms.
    fn scan_special_forms(&mut self, trees: &[proc_macro2::TokenTree], i: usize) {
        if let Some(proc_macro2::TokenTree::Punct(punct)) = trees.get(i) {
            if punct.as_char() == '$' {
                self.report_dollar(trees, i);
                return;
            }
        }
        if is_keyword_pair(trees, i, "extern", "crate") {
            self.result.issues.push(MacroIssue {
                path: None,
                detail: "extern crate inside a macro is unsupported".to_owned(),
            });
        }
        if is_keyword(trees, i, "use") {
            self.report_use_alias(trees, i);
        }
    }

    fn report_dollar(&mut self, trees: &[proc_macro2::TokenTree], i: usize) {
        if matches!(trees.get(i + 1), Some(proc_macro2::TokenTree::Ident(ident)) if ident == "crate")
        {
            self.result.issues.push(MacroIssue {
                path: Some("$crate".to_owned()),
                detail: "$crate cannot be resolved by the source scanner".to_owned(),
            });
        } else if matches!(trees.get(i + 1), Some(proc_macro2::TokenTree::Ident(_)))
            && is_double_colon(trees, i + 2)
        {
            self.result.issues.push(MacroIssue {
                path: None,
                detail: "macro fragment is adjacent to `::`".to_owned(),
            });
        }
    }

    fn report_use_alias(&mut self, trees: &[proc_macro2::TokenTree], i: usize) {
        let (
            Some(proc_macro2::TokenTree::Ident(root)),
            Some(proc_macro2::TokenTree::Ident(as_word)),
        ) = (trees.get(i + 1), trees.get(i + 2))
        else {
            return;
        };
        let root_path = [root.to_string()];
        if as_word == "as" && self.root_is_relevant(&root_path) {
            self.result.issues.push(MacroIssue {
                path: Some(root.to_string()),
                detail: "crate-root alias inside a macro is unsupported".to_owned(),
            });
        }
    }

    /// Scans an identifier-led path, returning the index of the first token
    /// the path scan did not consume. Brace groups under a relevant crate
    /// root are parsed as `use` trees; other groups go back on the stack.
    fn scan_ident_path(&mut self, trees: &[proc_macro2::TokenTree], i: usize) -> usize {
        let mut raw = vec![trees[i].to_string()];
        let mut j = i + 1;
        loop {
            if !is_double_colon(trees, j) {
                break;
            }
            let next = j + 2;
            match trees.get(next) {
                Some(proc_macro2::TokenTree::Ident(ident)) => {
                    raw.push(ident.to_string());
                    j = next + 1;
                }
                Some(proc_macro2::TokenTree::Group(group))
                    if group.delimiter() == proc_macro2::Delimiter::Brace =>
                {
                    return self.scan_grouped_use(&raw, group, next);
                }
                Some(proc_macro2::TokenTree::Punct(punct)) if punct.as_char() == '$' => {
                    if self.root_is_relevant(&raw) {
                        self.result.issues.push(MacroIssue {
                            path: Some(join_path(&raw)),
                            detail: "macro fragment is adjacent to `::`".to_owned(),
                        });
                    }
                    j = next + 1;
                    break;
                }
                _ => break,
            }
        }
        if j > i + 1 && raw.len() > 1 {
            let resolved = resolve_path(&raw, self.module_path, self.scope, self.resolution, 0);
            self.result.paths.extend(
                resolved
                    .into_iter()
                    .map(|path| MacroPath { path, glob: false }),
            );
            j
        } else {
            if let Some(proc_macro2::TokenTree::Group(group)) = trees.get(i) {
                self.stack.push(group.stream());
            }
            i + 1
        }
    }

    /// Handles a brace group directly under a scanned path: relevant crate
    /// roots parse as `use` trees, everything else returns to the stack.
    fn scan_grouped_use(
        &mut self,
        raw: &[String],
        group: &proc_macro2::Group,
        next: usize,
    ) -> usize {
        if !self.root_is_relevant(raw) {
            self.stack.push(group.stream());
        } else if stream_has_dollar(&group.stream()) {
            self.result.issues.push(MacroIssue {
                path: Some(join_path(raw)),
                detail: "relevant crate root has an unresolved macro group".to_owned(),
            });
        } else {
            self.expand_grouped_use(raw, group);
        }
        next + 1
    }

    /// Parses a grouped `use` under a relevant crate root and records its
    /// resolved leaves, flagging crate-root alias renames.
    fn expand_grouped_use(&mut self, raw: &[String], group: &proc_macro2::Group) {
        match parse_grouped_use(raw, group) {
            Ok(item_use) => {
                let mut leaves = Vec::new();
                flatten_use_tree(&item_use.tree, &mut Vec::new(), &mut leaves);
                for leaf in leaves {
                    self.record_grouped_leaf(leaf);
                }
            }
            Err(error) => self.result.issues.push(MacroIssue {
                path: Some(join_path(raw)),
                detail: format!("grouped use cannot be resolved: {error}"),
            }),
        }
    }

    fn record_grouped_leaf(&mut self, leaf: UseLeaf) {
        let resolved = resolve_path(&leaf.path, self.module_path, self.scope, self.resolution, 0);
        for path in resolved {
            if leaf
                .local_name
                .as_ref()
                .is_some_and(|local| path.len() == 1 && local != &path[0])
            {
                self.result.issues.push(MacroIssue {
                    path: Some(join_path(&path)),
                    detail: "crate-root alias inside a macro is unsupported".to_owned(),
                });
            }
            self.result.paths.push(MacroPath {
                path,
                glob: leaf.glob,
            });
        }
    }

    /// True when the path's root names a relevant crate, directly or through
    /// an alias visible at the current scope.
    fn root_is_relevant(&self, raw: &[String]) -> bool {
        if raw
            .first()
            .is_some_and(|first| self.relevant_roots.contains(&first.as_str()))
        {
            return true;
        }
        let Some(first) = raw.first() else {
            return false;
        };
        alias_targets_root(
            self.resolution.aliases,
            self.module_path,
            first,
            self.scope,
            self.relevant_roots,
        ) || (self.scope == Scope::Test
            && alias_targets_root(
                self.resolution.aliases,
                self.module_path,
                first,
                Scope::Production,
                self.relevant_roots,
            ))
    }
}

/// True when `trees[index..]` starts with the two given keyword identifiers.
fn is_keyword_pair(
    trees: &[proc_macro2::TokenTree],
    index: usize,
    first: &str,
    second: &str,
) -> bool {
    is_keyword(trees, index, first) && is_keyword(trees, index + 1, second)
}

pub(super) fn is_keyword(trees: &[proc_macro2::TokenTree], index: usize, word: &str) -> bool {
    matches!(trees.get(index), Some(proc_macro2::TokenTree::Ident(ident)) if ident == word)
}

/// True when the alias target of `first` at `module_path` roots at a
/// relevant crate.
fn alias_targets_root(
    aliases: &AliasMap,
    module_path: &[String],
    first: &str,
    alias_scope: Scope,
    relevant_roots: &[&str],
) -> bool {
    let Some(targets) = aliases.get(&(module_path.to_vec(), first.to_owned(), alias_scope)) else {
        return false;
    };
    for target in targets {
        if target
            .first()
            .is_some_and(|root| relevant_roots.contains(&root.as_str()))
        {
            return true;
        }
    }
    false
}

pub(super) fn is_double_colon(trees: &[proc_macro2::TokenTree], index: usize) -> bool {
    use proc_macro2::TokenTree;
    matches!(trees.get(index), Some(TokenTree::Punct(first)) if first.as_char() == ':')
        && matches!(trees.get(index + 1), Some(TokenTree::Punct(second)) if second.as_char() == ':')
}

fn stream_has_dollar(tokens: &proc_macro2::TokenStream) -> bool {
    use proc_macro2::TokenTree;
    tokens.clone().into_iter().any(|tree| match tree {
        TokenTree::Punct(punct) => punct.as_char() == '$',
        TokenTree::Group(group) => stream_has_dollar(&group.stream()),
        _ => false,
    })
}

/// Parses a brace group that follows a `use path::` prefix as an item use.
fn parse_grouped_use(prefix: &[String], group: &proc_macro2::Group) -> syn::Result<ItemUse> {
    let source = format!("use {}::{{{}}};", join_path(prefix), group.stream());
    syn::parse_str(&source)
}
