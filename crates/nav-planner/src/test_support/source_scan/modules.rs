use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use syn::visit::Visit;
use syn::Item;

use super::attrs::{item_attrs, scope_after_attrs};
use super::resolution::{join_path, normalize_path};
use super::source_files::{include_file, is_include};
use super::{Finding, FindingKind, Scope, SourceMap};

/// One attached source file with the module path it was reached under.
#[derive(Clone)]
pub(super) struct Entry {
    pub file: PathBuf,
    pub root_file: PathBuf,
    pub module_path: Vec<String>,
    pub module_dir: PathBuf,
    pub scope: Scope,
}

/// One parsed source file attached to a crate root.
pub(super) struct Unit {
    pub file: PathBuf,
    pub root_file: PathBuf,
    pub ast: syn::File,
    pub module_path: Vec<String>,
    pub scope: Scope,
}

/// The module attachment state built while walking crate roots.
pub(super) struct ModuleTree {
    pub units: Vec<Unit>,
    pub findings: Vec<Finding>,
    pub modules: BTreeSet<Vec<String>>,
    pub reached: HashSet<PathBuf>,
    macro_shadows: BTreeSet<String>,
}

/// Loads every entry into a [`ModuleTree`], parsing each attached file.
pub(super) fn load_units(files: &SourceMap, entries: &[Entry]) -> ModuleTree {
    let mut tree = ModuleTree {
        units: Vec::new(),
        findings: Vec::new(),
        modules: BTreeSet::new(),
        reached: HashSet::new(),
        macro_shadows: macro_shadows(files),
    };
    let mut active = HashSet::new();
    for entry in entries {
        load_unit(files, entry.clone(), &mut tree, &mut active);
    }
    tree
}

fn load_unit(
    files: &SourceMap,
    mut entry: Entry,
    tree: &mut ModuleTree,
    active: &mut HashSet<(PathBuf, Vec<String>)>,
) {
    entry.file = normalize_path(&entry.file);
    tree.modules.insert(entry.module_path.clone());
    tree.reached.insert(entry.file.clone());
    let state = (entry.file.clone(), entry.module_path.clone());
    if !active.insert(state.clone()) {
        tree.findings.push(Finding {
            kind: FindingKind::UnresolvedModule,
            path: Some(join_path(&entry.module_path)),
            scope: entry.scope,
            file: entry.file,
            detail: "recursive module attachment".to_owned(),
        });
        return;
    }
    let Some(source) = files.get(&entry.file) else {
        tree.findings.push(Finding {
            kind: FindingKind::UnresolvedModule,
            path: Some(join_path(&entry.module_path)),
            scope: entry.scope,
            file: entry.file,
            detail: "attached module source file is absent".to_owned(),
        });
        active.remove(&state);
        return;
    };
    let ast = match syn::parse_file(source) {
        Ok(ast) => ast,
        Err(error) => {
            tree.findings.push(Finding {
                kind: FindingKind::ParseError,
                path: None,
                scope: entry.scope,
                file: entry.file,
                detail: error.to_string(),
            });
            active.remove(&state);
            return;
        }
    };
    load_items(files, &ast.items, &entry, tree, active);
    tree.units.push(Unit {
        file: entry.file,
        root_file: entry.root_file,
        ast,
        module_path: entry.module_path,
        scope: entry.scope,
    });
    active.remove(&state);
}

/// Walks one file's items, attaching inline and declared submodules and
/// production `include!` files.
fn load_items(
    files: &SourceMap,
    items: &[Item],
    parent: &Entry,
    tree: &mut ModuleTree,
    active: &mut HashSet<(PathBuf, Vec<String>)>,
) {
    for item in items {
        let scope = scope_after_attrs(item_attrs(item), parent.scope);
        match item {
            Item::Mod(module) => load_module_item(files, module, parent, tree, active, scope),
            Item::Macro(invocation) => {
                load_macro_item(files, invocation, parent, tree, active, scope)
            }
            _ => {}
        }
    }
}

fn load_module_item(
    files: &SourceMap,
    module: &syn::ItemMod,
    parent: &Entry,
    tree: &mut ModuleTree,
    active: &mut HashSet<(PathBuf, Vec<String>)>,
    scope: Scope,
) {
    let mut child_path = parent.module_path.clone();
    child_path.push(module.ident.to_string());
    tree.modules.insert(child_path.clone());
    if let Some((_, inline_items)) = &module.content {
        let child = Entry {
            file: parent.file.clone(),
            root_file: parent.root_file.clone(),
            module_path: child_path,
            module_dir: parent.module_dir.join(module.ident.to_string()),
            scope,
        };
        load_items(files, inline_items, &child, tree, active);
        return;
    }
    match module_file(files, module, &parent.file, &parent.module_dir) {
        Ok((file, module_dir)) => load_unit(
            files,
            Entry {
                file,
                root_file: parent.root_file.clone(),
                module_path: child_path,
                module_dir,
                scope,
            },
            tree,
            active,
        ),
        Err(detail) => tree.findings.push(Finding {
            kind: FindingKind::UnresolvedModule,
            path: Some(join_path(&child_path)),
            scope,
            file: parent.file.clone(),
            detail,
        }),
    }
}

fn load_macro_item(
    files: &SourceMap,
    invocation: &syn::ItemMacro,
    parent: &Entry,
    tree: &mut ModuleTree,
    active: &mut HashSet<(PathBuf, Vec<String>)>,
    scope: Scope,
) {
    if scope != Scope::Production || !is_include(invocation) {
        return;
    }
    if macro_is_shadowed(invocation, &tree.macro_shadows) {
        tree.findings.push(Finding {
            kind: FindingKind::UnsupportedReexport,
            path: Some(join_path(&parent.module_path)),
            scope,
            file: parent.file.clone(),
            detail: "crate-local macro shadows include!".to_owned(),
        });
        return;
    }
    match include_file(invocation, &parent.file) {
        Ok(file) => load_unit(
            files,
            Entry {
                module_dir: file.parent().unwrap_or_else(|| Path::new("")).to_path_buf(),
                file,
                root_file: parent.root_file.clone(),
                module_path: parent.module_path.clone(),
                scope,
            },
            tree,
            active,
        ),
        Err(detail) => tree.findings.push(Finding {
            kind: FindingKind::UnsupportedReexport,
            path: Some(join_path(&parent.module_path)),
            scope,
            file: parent.file.clone(),
            detail,
        }),
    }
}

/// Collects the `macro_rules!` names and use-imported names declared in
/// production scope, which shadow `include!` for attachment purposes.
fn macro_shadows(files: &SourceMap) -> BTreeSet<String> {
    #[derive(Default)]
    struct Shadows(BTreeSet<String>);

    impl<'ast> syn::visit::Visit<'ast> for Shadows {
        fn visit_item(&mut self, item: &'ast Item) {
            if scope_after_attrs(item_attrs(item), Scope::Production) == Scope::Test {
                return;
            }
            match item {
                Item::Macro(definition) if definition.mac.path.is_ident("macro_rules") => {
                    if let Some(name) = &definition.ident {
                        self.0.insert(name.to_string());
                    }
                }
                Item::Use(import) => {
                    let mut leaves = Vec::new();
                    super::use_tree::flatten_use_tree(&import.tree, &mut Vec::new(), &mut leaves);
                    self.0
                        .extend(leaves.into_iter().filter_map(|leaf| leaf.local_name));
                }
                _ => {}
            }
            syn::visit::visit_item(self, item);
        }
    }

    let mut shadows = Shadows::default();
    for source in files.values() {
        if let Ok(ast) = syn::parse_file(source) {
            shadows.visit_file(&ast);
        }
    }
    shadows.0
}

fn macro_is_shadowed(invocation: &syn::ItemMacro, shadows: &BTreeSet<String>) -> bool {
    invocation
        .mac
        .path
        .segments
        .last()
        .is_some_and(|segment| shadows.contains(&segment.ident.to_string()))
}

/// Resolves a declared `mod name;` to its file and module directory,
/// honoring `#[path]` and rejecting ambiguous or missing declarations.
fn module_file(
    files: &SourceMap,
    module: &syn::ItemMod,
    current_file: &Path,
    module_dir: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    if let Some(path_attr) = module
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("path"))
    {
        return path_module_file(path_attr, current_file);
    }
    let name = module.ident.to_string();
    let flat = normalize_path(&module_dir.join(format!("{name}.rs")));
    let nested = normalize_path(&module_dir.join(&name).join("mod.rs"));
    match (files.contains_key(&flat), files.contains_key(&nested)) {
        (true, false) => Ok((flat.clone(), module_directory_for_file(&flat))),
        (false, true) => Ok((nested.clone(), module_directory_for_file(&nested))),
        (true, true) => Err(format!(
            "both {} and {} define this module",
            flat.display(),
            nested.display()
        )),
        (false, false) => Err(format!(
            "neither {} nor {} defines this module",
            flat.display(),
            nested.display()
        )),
    }
}

/// Reads the `#[path = "..."]` attribute of a declared module.
fn path_module_file(
    attr: &syn::Attribute,
    current_file: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    let syn::Meta::NameValue(value) = &attr.meta else {
        return Err("#[path] must contain a string literal".to_owned());
    };
    let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(path),
        ..
    }) = &value.value
    else {
        return Err("#[path] must contain a string literal".to_owned());
    };
    let declaring_dir = current_file.parent().unwrap_or_else(|| Path::new(""));
    let file = normalize_path(&declaring_dir.join(path.value()));
    Ok((file.clone(), module_directory_for_file(&file)))
}

fn module_directory_for_file(file: &Path) -> PathBuf {
    let parent = file.parent().unwrap_or_else(|| Path::new(""));
    if file.file_name().is_some_and(|name| name == "mod.rs") {
        parent.to_path_buf()
    } else {
        parent.join(file.file_stem().unwrap_or_default())
    }
}
