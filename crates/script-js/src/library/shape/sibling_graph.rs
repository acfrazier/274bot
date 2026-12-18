//! The same-folder and scripts-sibling modules one bot source imports, walked
//! one node at a time under the source and count bounds.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::resolve::{resolve_data_sibling_path, resolve_sibling_path, same_path};
use super::scan::sibling_js_imports;
use super::specifiers::{curated_data_module_rel, sibling_module_url};
use super::{MAX_PREPARATION_SIBLINGS, MAX_PREPARATION_SOURCE_BYTES, MAX_SOURCE_BYTES};

/// One sibling graph node in discovery order: relative import, module URL,
/// disk path, and bounded UTF-8 source.
pub(crate) type PreparationSibling = (String, String, PathBuf, String);

fn read_preparation_source(path: &Path) -> Result<String, String> {
    vault::read_regular_file(path, MAX_SOURCE_BYTES)
        .map_err(|error| format!("read {}: {error}", path.display()))
}

fn sibling_count_error() -> String {
    "script has more than 128 sibling modules".into()
}

fn source_limit_error() -> String {
    "script and sibling sources exceed the 8 MiB preparation limit".into()
}

#[derive(Debug)]
pub(crate) struct PreparationSiblingWork {
    card_path: PathBuf,
    card_dir: PathBuf,
    /// `src/bot/`, the card folder's grandparent. Curated data tables resolve
    /// against it, so `../../data/X.js` and a data module's own `./Y.js` both
    /// land inside the catalog's `src/bot/` tree.
    bot_root: PathBuf,
    source_limit: usize,
    source_bytes: usize,
    pending: Vec<(PathBuf, String)>,
    queued: HashSet<(PathBuf, String)>,
    seen: HashSet<(PathBuf, String)>,
    /// Resolved canonical paths already emitted as a node, mapped to their
    /// first emitted synthetic URL. When the same card-folder file is also
    /// imported from a cross-folder sibling via `../Folder/File.js`, the second
    /// URL re-exports from the first URL so V8 shares one module instance.
    emitted: HashMap<PathBuf, String>,
    emitted_urls: HashSet<String>,
    nodes: Vec<PreparationSibling>,
    /// Relative imports that name the card's own file (a sibling importing
    /// the card back, as GatheringBotTasks.ts imports GatheringBot.ts).
    card_imports: Vec<String>,
}

impl PreparationSiblingWork {
    pub(crate) fn new(card_path: &Path, origin: &str, source_limit: usize) -> Result<Self, String> {
        let source_limit = source_limit.min(MAX_PREPARATION_SOURCE_BYTES);
        if origin.len() > source_limit {
            return Err(source_limit_error());
        }
        let card_dir = card_path
            .parent()
            .ok_or_else(|| format!("no parent dir for {}", card_path.display()))?;
        // Canonicalize rs2b0t's `src/bot/` root and `card_dir` so resolved
        // (canonical) sibling paths strip and compare cleanly; fall back to
        // lexical paths when a directory cannot be canonicalized.
        let bot_root = card_dir
            .parent()
            .and_then(Path::parent)
            .map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()))
            .unwrap_or_else(|| card_dir.to_path_buf());
        let card_dir = card_dir
            .canonicalize()
            .unwrap_or_else(|_| card_dir.to_path_buf());
        let mut pending = Vec::new();
        let mut queued = HashSet::new();
        for import_rel in sibling_js_imports(origin) {
            let key = (card_dir.clone(), import_rel);
            if queued.insert(key.clone()) {
                if queued.len() > MAX_PREPARATION_SIBLINGS {
                    return Err(sibling_count_error());
                }
                pending.push(key);
            }
        }
        Ok(Self {
            card_path: card_path.to_path_buf(),
            card_dir,
            bot_root,
            source_limit,
            source_bytes: origin.len(),
            pending,
            queued,
            seen: HashSet::new(),
            emitted: HashMap::new(),
            emitted_urls: HashSet::new(),
            nodes: Vec::new(),
            card_imports: Vec::new(),
        })
    }

    /// Process no more than one queued sibling source.
    pub(crate) fn step(&mut self) -> Result<bool, String> {
        let Some(key) = self.pending.pop() else {
            return Ok(false);
        };
        self.queued.remove(&key);
        if self.seen.insert(key.clone()) {
            let (importer_dir, import_rel) = key;
            self.visit(&importer_dir, import_rel)?;
        }
        Ok(true)
    }

    /// Read one newly seen sibling, or record that it names the card itself.
    fn visit(&mut self, importer_dir: &Path, import_rel: String) -> Result<(), String> {
        if self.seen.len() > MAX_PREPARATION_SIBLINGS {
            return Err(sibling_count_error());
        }
        let Some(path) = self.resolve_import_path(importer_dir, &import_rel) else {
            return Ok(());
        };
        let Some(url) = self.sibling_url(importer_dir, &import_rel, &path) else {
            return Ok(());
        };
        if same_path(&path, &self.card_path) {
            self.card_imports.push(import_rel);
            return Ok(());
        }
        // A curated rs2b0t data table an embedded shim already serves must stay
        // on the shim: the catalog copy's own imports (a geometry helper with no
        // shim, say) would not resolve, while the served shim is self-contained.
        if self.is_data_module(&import_rel, &path) && crate::shim::embedded_source(&url).is_some() {
            return Ok(());
        }
        if !self.emitted_urls.insert(url.clone()) {
            return Ok(());
        }
        if let Some(first_url) = self.emitted.get(&path) {
            let alias = format!("export * from '{first_url}';\n");
            self.nodes.push((import_rel, url, path, alias));
            return Ok(());
        }
        self.emitted.insert(path.clone(), url.clone());
        let origin_text = read_preparation_source(&path)
            .map_err(|error| format!("sibling {}: {error}", path.display()))?;
        self.charge_source(origin_text.len())?;
        let next_importer = path.parent().unwrap_or(&self.card_dir).to_path_buf();
        self.queue_dependencies(&next_importer, &origin_text)?;
        self.nodes.push((import_rel, url, path, origin_text));
        Ok(())
    }

    /// Resolve one import to its disk path. A curated data table resolves
    /// against `src/bot/`; a same-folder import (`./X.js`) or cross-folder
    /// scripts sibling (`../Folder/X.js`) resolves against the importer's own
    /// folder so cross-folder helpers find their own `./Y.js` dependencies.
    fn resolve_import_path(&self, importer_dir: &Path, import_rel: &str) -> Option<PathBuf> {
        if curated_data_module_rel(import_rel).is_some() {
            return resolve_sibling_path(&self.card_dir, import_rel);
        }
        if import_rel.starts_with("./") && self.is_data_dir(importer_dir) {
            return resolve_data_sibling_path(importer_dir, import_rel);
        }
        resolve_sibling_path(importer_dir, import_rel)
    }

    fn is_data_dir(&self, dir: &Path) -> bool {
        dir.starts_with(self.bot_root.join("data")) || dir.starts_with(self.bot_root.join("api"))
    }

    /// The synthetic module URL for a resolved sibling. A curated data module
    /// or a same-folder import inside a cross-folder scripts sibling maps to
    /// its position under `src/bot/`; card-folder `./` imports map under
    /// `/rs2b0t/bot/scripts/bot/`.
    fn sibling_url(&self, importer_dir: &Path, import_rel: &str, path: &Path) -> Option<String> {
        if self.is_data_module(import_rel, path) {
            return self.data_module_url(path);
        }
        if import_rel.starts_with("./") && importer_dir != self.card_dir {
            return self.data_module_url(path);
        }
        sibling_module_url(import_rel)
    }

    /// The synthetic URL of a resolved curated data module: its path under
    /// `src/bot/` with a `.js` leaf. `None` for a path outside `src/bot/`.
    fn data_module_url(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.bot_root).ok()?;
        let mut leaf = rel.to_string_lossy().replace('\\', "/");
        if let Some(stem) = leaf.strip_suffix(".ts") {
            leaf = format!("{stem}.js");
        }
        Some(format!("/rs2b0t/bot/{leaf}"))
    }

    /// Whether this import resolved to a curated data module: a curated data
    /// import, or a file under `src/bot/data` or `src/bot/api`.
    fn is_data_module(&self, import_rel: &str, path: &Path) -> bool {
        if curated_data_module_rel(import_rel).is_some() {
            return true;
        }
        path.starts_with(self.bot_root.join("data")) || path.starts_with(self.bot_root.join("api"))
    }

    fn charge_source(&mut self, len: usize) -> Result<(), String> {
        self.source_bytes = self
            .source_bytes
            .checked_add(len)
            .filter(|bytes| *bytes <= self.source_limit)
            .ok_or_else(source_limit_error)?;
        Ok(())
    }

    fn queue_dependencies(&mut self, importer_dir: &Path, origin_text: &str) -> Result<(), String> {
        for dependency in sibling_js_imports(origin_text) {
            let key = (importer_dir.to_path_buf(), dependency);
            if self.queued.insert(key.clone()) {
                if self.queued.len() + self.seen.len() > MAX_PREPARATION_SIBLINGS {
                    return Err(sibling_count_error());
                }
                self.pending.push(key);
            }
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Vec<PreparationSibling> {
        self.nodes
    }

    /// The nodes, and the relative imports that name the card itself.
    pub(super) fn finish_with_card_imports(self) -> (Vec<PreparationSibling>, Vec<String>) {
        (self.nodes, self.card_imports)
    }
}

#[cfg(test)]
mod tests;
