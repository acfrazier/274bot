use std::{collections::VecDeque, path::Path, sync::LazyLock};

use super::shim_modules;
use crate::runtime::module_loader::{module_path, module_url, resolve_import, ModuleSource};
use deno_ast::swc::{
    ast::{CallExpr, Callee, Expr, Lit, ModuleDecl, ModuleItem},
    ecma_visit::{Visit, VisitWith},
};
use deno_ast::{MediaType, ParseParams, ProgramRef};

const EAGER_MODULE_PATHS: [&str; 4] = [
    // Isolate and lifecycle code call Execution globals without an import.
    "/rs2b0t/bot/api/execution/Execution.js",
    // The prelude settings getter reads this helper through globalThis.
    "/rs2b0t/bot/geometry/Tile.js",
    // Native TreeBot code reads the BranchTask constructor through globalThis.
    "/rs2b0t/bot/api/bot/Bot.js",
    // Scheduler reads this context view through globalThis.
    "/rs2b0t/bot/runtime/ScriptRunner.js",
];

#[derive(Default)]
struct ModuleEdges {
    imports: Vec<usize>,
    dynamic_imports: Vec<usize>,
    has_unknown_dependency: bool,
    has_dynamic_code: bool,
}

#[derive(Default)]
struct ShimImportGraph {
    edges: Vec<ModuleEdges>,
    paths: Vec<std::path::PathBuf>,
    gated: Vec<bool>,
    complete: bool,
}

fn shim_import_graph() -> &'static ShimImportGraph {
    static GRAPH: LazyLock<ShimImportGraph> = LazyLock::new(build_shim_import_graph);
    &GRAPH
}

fn build_shim_import_graph() -> ShimImportGraph {
    let modules = shim_modules();
    let mut graph = ShimImportGraph {
        paths: modules
            .iter()
            .map(|module| module.filename().to_path_buf())
            .collect(),
        gated: modules
            .iter()
            .map(|module| !is_eager_module(module.filename()))
            .collect(),
        complete: true,
        ..ShimImportGraph::default()
    };
    for module in &modules {
        let Some(url) = module_url(module.filename()) else {
            graph.complete = false;
            continue;
        };
        let Some(edges) = module_edges(module.contents(), &url, &modules) else {
            graph.complete = false;
            continue;
        };
        graph.edges.push(edges);
    }
    graph
}

fn is_eager_module(path: &Path) -> bool {
    EAGER_MODULE_PATHS
        .iter()
        .any(|eager| Path::new(eager) == path)
}

fn module_edges(
    source: &str,
    referrer: &deno_ast::ModuleSpecifier,
    modules: &[ModuleSource],
) -> Option<ModuleEdges> {
    let (source, _) = crate::library::ast::strip_bom(source);
    let parsed = deno_ast::parse_module(ParseParams {
        specifier: referrer.clone(),
        text: source.into(),
        media_type: MediaType::JavaScript,
        capture_tokens: false,
        scope_analysis: false,
        maybe_syntax: None,
    })
    .ok()?;
    if !parsed.diagnostics().is_empty() {
        return None;
    }
    let ProgramRef::Module(module) = parsed.program_ref() else {
        return None;
    };

    let mut edges = ModuleEdges::default();
    for item in &module.body {
        let ModuleItem::ModuleDecl(decl) = item else {
            continue;
        };
        match decl {
            ModuleDecl::Import(import) => add_import_edge(
                &mut edges,
                &import.src.value.to_string_lossy(),
                false,
                referrer,
                modules,
            ),
            ModuleDecl::ExportAll(export) => add_import_edge(
                &mut edges,
                &export.src.value.to_string_lossy(),
                false,
                referrer,
                modules,
            ),
            ModuleDecl::ExportNamed(export) => {
                if let Some(specifier) = export.src.as_ref() {
                    add_import_edge(
                        &mut edges,
                        &specifier.value.to_string_lossy(),
                        false,
                        referrer,
                        modules,
                    );
                }
            }
            _ => {}
        }
    }

    let mut visitor = DynamicDependencyVisitor::default();
    module.visit_with(&mut visitor);
    edges.has_unknown_dependency |= visitor.has_unknown_dependency;
    edges.has_dynamic_code = visitor.has_dynamic_code;
    for specifier in visitor.dynamic_imports {
        add_import_edge(&mut edges, &specifier, true, referrer, modules);
    }
    Some(edges)
}

#[derive(Default)]
struct DynamicDependencyVisitor {
    dynamic_imports: Vec<String>,
    has_unknown_dependency: bool,
    has_dynamic_code: bool,
}

impl Visit for DynamicDependencyVisitor {
    fn visit_call_expr(&mut self, call: &CallExpr) {
        match &call.callee {
            Callee::Import(_) => match call
                .args
                .first()
                .filter(|argument| argument.spread.is_none())
                .map(|argument| &*argument.expr)
            {
                Some(Expr::Lit(Lit::Str(specifier))) => {
                    self.dynamic_imports
                        .push(specifier.value.to_string_lossy().into_owned());
                }
                Some(Expr::Tpl(template)) if template.exprs.is_empty() => {
                    match template.quasis.as_slice() {
                        [quasi] => match &quasi.cooked {
                            Some(specifier) => self
                                .dynamic_imports
                                .push(specifier.to_string_lossy().into_owned()),
                            None => self.has_unknown_dependency = true,
                        },
                        _ => self.has_unknown_dependency = true,
                    }
                }
                _ => self.has_unknown_dependency = true,
            },
            Callee::Expr(callee)
                if is_identifier(callee, "eval") || is_identifier(callee, "Function") =>
            {
                // Keep the existing direct-call fallback as a fast path.
                // The import provider below handles every served module that
                // dynamic code reaches but this narrow scan cannot see.
                self.has_dynamic_code = true;
            }
            _ => {}
        }
        call.visit_children_with(self);
    }

    fn visit_new_expr(&mut self, expression: &deno_ast::swc::ast::NewExpr) {
        if is_identifier(&expression.callee, "Function") {
            self.has_dynamic_code = true;
        }
        expression.visit_children_with(self);
    }
}

fn is_identifier(expression: &Expr, expected: &str) -> bool {
    match expression {
        Expr::Ident(identifier) => identifier.sym.as_ref() == expected,
        Expr::Paren(paren) => is_identifier(&paren.expr, expected),
        _ => false,
    }
}

fn add_import_edge(
    edges: &mut ModuleEdges,
    specifier: &str,
    dynamic: bool,
    referrer: &deno_ast::ModuleSpecifier,
    modules: &[ModuleSource],
) {
    let index = resolve_import(specifier, referrer.as_str())
        .ok()
        .and_then(|url| {
            let path = module_path(&url)?;
            module_index(modules, path.as_ref())
        });
    match index {
        Some(index) if dynamic => edges.dynamic_imports.push(index),
        Some(index) => edges.imports.push(index),
        None => edges.has_unknown_dependency = true,
    }
}

fn module_index(modules: &[ModuleSource], path: &str) -> Option<usize> {
    modules
        .iter()
        .position(|module| module.filename() == Path::new(path))
}

fn enqueue_imports(edges: &ModuleEdges, pending: &mut VecDeque<usize>) -> Result<(), &'static str> {
    if edges.has_dynamic_code {
        return Err("dynamic code construction");
    }
    if edges.has_unknown_dependency {
        return Err("unresolved module import");
    }
    pending.extend(edges.imports.iter().chain(&edges.dynamic_imports).copied());
    Ok(())
}

fn log_import_gate_disabled(card_name: &str, reason: &str) {
    let card_name = card_name.replace(['\r', '\n'], " ");
    api::host_log!(
        api::hostlog::Category::ScriptLifecycle,
        api::hostlog::Level::Warn,
        slot = card_name.as_str(),
        "import-closure gating disabled: {reason}"
    );
}

pub(crate) fn filter_gated_modules_for_card<'a>(
    modules: &mut Vec<ModuleSource>,
    roots: impl IntoIterator<Item = &'a str>,
    card_name: &str,
) {
    let graph = shim_import_graph();
    if !graph_matches_modules(graph, modules, card_name) {
        return;
    }
    let Some(needed) = needed_modules(graph, modules, roots, card_name) else {
        return;
    };
    let mut index = 0;
    modules.retain(|_| {
        let current_index = index;
        index += 1;
        !graph.gated.get(current_index).copied().unwrap_or(false) || needed[current_index]
    });
}

/// Whether the served modules are exactly the set the import graph was built
/// from, and that graph is complete.
fn graph_matches_modules(
    graph: &ShimImportGraph,
    modules: &[ModuleSource],
    card_name: &str,
) -> bool {
    if !graph.complete
        || graph.paths.len() > modules.len()
        || graph.gated.len() != graph.paths.len()
        || graph.edges.len() != graph.paths.len()
    {
        log_import_gate_disabled(card_name, "incomplete shim import graph");
        return false;
    }
    if graph
        .paths
        .iter()
        .zip(modules.iter())
        .any(|(path, module)| module.filename() != path.as_path())
    {
        log_import_gate_disabled(card_name, "served module set differs from graph");
        return false;
    }
    true
}

/// The gated modules the roots and the eager set reach, by index.
fn needed_modules<'a>(
    graph: &ShimImportGraph,
    modules: &[ModuleSource],
    roots: impl IntoIterator<Item = &'a str>,
    card_name: &str,
) -> Option<Vec<bool>> {
    let mut pending = VecDeque::with_capacity(modules.len());
    for root in roots {
        let Some(index) = modules
            .iter()
            .position(|module| module.filename() == Path::new(root))
        else {
            log_import_gate_disabled(card_name, "root module is missing");
            return None;
        };
        pending.push_back(index);
    }
    // load_modules evaluates every supplied side module. Include all modules
    // that remain eager as roots, as well as the script and its siblings.
    pending.extend(
        graph
            .gated
            .iter()
            .enumerate()
            .filter_map(|(index, &is_gated)| (!is_gated).then_some(index)),
    );

    let mut visited = vec![false; modules.len()];
    let mut needed = vec![false; modules.len()];
    while let Some(index) = pending.pop_front() {
        if visited[index] {
            continue;
        }
        visited[index] = true;
        if graph.gated.get(index).copied().unwrap_or(false) {
            needed[index] = true;
        }
        if !enqueue_module(graph, modules, index, &mut pending, card_name) {
            return None;
        }
    }
    Some(needed)
}

/// Queues the imports of the module at `index`, from the graph or parsed now.
fn enqueue_module(
    graph: &ShimImportGraph,
    modules: &[ModuleSource],
    index: usize,
    pending: &mut VecDeque<usize>,
    card_name: &str,
) -> bool {
    if let Some(edges) = graph.edges.get(index) {
        return enqueue_or_log(edges, pending, card_name);
    }
    let module = &modules[index];
    let Some(referrer) = module_url(module.filename()) else {
        log_import_gate_disabled(card_name, "module URL could not be resolved");
        return false;
    };
    let Some(edges) = module_edges(module.contents(), &referrer, modules) else {
        log_import_gate_disabled(card_name, "module parse failed");
        return false;
    };
    enqueue_or_log(&edges, pending, card_name)
}

fn enqueue_or_log(edges: &ModuleEdges, pending: &mut VecDeque<usize>, card_name: &str) -> bool {
    match enqueue_imports(edges, pending) {
        Ok(()) => true,
        Err(reason) => {
            log_import_gate_disabled(card_name, reason);
            false
        }
    }
}

#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn filter_gated_modules_for_test<'a>(
    modules: &mut Vec<ModuleSource>,
    roots: impl IntoIterator<Item = &'a str>,
) {
    filter_gated_modules_for_card(modules, roots, "test card");
}

#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn filter_gated_modules_for_card_test<'a>(
    modules: &mut Vec<ModuleSource>,
    roots: impl IntoIterator<Item = &'a str>,
    card_name: &str,
) {
    filter_gated_modules_for_card(modules, roots, card_name);
}
