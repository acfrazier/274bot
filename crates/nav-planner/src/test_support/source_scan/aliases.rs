use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use syn::{Item, ItemUse};

use super::attrs::{item_attrs, scope_after_attrs};
use super::resolution::resolve_path;
use super::use_tree::flatten_use_tree;
use super::Scope;

/// One name binding that path resolution may follow: a `use`, an
/// `extern crate`, or a declared item, recorded at its module path and scope.
#[derive(Clone)]
pub(super) struct AliasSpec {
    pub local_name: String,
    pub target: Vec<String>,
    pub module_path: Vec<String>,
    pub scope: Scope,
}

/// Resolved alias targets keyed by declaring module path, local name and scope.
pub(super) type AliasMap = HashMap<(Vec<String>, String, Scope), BTreeSet<Vec<String>>>;

/// The name-resolution context shared by every path resolve in one scan.
#[derive(Clone, Copy)]
pub(super) struct Resolution<'a> {
    pub package_name: &'a str,
    pub top_modules: &'a BTreeSet<String>,
    pub modules: &'a BTreeSet<Vec<String>>,
    pub aliases: &'a AliasMap,
}

/// The single-segment module names directly under the package root.
pub(super) fn top_level_modules(
    modules: &BTreeSet<Vec<String>>,
    package_name: &str,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for path in modules {
        if is_top_level_module(path, package_name) {
            names.insert(path[1].clone());
        }
    }
    names
}

fn is_top_level_module(path: &[String], package_name: &str) -> bool {
    path.len() == 2 && path.first().is_some_and(|root| root == package_name)
}

/// Collects the alias specs of one attached file, descending inline modules.
pub(super) fn collect_alias_specs(
    items: &[Item],
    module_path: &[String],
    inherited_scope: Scope,
    output: &mut Vec<AliasSpec>,
) {
    for item in items {
        let scope = scope_after_attrs(item_attrs(item), inherited_scope);
        match item {
            Item::Use(item_use) => collect_use_aliases(item_use, module_path, scope, output),
            Item::ExternCrate(item_extern) => {
                output.push(extern_crate_alias(item_extern, module_path, scope))
            }
            Item::Mod(module) => {
                if let Some((_, nested)) = &module.content {
                    let mut child = module_path.to_vec();
                    child.push(module.ident.to_string());
                    collect_alias_specs(nested, &child, scope, output);
                }
            }
            _ => {
                if let Some(name) = declared_item_name(item) {
                    output.push(declared_item_alias(name, module_path, scope));
                }
            }
        }
    }
}

fn collect_use_aliases(
    item_use: &ItemUse,
    module_path: &[String],
    scope: Scope,
    output: &mut Vec<AliasSpec>,
) {
    let mut leaves = Vec::new();
    flatten_use_tree(&item_use.tree, &mut Vec::new(), &mut leaves);
    for leaf in leaves.into_iter().filter(|leaf| !leaf.glob) {
        if let Some(local_name) = leaf.local_name {
            output.push(AliasSpec {
                local_name,
                target: leaf.path,
                module_path: module_path.to_vec(),
                scope,
            });
        }
    }
}

fn extern_crate_alias(
    item_extern: &syn::ItemExternCrate,
    module_path: &[String],
    scope: Scope,
) -> AliasSpec {
    AliasSpec {
        local_name: item_extern
            .rename
            .as_ref()
            .map(|(_, name)| name.to_string())
            .unwrap_or_else(|| item_extern.ident.to_string()),
        // The empty root marks an explicit extern-crate declaration.
        // It must not resolve back through its own local alias.
        target: if item_extern.ident == "self" {
            vec!["crate".to_owned()]
        } else {
            vec![String::new(), item_extern.ident.to_string()]
        },
        module_path: module_path.to_vec(),
        scope,
    }
}

fn declared_item_name(item: &Item) -> Option<&syn::Ident> {
    match item {
        Item::Const(item) => Some(&item.ident),
        Item::Enum(item) => Some(&item.ident),
        Item::Fn(item) => Some(&item.sig.ident),
        Item::Static(item) => Some(&item.ident),
        Item::Struct(item) => Some(&item.ident),
        _ => other_declared_item_name(item),
    }
}

fn other_declared_item_name(item: &Item) -> Option<&syn::Ident> {
    match item {
        Item::Trait(item) => Some(&item.ident),
        Item::TraitAlias(item) => Some(&item.ident),
        Item::Type(item) => Some(&item.ident),
        Item::Union(item) => Some(&item.ident),
        _ => None,
    }
}

fn declared_item_alias(name: &syn::Ident, module_path: &[String], scope: Scope) -> AliasSpec {
    let mut target = vec!["crate".to_owned()];
    target.extend(module_path.iter().skip(1).cloned());
    target.push(name.to_string());
    AliasSpec {
        local_name: name.to_string(),
        target,
        module_path: module_path.to_vec(),
        scope,
    }
}

/// Builds the resolved alias map for every independent Cargo root.
// Included files share imports and declarations with their module. Keep
// independent Cargo roots separate, even with the same package and module path.
pub(super) fn file_aliases(
    units: &[super::modules::Unit],
    package_name: &str,
    top_modules: &BTreeSet<String>,
    modules: &BTreeSet<Vec<String>>,
) -> BTreeMap<PathBuf, AliasMap> {
    let mut groups = BTreeMap::<&PathBuf, Vec<AliasSpec>>::new();
    for unit in units {
        collect_alias_specs(
            &unit.ast.items,
            &unit.module_path,
            unit.scope,
            groups.entry(&unit.root_file).or_default(),
        );
    }
    groups
        .into_iter()
        .map(|(root, specs)| {
            (
                root.clone(),
                resolve_alias_specs(&specs, package_name, top_modules, modules),
            )
        })
        .collect()
}

/// Iteratively resolves alias specs until no pass changes the map.
fn resolve_alias_specs(
    specs: &[AliasSpec],
    package_name: &str,
    top_modules: &BTreeSet<String>,
    modules: &BTreeSet<Vec<String>>,
) -> AliasMap {
    let mut aliases: AliasMap = HashMap::new();
    let passes = specs.len().saturating_add(1).max(1);
    for _ in 0..passes {
        let mut changed = false;
        for spec in specs {
            for target in resolve_path(
                &spec.target,
                &spec.module_path,
                spec.scope,
                Resolution {
                    package_name,
                    top_modules,
                    modules,
                    aliases: &aliases,
                },
                0,
            ) {
                changed |= aliases
                    .entry((
                        spec.module_path.clone(),
                        spec.local_name.clone(),
                        spec.scope,
                    ))
                    .or_default()
                    .insert(target);
            }
        }
        if !changed {
            break;
        }
    }
    aliases
}
