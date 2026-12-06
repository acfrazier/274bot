//! Bounded work units of the preparation pipeline. Each `step` does one unit
//! of reading, hashing or compiling, then yields so a reload never blocks on a
//! large sibling graph.

use std::path::Path;

use super::ordering::order_siblings_deps_first;
use super::scan::sibling_js_imports;
use super::sibling_graph::{PreparationSibling, PreparationSiblingWork};
use super::specifiers::first_unloadable_specifier;
use super::MAX_PREPARATION_RESULT_BYTES;
use crate::library::js_cache::{CacheMeta, CacheRole, JsCache};

#[derive(Debug)]
pub(crate) struct PreparationFingerprintWork {
    graph: Option<PreparationSiblingWork>,
    nodes: Option<Vec<PreparationSibling>>,
    entry_hash: Option<String>,
    sibling_hashes: Vec<(String, String)>,
    sibling_index: usize,
    finished: bool,
}

impl PreparationFingerprintWork {
    pub(crate) fn new(card_path: &Path, origin: &str, source_limit: usize) -> Result<Self, String> {
        Ok(Self {
            graph: Some(PreparationSiblingWork::new(
                card_path,
                origin,
                source_limit,
            )?),
            nodes: None,
            entry_hash: None,
            sibling_hashes: Vec::new(),
            sibling_index: 0,
            finished: false,
        })
    }

    /// Read/hash no more than one graph node before yielding.
    pub(crate) fn step(&mut self, origin: &str) -> Result<Option<String>, String> {
        if self.finished {
            return Err("preparation fingerprint work completed more than once".into());
        }
        if let Some(graph) = self.graph.as_mut() {
            if graph.step()? {
                return Ok(None);
            }
            let graph = self.graph.take().expect("fingerprint graph exists");
            self.nodes = Some(graph.finish());
            self.entry_hash = Some(script::identity::raw_sha(origin.as_bytes()));
            return Ok(None);
        }
        let nodes = self.nodes.as_ref().expect("fingerprint nodes exist");
        if let Some((relative, _, _, text)) = nodes.get(self.sibling_index) {
            self.sibling_hashes
                .push((relative.clone(), script::identity::raw_sha(text.as_bytes())));
            self.sibling_index += 1;
            return Ok(None);
        }
        let fingerprint = script::identity::combine_fingerprints(
            self.entry_hash
                .as_deref()
                .expect("entry fingerprint exists"),
            &self.sibling_hashes,
        );
        self.nodes = None;
        self.finished = true;
        Ok(Some(fingerprint))
    }
}

#[derive(Debug)]
pub(crate) struct FirstUnloadableWork {
    result: Option<Option<String>>,
    graph: Option<PreparationSiblingWork>,
    nodes: Option<Vec<PreparationSibling>>,
    imports: Vec<String>,
    import_index: usize,
}

impl FirstUnloadableWork {
    pub(crate) fn new(origin: &str, card_path: &Path, source_limit: usize) -> Result<Self, String> {
        if let Some(specifier) = first_unloadable_specifier(origin) {
            return Ok(Self {
                result: Some(Some(specifier)),
                graph: None,
                nodes: None,
                imports: Vec::new(),
                import_index: 0,
            });
        }
        Ok(Self {
            result: None,
            graph: Some(PreparationSiblingWork::new(
                card_path,
                origin,
                source_limit,
            )?),
            nodes: None,
            imports: sibling_js_imports(origin),
            import_index: 0,
        })
    }

    /// Read no more than one graph node or inspect one direct dependency.
    pub(crate) fn step(&mut self) -> Result<Option<Option<String>>, String> {
        if let Some(result) = self.result.take() {
            return Ok(Some(result));
        }
        if let Some(graph) = self.graph.as_mut() {
            if graph.step()? {
                return Ok(None);
            }
            let graph = self.graph.take().expect("unloadable graph exists");
            self.nodes = Some(graph.finish());
            return Ok(None);
        }
        if let Some(import_rel) = self.imports.get(self.import_index) {
            self.import_index += 1;
            let siblings = self.nodes.as_ref().expect("unloadable nodes exist");
            if let Some((_, _, _, source)) = siblings
                .iter()
                .find(|(relative, _, _, _)| relative == import_rel)
            {
                if let Some(specifier) = first_unloadable_specifier(source) {
                    self.result = Some(Some(specifier));
                }
            }
            if let Some(result) = self.result.take() {
                return Ok(Some(result));
            }
            return Ok(None);
        }
        Ok(Some(None))
    }
}

#[derive(Debug)]
pub(crate) struct SiblingCompilationWork {
    graph: Option<PreparationSiblingWork>,
    nodes: Option<std::vec::IntoIter<PreparationSibling>>,
    cache: JsCache,
    meta: CacheMeta,
    used_result_bytes: usize,
    compiled: Vec<(String, String, String, String)>,
    card_imports: Vec<String>,
}

impl SiblingCompilationWork {
    pub(crate) fn new(
        card_path: &Path,
        origin: &str,
        cache: JsCache,
        meta: CacheMeta,
        current_result_bytes: usize,
        source_limit: usize,
    ) -> Result<Self, String> {
        Ok(Self {
            graph: Some(PreparationSiblingWork::new(
                card_path,
                origin,
                source_limit,
            )?),
            nodes: None,
            cache,
            meta,
            used_result_bytes: current_result_bytes,
            compiled: Vec::new(),
            card_imports: Vec::new(),
        })
    }

    /// Read one sibling or compile one node before yielding.
    pub(crate) fn step(&mut self) -> Result<Option<Vec<(String, String)>>, String> {
        if let Some(graph) = self.graph.as_mut() {
            if graph.step()? {
                return Ok(None);
            }
            let graph = self.graph.take().expect("sibling graph exists");
            let (nodes, card_imports) = graph.finish_with_card_imports();
            self.card_imports = card_imports;
            self.compiled = Vec::with_capacity(nodes.len());
            self.nodes = Some(nodes.into_iter());
            return Ok(None);
        }
        if let Some((relative, url, path, source)) =
            self.nodes.as_mut().and_then(|nodes| nodes.next())
        {
            let mut js = cached_preparation_js(
                &self.cache,
                &path,
                &source,
                &self.meta,
                self.used_result_bytes,
            )?;
            import_card_module(&mut js, &self.card_imports);
            self.used_result_bytes = self
                .used_result_bytes
                .checked_add(js.len())
                .ok_or_else(|| "prepared JavaScript exceeds the 16 MiB result limit".to_string())?;
            self.compiled.push((relative, url, js, source));
            return Ok(None);
        }
        Ok(Some(order_siblings_deps_first(std::mem::take(
            &mut self.compiled,
        ))))
    }
}

/// The card loads once, at [`crate::shim::BOT_MODULE`]. A sibling that imports
/// the card's own file back names that module, not a URL that serves nothing.
fn import_card_module(js: &mut String, card_imports: &[String]) {
    for import_rel in card_imports {
        for quote in ['\'', '"'] {
            let from = format!("{quote}{import_rel}{quote}");
            if js.contains(&from) {
                *js = js.replace(&from, &format!("{quote}{}{quote}", crate::shim::BOT_MODULE));
            }
        }
    }
}

fn cached_preparation_js(
    cache: &JsCache,
    path: &Path,
    source: &str,
    meta: &CacheMeta,
    current_result_bytes: usize,
) -> Result<String, String> {
    let remaining = MAX_PREPARATION_RESULT_BYTES
        .checked_sub(current_result_bytes)
        .ok_or_else(|| "prepared JavaScript exceeds the 16 MiB result limit".to_string())?;
    let object = cache.object_path(
        CacheRole::Sibling,
        path,
        &JsCache::origin_sha(source.as_bytes()),
    );
    if std::fs::metadata(&object).is_ok_and(|metadata| metadata.len() > remaining as u64) {
        return Err("cached JavaScript exceeds the 16 MiB result limit".into());
    }
    let cached = cache.get_or_compile(CacheRole::Sibling, path, source, source, meta.clone())?;
    if cached.js.len() > remaining {
        return Err("prepared JavaScript exceeds the 16 MiB result limit".into());
    }
    Ok(cached.js)
}
