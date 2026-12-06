use super::errors::{ExtractionError, UnresolvedModuleError};
use super::parse_source;
use crate::library::shape::{
    is_host_shim_specifier, resolve_sibling_path, MAX_PREPARATION_SIBLINGS,
    MAX_PREPARATION_SOURCE_BYTES,
};
use deno_ast::swc::ast::{ExportSpecifier, ModuleDecl, ModuleItem};
use deno_ast::swc::common::Span;
use deno_ast::{ParsedSource, ProgramRef};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::bindings::type_only_bindings;

#[derive(Debug)]
pub(crate) struct ModuleGraph {
    pub(super) entry: PathBuf,
    pub(super) modules: HashMap<PathBuf, ModuleNode>,
    /// The first import the graph could not resolve. Export analysis treats
    /// that module as supplying nothing; a native entry refuses on it, while
    /// a compat entry keeps its classification (its card stays unloadable).
    pub(super) unresolved: Option<UnresolvedModuleError>,
}

#[derive(Debug)]
pub(crate) struct ModuleNode {
    pub path: PathBuf,
    pub source: String,
    pub parsed: ParsedSource,
    pub(super) source_offset: usize,
    pub(super) targets: HashMap<String, Target>,
    pub(super) type_only: HashSet<deno_ast::swc::ast::Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Local(PathBuf),
    Host,
    /// An import that names no readable sibling.
    Unresolved,
}

/// Where the module graph reads sibling sources.
#[derive(Debug, Clone)]
pub(crate) enum ModuleSources {
    /// Siblings are origin files beside the entry on disk.
    Disk,
    /// Siblings are in memory, keyed by their runtime module URL
    /// (`/rs2b0t/bot/scripts/...`). The entry path uses the same URL space.
    /// Only the raw-origin test adapter reads in-memory siblings.
    #[cfg(any(test, feature = "test-hooks"))]
    Memory(Vec<(String, String)>),
}

impl ModuleSources {
    fn entry_key(&self, path: &Path) -> PathBuf {
        match self {
            Self::Disk => absolute_path(path),
            #[cfg(any(test, feature = "test-hooks"))]
            Self::Memory(_) => path.to_path_buf(),
        }
    }

    fn resolve(&self, base: &Path, specifier: &str) -> Option<PathBuf> {
        match self {
            Self::Disk => resolve_sibling_path(base, specifier).map(|path| absolute_path(&path)),
            #[cfg(any(test, feature = "test-hooks"))]
            Self::Memory(siblings) => {
                let url = memory_module_url(base, specifier)?;
                siblings
                    .iter()
                    .any(|(sibling, _)| sibling == &url)
                    .then(|| PathBuf::from(url))
            }
        }
    }

    fn read(&self, path: &Path) -> Option<String> {
        match self {
            Self::Disk => fs::read_to_string(path).ok(),
            #[cfg(any(test, feature = "test-hooks"))]
            Self::Memory(siblings) => siblings
                .iter()
                .find(|(url, _)| Path::new(url) == path)
                .map(|(_, source)| source.clone()),
        }
    }
}

/// Join a relative specifier to an in-memory importer directory, as the
/// runtime module loader does. `.ts` specifiers name their `.js` module.
#[cfg(any(test, feature = "test-hooks"))]
fn memory_module_url(base: &Path, specifier: &str) -> Option<String> {
    if !(specifier.starts_with("./") || specifier.starts_with("../")) {
        return None;
    }
    let mut parts: Vec<&str> = base
        .to_str()?
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for part in specifier.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let joined = format!("/{}", parts.join("/"));
    Some(match joined.strip_suffix(".ts") {
        Some(stem) => format!("{stem}.js"),
        None => joined,
    })
}

impl ModuleGraph {
    pub fn with_sources(
        path: &Path,
        source: &str,
        sources: ModuleSources,
    ) -> Result<Self, ExtractionError> {
        let entry = sources.entry_key(path);
        let mut prep = Preparation::new(entry.clone(), source);
        prep.modules
            .insert(entry.clone(), parse_node(entry.clone(), source.to_owned())?);
        prep.pending.push_back(entry);
        while let Some(path) = prep.pending.pop_front() {
            let dependencies = runtime_dependencies(prep.queued_module(&path));
            for (specifier, span) in dependencies {
                prep.resolve_dependency(&sources, &path, specifier, span)?;
            }
        }
        Ok(Self {
            entry: prep.entry,
            modules: prep.modules,
            unresolved: prep.unresolved,
        })
    }

    /// The first unresolved import, if any.
    pub fn unresolved(&self) -> Option<&UnresolvedModuleError> {
        self.unresolved.as_ref()
    }

    pub fn entry(&self) -> &ModuleNode {
        self.modules.get(&self.entry).expect("entry is present")
    }
}

/// Mutable state of the preparation walk: the entry path, queued modules,
/// the pending queue, charged source bytes, and the first unresolved import.
struct Preparation {
    entry: PathBuf,
    modules: HashMap<PathBuf, ModuleNode>,
    pending: VecDeque<PathBuf>,
    source_bytes: usize,
    unresolved: Option<UnresolvedModuleError>,
}

impl Preparation {
    fn new(entry: PathBuf, source: &str) -> Self {
        Self {
            entry,
            modules: HashMap::new(),
            pending: VecDeque::new(),
            source_bytes: source.len(),
            unresolved: None,
        }
    }

    fn queued_module(&self, path: &Path) -> &ModuleNode {
        self.modules.get(path).expect("queued module exists")
    }

    fn queued_module_mut(&mut self, path: &Path) -> &mut ModuleNode {
        self.modules.get_mut(path).expect("queued module exists")
    }

    /// Resolve one dependency specifier of the module at `path`: queue a
    /// newly read sibling and record the target on the importer.
    fn resolve_dependency(
        &mut self,
        sources: &ModuleSources,
        path: &Path,
        specifier: String,
        span: Range<usize>,
    ) -> Result<(), ExtractionError> {
        let target = self.dependency_target(sources, path, &specifier, span)?;
        self.queued_module_mut(path)
            .targets
            .insert(specifier, target);
        Ok(())
    }

    /// The target of one dependency specifier: a host shim, an unresolved
    /// marker, or a local module (already queued or newly read).
    fn dependency_target(
        &mut self,
        sources: &ModuleSources,
        path: &Path,
        specifier: &str,
        span: Range<usize>,
    ) -> Result<Target, ExtractionError> {
        if is_host_shim_specifier(specifier) {
            return Ok(Target::Host);
        }
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        let Some((target_path, sibling_source)) =
            resolve_sibling_source(sources, base, specifier, &self.modules)
        else {
            self.record_unresolved(path, specifier, span);
            return Ok(Target::Unresolved);
        };
        let Some(sibling_source) = sibling_source else {
            return Ok(Target::Local(target_path));
        };
        self.queue_sibling(target_path, sibling_source, path, specifier, span)
    }

    fn record_unresolved(&mut self, path: &Path, specifier: &str, span: Range<usize>) {
        let importer_path = self.queued_module(path).path.clone();
        self.unresolved.get_or_insert(UnresolvedModuleError {
            path: importer_path,
            span,
            specifier: specifier.to_owned(),
        });
    }

    /// Charge, parse, and queue a newly read sibling; its target is local.
    fn queue_sibling(
        &mut self,
        target_path: PathBuf,
        sibling_source: String,
        path: &Path,
        specifier: &str,
        span: Range<usize>,
    ) -> Result<Target, ExtractionError> {
        let importer_path = self.queued_module(path).path.clone();
        charge_sibling_budget(
            &mut self.source_bytes,
            self.modules.len(),
            &sibling_source,
            &importer_path,
            specifier,
            span,
        )?;
        self.modules.insert(
            target_path.clone(),
            parse_node(target_path.clone(), sibling_source)?,
        );
        self.pending.push_back(target_path.clone());
        Ok(Target::Local(target_path))
    }
}

/// Resolve a sibling specifier to its path and, when it is not yet queued,
/// the source read from it. `None` when the specifier names no readable
/// sibling.
fn resolve_sibling_source(
    sources: &ModuleSources,
    base: &Path,
    specifier: &str,
    modules: &HashMap<PathBuf, ModuleNode>,
) -> Option<(PathBuf, Option<String>)> {
    let target_path = sources.resolve(base, specifier)?;
    if modules.contains_key(&target_path) {
        return Some((target_path, None));
    }
    sources
        .read(&target_path)
        .map(|source| (target_path, Some(source)))
}

/// Charge one newly read sibling against the preparation limits, refusing
/// past the sibling-count or total-source-byte bound.
fn charge_sibling_budget(
    source_bytes: &mut usize,
    module_count: usize,
    sibling_source: &str,
    importer_path: &Path,
    specifier: &str,
    span: Range<usize>,
) -> Result<(), ExtractionError> {
    if module_count.saturating_sub(1) >= MAX_PREPARATION_SIBLINGS {
        return Err(UnresolvedModuleError {
            path: importer_path.to_path_buf(),
            span,
            specifier: format!("{specifier} (sibling limit exceeded)"),
        }
        .into());
    }
    *source_bytes = source_bytes.saturating_add(sibling_source.len());
    if *source_bytes > MAX_PREPARATION_SOURCE_BYTES {
        return Err(UnresolvedModuleError {
            path: importer_path.to_path_buf(),
            span,
            specifier: format!("{specifier} (source limit exceeded)"),
        }
        .into());
    }
    Ok(())
}

impl ModuleNode {
    pub fn range(&self, span: Span) -> Range<usize> {
        super::source_range(span, self.parsed.text(), self.source_offset)
    }
}

fn parse_node(path: PathBuf, source: String) -> Result<ModuleNode, ExtractionError> {
    let (parsed, source_offset) = parse_source(&path, &source)?;
    let type_only = type_only_bindings(&parsed);
    Ok(ModuleNode {
        path,
        source,
        parsed,
        source_offset,
        targets: HashMap::new(),
        type_only,
    })
}

fn absolute_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    if path.is_absolute() {
        return path.to_path_buf();
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(path),
        Err(_) => path.to_path_buf(),
    }
}

fn runtime_dependencies(node: &ModuleNode) -> Vec<(String, Range<usize>)> {
    let ProgramRef::Module(module) = node.parsed.program_ref() else {
        return Vec::new();
    };
    let mut dependencies = Vec::new();
    for item in &module.body {
        let ModuleItem::ModuleDecl(declaration) = item else {
            continue;
        };
        match declaration {
            ModuleDecl::Import(import)
                if !import.type_only
                    && (import.specifiers.is_empty()
                        || import
                            .specifiers
                            .iter()
                            .any(|specifier| !specifier.is_type_only())) =>
            {
                dependencies.push((
                    import.src.value.to_string_lossy().into_owned(),
                    node.range(import.span),
                ));
            }
            ModuleDecl::ExportAll(export) if !export.type_only => {
                dependencies.push((
                    export.src.value.to_string_lossy().into_owned(),
                    node.range(export.span),
                ));
            }
            ModuleDecl::ExportNamed(export)
                if export.src.is_some()
                    && !export.type_only
                    && export.specifiers.iter().any(|specifier| match specifier {
                        ExportSpecifier::Named(named) => !named.is_type_only,
                        _ => true,
                    }) =>
            {
                dependencies.push((
                    export
                        .src
                        .as_ref()
                        .expect("source is present")
                        .value
                        .to_string_lossy()
                        .into_owned(),
                    node.range(export.span),
                ));
            }
            _ => {}
        }
    }
    dependencies
}
