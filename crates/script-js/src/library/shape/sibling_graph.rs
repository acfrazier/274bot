//! The same-folder and scripts-sibling modules one bot source imports, walked
//! one node at a time under the source and count bounds.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::resolve::{resolve_sibling_path, same_path};
use super::scan::sibling_js_imports;
use super::specifiers::sibling_module_url;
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
    source_limit: usize,
    source_bytes: usize,
    pending: Vec<String>,
    queued: HashSet<String>,
    seen: HashSet<String>,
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
        let mut pending = Vec::new();
        let mut queued = HashSet::new();
        for import_rel in sibling_js_imports(origin) {
            if queued.insert(import_rel.clone()) {
                if queued.len() > MAX_PREPARATION_SIBLINGS {
                    return Err(sibling_count_error());
                }
                pending.push(import_rel);
            }
        }
        Ok(Self {
            card_path: card_path.to_path_buf(),
            card_dir: card_dir.to_path_buf(),
            source_limit,
            source_bytes: origin.len(),
            pending,
            queued,
            seen: HashSet::new(),
            nodes: Vec::new(),
            card_imports: Vec::new(),
        })
    }

    /// Process no more than one queued sibling source.
    pub(crate) fn step(&mut self) -> Result<bool, String> {
        let Some(import_rel) = self.pending.pop() else {
            return Ok(false);
        };
        self.queued.remove(&import_rel);
        if self.seen.insert(import_rel.clone()) {
            self.visit(import_rel)?;
        }
        Ok(true)
    }

    /// Read one newly seen sibling, or record that it names the card itself.
    fn visit(&mut self, import_rel: String) -> Result<(), String> {
        if self.seen.len() > MAX_PREPARATION_SIBLINGS {
            return Err(sibling_count_error());
        }
        let Some(url) = sibling_module_url(&import_rel) else {
            return Ok(());
        };
        let Some(path) = resolve_sibling_path(&self.card_dir, &import_rel) else {
            return Ok(());
        };
        if same_path(&path, &self.card_path) {
            self.card_imports.push(import_rel);
            return Ok(());
        }
        let origin_text = read_preparation_source(&path)
            .map_err(|error| format!("sibling {}: {error}", path.display()))?;
        self.charge_source(origin_text.len())?;
        self.queue_dependencies(&origin_text)?;
        self.nodes.push((import_rel, url, path, origin_text));
        Ok(())
    }

    fn charge_source(&mut self, len: usize) -> Result<(), String> {
        self.source_bytes = self
            .source_bytes
            .checked_add(len)
            .filter(|bytes| *bytes <= self.source_limit)
            .ok_or_else(source_limit_error)?;
        Ok(())
    }

    fn queue_dependencies(&mut self, origin_text: &str) -> Result<(), String> {
        for dependency in sibling_js_imports(origin_text) {
            if self.queued.insert(dependency.clone()) {
                if self.queued.len() + self.seen.len() > MAX_PREPARATION_SIBLINGS {
                    return Err(sibling_count_error());
                }
                self.pending.push(dependency);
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
