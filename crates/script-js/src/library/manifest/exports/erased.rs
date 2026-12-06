use super::bindings::import_local;
use super::errors::{DeclarationReason, ExportReason, ScriptDeclarationError};
use super::graph::{ModuleGraph, ModuleNode, Target};
use super::suppliers::{declaration_value_idents, export_name};
use deno_ast::swc::ast::{
    Decl, ExportSpecifier, Expr, ImportSpecifier, ModuleDecl, ModuleExportName, ModuleItem,
};
use deno_ast::swc::common::Span;
use deno_ast::swc::ecma_visit::{Visit, VisitWith};
use deno_ast::ProgramRef;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Origin {
    Local(PathBuf, String),
    Namespace(PathBuf),
}

impl ModuleGraph {
    pub fn check_erased_references(
        &self,
        erased: &HashMap<String, deno_ast::swc::ast::Id>,
    ) -> Result<(), ScriptDeclarationError> {
        let erased_names: HashSet<String> = erased.keys().cloned().collect();
        let entry = self.entry();
        let mut visitor = RuntimeIdentifierVisitor {
            bindings: erased.values().collect(),
            found: None,
        };
        if let ProgramRef::Module(module) = entry.parsed.program_ref() {
            module.visit_with(&mut visitor);
        }
        if let Some(span) = visitor.found {
            return Err(runtime_reference_error(entry, entry.range(span)));
        }

        for node in self.modules.values() {
            self.check_node_references(node, &erased_names, erased)?;
        }
        Ok(())
    }

    fn check_node_references(
        &self,
        node: &ModuleNode,
        erased_names: &HashSet<String>,
        erased_ids: &HashMap<String, deno_ast::swc::ast::Id>,
    ) -> Result<(), ScriptDeclarationError> {
        let ProgramRef::Module(module) = node.parsed.program_ref() else {
            return Ok(());
        };
        let mut namespaces = HashMap::new();
        for item in &module.body {
            let ModuleItem::ModuleDecl(declaration) = item else {
                continue;
            };
            match declaration {
                ModuleDecl::Import(import) if !import.type_only => {
                    check_import_references(self, node, import, erased_names, &mut namespaces)?;
                }
                ModuleDecl::ExportNamed(export) if !export.type_only => {
                    check_reexport_references(self, node, export, erased_names, erased_ids)?;
                }
                ModuleDecl::ExportAll(export) if !export.type_only => {
                    check_export_all_references(self, node, export, erased_names)?;
                }
                _ => {}
            }
        }
        if !namespaces.is_empty() {
            let mut visitor = NamespaceReferenceVisitor {
                namespaces: &namespaces,
                erased_names,
                graph: self,
                found: None,
            };
            module.visit_with(&mut visitor);
            if let Some(span) = visitor.found {
                return Err(runtime_reference_error(node, node.range(span)));
            }
        }
        Ok(())
    }

    pub(super) fn target_exports_erased(
        &self,
        target: &Target,
        name: &str,
        erased: &HashSet<String>,
    ) -> bool {
        self.target_origins(target, name)
            .iter()
            .any(|origin| self.origin_exports_erased(origin, erased))
    }

    fn origin_exports_erased(&self, origin: &Origin, erased: &HashSet<String>) -> bool {
        match origin {
            Origin::Local(path, binding) => path == &self.entry && erased.contains(binding),
            Origin::Namespace(path) => erased
                .iter()
                .any(|name| !self.origins(path, name, &mut HashSet::new()).is_empty()),
        }
    }

    pub(super) fn target_origins(&self, target: &Target, name: &str) -> HashSet<Origin> {
        match target {
            Target::Local(path) => self.origins(path, name, &mut HashSet::new()),
            Target::Host | Target::Unresolved => HashSet::new(),
        }
    }

    pub(super) fn origins(
        &self,
        path: &Path,
        name: &str,
        visited: &mut HashSet<(PathBuf, String)>,
    ) -> HashSet<Origin> {
        if !visited.insert((path.to_path_buf(), name.to_owned())) {
            return HashSet::new();
        }
        let Some(node) = self.modules.get(path) else {
            return HashSet::new();
        };
        let ProgramRef::Module(module) = node.parsed.program_ref() else {
            return HashSet::new();
        };
        let mut origins = HashSet::new();
        for item in &module.body {
            let ModuleItem::ModuleDecl(declaration) = item else {
                continue;
            };
            match declaration {
                ModuleDecl::ExportDecl(export) => {
                    collect_direct_export_origin(&export.decl, path, name, &mut origins);
                }
                ModuleDecl::ExportDefaultDecl(export) if name == "default" => {
                    if !matches!(
                        export.decl,
                        deno_ast::swc::ast::DefaultDecl::TsInterfaceDecl(_)
                    ) {
                        origins.insert(Origin::Local(path.to_path_buf(), "default".to_owned()));
                    }
                }
                ModuleDecl::ExportDefaultExpr(export) if name == "default" => {
                    if !matches!(&*export.expr, Expr::Ident(ident) if node.type_only.contains(&ident.to_id()))
                    {
                        origins.insert(Origin::Local(path.to_path_buf(), "default".to_owned()));
                    }
                }
                ModuleDecl::ExportNamed(export) if !export.type_only => {
                    self.collect_named_export_origins(
                        node,
                        path,
                        name,
                        export,
                        visited,
                        &mut origins,
                    );
                }
                ModuleDecl::ExportAll(export) if !export.type_only && name != "default" => {
                    if let Some(target) = node
                        .targets
                        .get(export.src.value.to_string_lossy().as_ref())
                    {
                        origins.extend(self.target_origins_seen(target, name, visited));
                    }
                }
                _ => {}
            }
        }
        origins
    }

    fn target_origins_seen(
        &self,
        target: &Target,
        name: &str,
        visited: &mut HashSet<(PathBuf, String)>,
    ) -> HashSet<Origin> {
        match target {
            Target::Local(path) => self.origins(path, name, visited),
            Target::Host | Target::Unresolved => HashSet::new(),
        }
    }

    /// The `export { … }` origins of one module: re-exports from a source
    /// module or locally re-exported bindings.
    fn collect_named_export_origins(
        &self,
        node: &ModuleNode,
        path: &Path,
        name: &str,
        export: &deno_ast::swc::ast::NamedExport,
        visited: &mut HashSet<(PathBuf, String)>,
        origins: &mut HashSet<Origin>,
    ) {
        let Some(source) = &export.src else {
            self.local_reexport_origins(node, path, name, &export.specifiers, visited, origins);
            return;
        };
        let Some(target) = node.targets.get(source.value.to_string_lossy().as_ref()) else {
            return;
        };
        self.src_reexport_origins(target, &export.specifiers, name, visited, origins);
    }

    /// Origins of the `export { … } from '…'` specifiers that supply `name`.
    fn src_reexport_origins(
        &self,
        target: &Target,
        specifiers: &[ExportSpecifier],
        name: &str,
        visited: &mut HashSet<(PathBuf, String)>,
        origins: &mut HashSet<Origin>,
    ) {
        for specifier in specifiers {
            match specifier {
                ExportSpecifier::Named(named)
                    if !named.is_type_only
                        && export_name(named.exported.as_ref().unwrap_or(&named.orig)) == name =>
                {
                    origins.extend(self.target_origins_seen(
                        target,
                        &export_name(&named.orig),
                        visited,
                    ));
                }
                ExportSpecifier::Namespace(namespace) if export_name(&namespace.name) == name => {
                    self.namespace_origin(target, origins);
                }
                ExportSpecifier::Default(default) if default.exported.sym.as_ref() == name => {
                    origins.extend(self.target_origins_seen(target, "default", visited));
                }
                _ => {}
            }
        }
    }

    /// A namespace re-export origin, when the target is a local module.
    fn namespace_origin(&self, target: &Target, origins: &mut HashSet<Origin>) {
        if let Target::Local(local) = target {
            origins.insert(Origin::Namespace(local.clone()));
        }
    }

    /// Origins of a locally re-exported binding: where its import resolves.
    fn local_reexport_origins(
        &self,
        node: &ModuleNode,
        path: &Path,
        name: &str,
        specifiers: &[ExportSpecifier],
        visited: &mut HashSet<(PathBuf, String)>,
        origins: &mut HashSet<Origin>,
    ) {
        for specifier in specifiers {
            let ExportSpecifier::Named(named) = specifier else {
                continue;
            };
            if named.is_type_only
                || export_name(named.exported.as_ref().unwrap_or(&named.orig)) != name
            {
                continue;
            }
            let ModuleExportName::Ident(local) = &named.orig else {
                continue;
            };
            if node.type_only.contains(&local.to_id()) {
                continue;
            }
            if let Some((target, imported)) = import_target(node, &local.to_id()) {
                match imported {
                    Some(imported) => {
                        origins.extend(self.target_origins_seen(target, &imported, visited))
                    }
                    None => {
                        if let Target::Local(local) = target {
                            origins.insert(Origin::Namespace(local.clone()));
                        }
                    }
                }
            } else {
                origins.insert(Origin::Local(path.to_path_buf(), local.sym.to_string()));
            }
        }
    }
}

/// A direct `export const/fn/class …` origin when it declares `name`.
fn collect_direct_export_origin(
    declaration: &Decl,
    path: &Path,
    name: &str,
    origins: &mut HashSet<Origin>,
) {
    for ident in declaration_value_idents(declaration) {
        if ident.sym.as_ref() == name {
            origins.insert(Origin::Local(path.to_path_buf(), name.to_owned()));
        }
    }
}

/// Runtime-import references of one `import …` declaration.
fn check_import_references(
    graph: &ModuleGraph,
    node: &ModuleNode,
    import: &deno_ast::swc::ast::ImportDecl,
    erased_names: &HashSet<String>,
    namespaces: &mut HashMap<deno_ast::swc::ast::Id, Target>,
) -> Result<(), ScriptDeclarationError> {
    let Some(target) = node
        .targets
        .get(import.src.value.to_string_lossy().as_ref())
    else {
        return Ok(());
    };
    for specifier in &import.specifiers {
        if specifier.is_type_only() {
            continue;
        }
        match specifier {
            ImportSpecifier::Named(named) => {
                let imported = named
                    .imported
                    .as_ref()
                    .map_or_else(|| named.local.sym.to_string(), export_name);
                if graph.target_exports_erased(target, &imported, erased_names) {
                    return Err(runtime_reference_error(node, node.range(named.span)));
                }
            }
            ImportSpecifier::Default(default) => {
                if graph.target_exports_erased(target, "default", erased_names) {
                    return Err(runtime_reference_error(node, node.range(default.span)));
                }
            }
            ImportSpecifier::Namespace(namespace) => {
                namespaces.insert(namespace.local.to_id(), target.clone());
            }
        }
    }
    Ok(())
}

/// Runtime re-export references of one `export { … }` declaration.
fn check_reexport_references(
    graph: &ModuleGraph,
    node: &ModuleNode,
    export: &deno_ast::swc::ast::NamedExport,
    erased_names: &HashSet<String>,
    erased_ids: &HashMap<String, deno_ast::swc::ast::Id>,
) -> Result<(), ScriptDeclarationError> {
    let Some(source) = &export.src else {
        return check_local_reexports(graph, node, export, erased_names, erased_ids);
    };
    let Some(target) = node.targets.get(source.value.to_string_lossy().as_ref()) else {
        return Ok(());
    };
    check_source_reexports(graph, node, target, export, erased_names)
}

/// `export { … } from '…'` specifiers that re-export an erased name.
fn check_source_reexports(
    graph: &ModuleGraph,
    node: &ModuleNode,
    target: &Target,
    export: &deno_ast::swc::ast::NamedExport,
    erased_names: &HashSet<String>,
) -> Result<(), ScriptDeclarationError> {
    for specifier in &export.specifiers {
        let (leaks_erased_export, specifier_span) = match specifier {
            ExportSpecifier::Named(named) if !named.is_type_only => (
                graph.target_exports_erased(target, &export_name(&named.orig), erased_names),
                named.span,
            ),
            ExportSpecifier::Default(default) => (
                graph.target_exports_erased(target, "default", erased_names),
                default.exported.span,
            ),
            ExportSpecifier::Namespace(namespace) => (
                erased_names
                    .iter()
                    .any(|name| graph.target_exports_erased(target, name, erased_names)),
                namespace.span,
            ),
            _ => continue,
        };
        if leaks_erased_export {
            return Err(runtime_reference_error(node, node.range(specifier_span)));
        }
    }
    Ok(())
}

/// Local `export { name }` specifiers on the entry whose binding is erased.
fn check_local_reexports(
    graph: &ModuleGraph,
    node: &ModuleNode,
    export: &deno_ast::swc::ast::NamedExport,
    erased_names: &HashSet<String>,
    erased_ids: &HashMap<String, deno_ast::swc::ast::Id>,
) -> Result<(), ScriptDeclarationError> {
    if node.path != graph.entry {
        return Ok(());
    }
    for specifier in &export.specifiers {
        let ExportSpecifier::Named(named) = specifier else {
            continue;
        };
        if named.is_type_only {
            continue;
        }
        let ModuleExportName::Ident(local) = &named.orig else {
            continue;
        };
        if erased_ids.values().any(|id| id == &local.to_id()) {
            return Err(runtime_reference_error(node, node.range(named.span)));
        }
        if let Some((target, None)) = import_target(node, &local.to_id()) {
            if erased_names
                .iter()
                .any(|name| graph.target_exports_erased(target, name, erased_names))
            {
                return Err(runtime_reference_error(node, node.range(named.span)));
            }
        }
    }
    Ok(())
}

/// Runtime references of one `export * from '…'` declaration.
fn check_export_all_references(
    graph: &ModuleGraph,
    node: &ModuleNode,
    export: &deno_ast::swc::ast::ExportAll,
    erased_names: &HashSet<String>,
) -> Result<(), ScriptDeclarationError> {
    if let Some(target) = node
        .targets
        .get(export.src.value.to_string_lossy().as_ref())
    {
        if erased_names
            .iter()
            .any(|name| graph.target_exports_erased(target, name, erased_names))
        {
            return Err(runtime_reference_error(node, node.range(export.span)));
        }
    }
    Ok(())
}

fn import_target<'a>(
    node: &'a ModuleNode,
    id: &deno_ast::swc::ast::Id,
) -> Option<(&'a Target, Option<String>)> {
    let ProgramRef::Module(module) = node.parsed.program_ref() else {
        return None;
    };
    for item in &module.body {
        let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item else {
            continue;
        };
        if import.type_only {
            continue;
        }
        for specifier in &import.specifiers {
            if specifier.is_type_only() {
                continue;
            }
            if import_local(specifier).to_id() != *id {
                continue;
            }
            let target = node
                .targets
                .get(import.src.value.to_string_lossy().as_ref())?;
            let imported = match specifier {
                ImportSpecifier::Named(named) => Some(
                    named
                        .imported
                        .as_ref()
                        .map_or_else(|| named.local.sym.to_string(), export_name),
                ),
                ImportSpecifier::Default(_) => Some("default".to_owned()),
                ImportSpecifier::Namespace(_) => None,
            };
            return Some((target, imported));
        }
    }
    None
}

fn declaration_error(
    node: &ModuleNode,
    span: Range<usize>,
    reason: DeclarationReason,
) -> ScriptDeclarationError {
    ScriptDeclarationError::new(&node.path, &node.source, span, "manifest", reason)
}

fn runtime_reference_error(node: &ModuleNode, span: Range<usize>) -> ScriptDeclarationError {
    declaration_error(
        node,
        span,
        DeclarationReason::Export(ExportReason::RuntimeReference),
    )
}

struct RuntimeIdentifierVisitor<'a> {
    bindings: Vec<&'a deno_ast::swc::ast::Id>,
    found: Option<Span>,
}

impl Visit for RuntimeIdentifierVisitor<'_> {
    fn visit_expr(&mut self, expression: &Expr) {
        if let Expr::Ident(ident) = expression {
            if self
                .bindings
                .iter()
                .any(|binding| **binding == ident.to_id())
            {
                self.found.get_or_insert(ident.span);
            }
        }
        expression.visit_children_with(self);
    }

    fn visit_prop(&mut self, property: &deno_ast::swc::ast::Prop) {
        if let deno_ast::swc::ast::Prop::Shorthand(identifier) = property {
            if self
                .bindings
                .iter()
                .any(|binding| **binding == identifier.to_id())
            {
                self.found.get_or_insert(identifier.span);
            }
        }
        property.visit_children_with(self);
    }
}

struct NamespaceReferenceVisitor<'a> {
    namespaces: &'a HashMap<deno_ast::swc::ast::Id, Target>,
    erased_names: &'a HashSet<String>,
    graph: &'a ModuleGraph,
    found: Option<Span>,
}

impl Visit for NamespaceReferenceVisitor<'_> {
    fn visit_expr(&mut self, expression: &Expr) {
        if let Expr::Member(member) = expression {
            if let Expr::Ident(namespace) = &*member.obj {
                if let Some(target) = self.namespaces.get(&namespace.to_id()) {
                    self.check_member_reference(target, member);
                    return;
                }
            }
        }
        if let Expr::Ident(ident) = expression {
            if let Some(target) = self.namespaces.get(&ident.to_id()) {
                if self.erased_names.iter().any(|name| {
                    self.graph
                        .target_exports_erased(target, name, self.erased_names)
                }) {
                    self.found.get_or_insert(ident.span);
                    return;
                }
            }
        }
        expression.visit_children_with(self);
    }
}

impl NamespaceReferenceVisitor<'_> {
    /// A `namespace.member` reference to an erased export of `target`.
    fn check_member_reference(&mut self, target: &Target, member: &deno_ast::swc::ast::MemberExpr) {
        match &member.prop {
            deno_ast::swc::ast::MemberProp::Ident(name) => {
                if self.erased_names.contains(name.sym.as_ref())
                    && self.graph.target_exports_erased(
                        target,
                        name.sym.as_ref(),
                        self.erased_names,
                    )
                {
                    self.found.get_or_insert(member.span);
                }
            }
            deno_ast::swc::ast::MemberProp::Computed(computed) => {
                if self.computed_key_exports_erased(target, &computed.expr) {
                    self.found.get_or_insert(member.span);
                }
            }
            deno_ast::swc::ast::MemberProp::PrivateName(_) => {}
        }
    }

    /// Whether a computed member key names an erased export of `target`.
    fn computed_key_exports_erased(&self, target: &Target, key_expr: &Expr) -> bool {
        let key = match key_expr {
            Expr::Lit(deno_ast::swc::ast::Lit::Str(value)) => value.value.as_str(),
            _ => None,
        };
        match key {
            Some(name) => {
                self.erased_names.contains(name)
                    && self
                        .graph
                        .target_exports_erased(target, name, self.erased_names)
            }
            None => self.erased_names.iter().any(|name| {
                self.graph
                    .target_exports_erased(target, name, self.erased_names)
            }),
        }
    }
}
