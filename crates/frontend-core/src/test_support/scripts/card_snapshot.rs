//! Loaded-card fixtures: the owned snapshot a JS card's facts survive in,
//! the standalone test library, and the load and Start helpers the live
//! walk tests drive.

#[cfg(feature = "js")]
use std::path::{Path, PathBuf};
#[cfg(feature = "js")]
use std::sync::Arc;

#[cfg(feature = "js")]
use serde_json::{Map, Value};

use crate::scripts::Scripts;
#[cfg(feature = "js")]
use crate::scripts::{CardSource, LoadShape, ScriptChoice};
use crate::session::OperatorSession;

#[cfg(feature = "js")]
/// Install the catalog-backed compiled cards without starting the V8 platform.
pub fn install_catalog_cards() {
    script_js::install_cards().expect("install canonical Sherlock card for front-end fixtures");
}

#[cfg(feature = "js")]
/// Open isolated local-state catalogue references beneath `root` (tests).
pub fn catalogue_references_at(root: &Path) -> Arc<dyn api::local_state::CatalogueReferenceStore> {
    host_play::local_state::LocalStateService::open_process(host_play::local_state::StateRoot::new(
        root.to_path_buf(),
    ))
    .catalogue_references()
}

#[cfg(feature = "js")]
/// A loaded card's owned facts: picker name, origin file, source, loader
/// shape, texts and identities. Unlike the borrowed `LoadedCard` view, the
/// snapshot stays usable across polls, Starts and reloads.
#[derive(Debug)]
pub struct LoadedCardSnapshot {
    name: String,
    description: String,
    schema: Vec<script::SettingDef>,
    path: PathBuf,
    source: CardSource,
    shape: LoadShape,
    origin: String,
    js: String,
    sha256: String,
    identity_id: String,
    identity_key: String,
    assignment: vault::ScriptAssignment,
}

#[cfg(feature = "js")]
impl LoadedCardSnapshot {
    fn snapshot(card: &script_js::JsCard) -> Self {
        Self {
            name: card.name.clone(),
            description: card.description.clone(),
            schema: card.settings_schema.clone(),
            path: card.path.clone(),
            source: CardSource::from_script(card.source),
            shape: LoadShape::from_script(card.shape()),
            origin: card.origin.clone(),
            js: card.js.clone(),
            sha256: card.sha256.clone(),
            identity_id: card.identity_id(),
            identity_key: card.identity_key(),
            assignment: card.assignment(),
        }
    }

    /// The picker name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Its settings schema as the panes read it.
    pub fn schema_ref(&self) -> crate::scripts::SchemaRef<'_> {
        crate::scripts::SchemaRef::from_script(&self.schema)
    }

    /// The origin file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Where the card came from.
    pub fn source(&self) -> CardSource {
        self.source
    }

    /// Its loader shape.
    pub fn shape(&self) -> LoadShape {
        self.shape
    }

    /// The raw origin text.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The prepared JavaScript a Start runs.
    pub fn js(&self) -> &str {
        &self.js
    }

    /// The origin text's SHA-256.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The picker identity (a file card's path, a catalog card's name).
    pub fn identity_id(&self) -> &str {
        &self.identity_id
    }

    /// The persistence identity key.
    pub fn identity_key(&self) -> &str {
        &self.identity_key
    }

    /// This card as a picker choice.
    pub fn choice(&self) -> ScriptChoice {
        ScriptChoice::loaded(self.source, &self.identity_id)
    }

    /// This card as a savable assignment.
    pub fn assignment(&self) -> super::Assignment {
        super::Assignment::from_assignment(self.assignment.clone())
    }
}

impl Scripts {
    #[cfg(feature = "js")]
    /// Load `path` and snapshot the owned card facts (tests).
    pub fn load_card(&mut self, path: &Path) -> Result<LoadedCardSnapshot, String> {
        self.js_mut()
            .load(path)
            .map(|card| LoadedCardSnapshot::snapshot(&card))
    }

    #[cfg(feature = "js")]
    /// Snapshot the library card `lookup` (tests).
    pub fn card_snapshot(&self, source: CardSource, lookup: &str) -> Option<LoadedCardSnapshot> {
        self.js()
            .get(source.to_script(), lookup)
            .map(LoadedCardSnapshot::snapshot)
    }

    #[cfg(feature = "js")]
    /// Ensure the catalog or file card is prepared (tests).
    pub fn ensure_card(&mut self, source: CardSource, name: &str) -> Result<(), String> {
        self.js_mut().ensure_js(source.to_script(), name)
    }

    #[cfg(feature = "js")]
    /// Whether the raw source changed since the card loaded (tests).
    pub fn raw_source_changed(&self, source: CardSource, name: &str) -> Result<bool, String> {
        self.js().raw_source_changed(source.to_script(), name)
    }

    #[cfg(feature = "js")]
    /// Register the rs2b0t catalog at `root` (tests). Synchronous: the
    /// transpile tests must not settle async work.
    pub fn register_catalog(&mut self, root: &Path) -> Result<usize, String> {
        self.js_mut().register_rs2b0t(root)
    }

    #[cfg(feature = "js")]
    /// Whether the cache already holds the entry object for `origin` read
    /// from `path` (tests).
    pub fn is_transpile_cached(&self, path: &Path, origin: &str) -> bool {
        self.js()
            .cache()
            .is_cached(script_js::CacheRole::Entry, path, origin.as_bytes())
    }

    #[cfg(feature = "js")]
    /// A recorded load failure's content fingerprint (tests).
    pub fn load_failure_fingerprint(&self, identity_key: &str) -> Option<String> {
        self.js()
            .load_failure(identity_key)
            .map(|failure| failure.fingerprint.clone())
    }
}

#[cfg(feature = "js")]
/// A standalone card library for tests that never open a session: same-stem
/// files in different directories stay distinct and content changes are
/// observable per file.
pub struct TestLibrary {
    library: script_js::JsLibrary,
}

#[cfg(feature = "js")]
impl TestLibrary {
    /// An empty library backed by `references` with its transpile cache below
    /// `cache_root` (tests).
    pub fn with_cache(
        references: Arc<dyn api::local_state::CatalogueReferenceStore>,
        cache_root: PathBuf,
    ) -> Self {
        Self {
            library: script_js::JsLibrary::with_cache(references, cache_root),
        }
    }

    /// Load `path` and snapshot the owned card facts (tests).
    pub fn load(&mut self, path: &Path) -> Result<LoadedCardSnapshot, String> {
        self.library
            .load(path)
            .map(|card| LoadedCardSnapshot::snapshot(&card))
    }

    /// Register the rs2b0t catalog at `root` (tests). Synchronous: the
    /// transpile tests must not settle async work.
    pub fn register_catalog(&mut self, root: &Path) -> Result<usize, String> {
        self.library.register_rs2b0t(root)
    }

    /// Ensure the catalog or file card is prepared (tests).
    pub fn ensure(&mut self, source: CardSource, name: &str) -> Result<(), String> {
        self.library.ensure_js(source.to_script(), name)
    }

    /// Whether the raw source changed since the card loaded (tests).
    pub fn raw_source_changed(&self, source: CardSource, name: &str) -> Result<bool, String> {
        self.library.raw_source_changed(source.to_script(), name)
    }
}

#[cfg(feature = "js")]
/// The in-tree live example `file_name`, if one is built in (tests).
pub fn live_example_path(file_name: &str) -> Option<PathBuf> {
    script_js::live_example_path(file_name)
}

#[cfg(feature = "js")]
/// The SHA-256 of raw origin bytes, as load failures record it (tests).
pub fn raw_content_fingerprint(card_path: &Path, origin: &str) -> String {
    script_js::raw_content_fingerprint(card_path, origin)
}

#[cfg(feature = "js")]
/// The banner a reload shows when nothing changed (tests).
pub fn nothing_changed_reload_message() -> &'static str {
    script::NOTHING_CHANGED_RELOAD
}

#[cfg(feature = "js")]
/// Prepare raw test `source` through the common origin check and require the
/// expected loader `shape`. A native source needs a manifest; `siblings` are
/// `(module URL, source)` pairs.
pub(crate) fn prepared_test_start(
    source: &str,
    shape: LoadShape,
    siblings: &[(String, String)],
) -> Result<(String, script_js::CheckedLoad), String> {
    let prepared = script_js::prepare_raw_origin_for_test("bot.js", source, siblings)
        .map_err(|refusal| refusal.to_string())?;
    if LoadShape::from_script(prepared.checked.shape()) != shape {
        return Err(format!(
            "origin prepared as {:?}, the test expects {shape:?}",
            prepared.checked.shape()
        ));
    }
    Ok((prepared.js, prepared.checked))
}

#[cfg(feature = "js")]
/// Start `source` JS on `name`'s slot with a frontend loader shape (tests):
/// the direct Play load the live walk tests drive. The raw source goes
/// through the common preparation first.
pub fn play_start_load<Io>(
    core: &OperatorSession<Io>,
    name: &str,
    source: String,
    shape: LoadShape,
    bag: Option<Map<String, Value>>,
    siblings: Vec<(String, String)>,
) -> Result<(), String> {
    let (js, checked) = prepared_test_start(&source, shape, &siblings)?;
    core.play_for_test()
        .ok_or_else(|| "Play disappeared".to_string())?
        .script_start_load(name, js, checked, bag, siblings)
}

/// Poll one Play Start without exposing native types to frontend tests.
/// `None` means preparation is pending. A terminal result is consumed once.
pub fn poll_play_start<Io>(core: &OperatorSession<Io>, name: &str) -> Option<Result<(), String>> {
    let Some(play) = core.play_for_test() else {
        return Some(Err("Play disappeared before Start settled".into()));
    };
    match play.script_poll_start(name) {
        script::StartPoll::Pending => None,
        script::StartPoll::Settled(script::StartOutcome::Ready) => Some(Ok(())),
        script::StartPoll::Settled(script::StartOutcome::Failed(reason)) => Some(Err(reason)),
        script::StartPoll::Settled(script::StartOutcome::Rejected(reason)) => {
            Some(Err(reason.to_string()))
        }
        script::StartPoll::Settled(script::StartOutcome::Cancelled) => {
            Some(Err("the Start was cancelled".into()))
        }
        script::StartPoll::NotOwed => Some(Err("the Start has no pending settlement".into())),
    }
}
