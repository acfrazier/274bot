#[cfg(any(feature = "js", feature = "luau"))]
use std::path::Path;

use serde_json::{Map, Value};

#[cfg(any(feature = "js", feature = "luau"))]
use crate::session::OperatorSession;

#[cfg(feature = "luau")]
use super::luau;
use super::Scripts;
#[cfg(feature = "js")]
use super::{CardSource, LoadedCard};
#[cfg(any(feature = "js", feature = "luau"))]
use super::{LoadFailureView, ScriptChoice};

impl Scripts {
    #[cfg(any(feature = "js", feature = "luau"))]
    /// Bind the root-wide settings service after the session opens its state root.
    pub(crate) fn bind_operator_settings<Io>(&mut self, core: &OperatorSession<Io>) {
        let Some(service) = core.local_state() else {
            self.operator_settings = None;
            return;
        };
        let settings = service.operator_script_settings();
        if let Err(error) = settings.readiness() {
            let text = error.to_string();
            self.operator_settings_error = Some(text.clone());
            self.show(text);
        }
        self.operator_settings = Some(settings);
    }

    #[cfg(feature = "luau")]
    pub(super) fn restore_luau_from_preferences<Io>(&mut self, core: &OperatorSession<Io>) {
        let Some(preferences) = core.preferences() else {
            self.luau.set_disabled();
            return;
        };
        if !crate::luau_prefs::enabled(&preferences) {
            self.luau.set_disabled();
            return;
        }
        let Ok(document) = preferences.document() else {
            self.luau.set_disabled();
            return;
        };
        self.luau.restore(document.get(luau::IMPORTS_KEY));
    }

    #[cfg(feature = "luau")]
    pub(super) fn refresh_luau_enabled<Io>(&mut self, core: &OperatorSession<Io>) {
        let enabled = core
            .preferences()
            .is_some_and(|preferences| crate::luau_prefs::enabled(&preferences));
        if enabled && !self.luau.enabled() {
            self.restore_luau_from_preferences(core);
        } else if !enabled {
            self.luau.set_disabled();
            self.refuse_disabled_luau_starts();
        }
    }

    #[cfg(all(feature = "js", any(test, feature = "test-support")))]
    fn wait_operator_settings_ready_for_test(
        settings: &host_play::local_state::OperatorScriptSettings,
    ) -> Result<(), String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match settings.readiness() {
                Ok(true) => return Ok(()),
                Ok(false) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Ok(false) => {
                    return Err("operator script settings did not finish loading within 5s".into());
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    #[cfg(all(feature = "js", any(test, feature = "test-support")))]
    pub(crate) fn set_operator_value_for_test(
        &self,
        source: script::ScriptSource,
        name: &str,
        id: &str,
        value: Value,
    ) -> Result<(), String> {
        let settings = self
            .operator_settings
            .as_ref()
            .ok_or_else(|| "operator script settings are unavailable".to_string())?;
        Self::wait_operator_settings_ready_for_test(settings)?;
        settings
            .set_value(source, name, id, value)
            .map_err(|error| error.to_string())?
            .wait(std::time::Duration::from_secs(5))
            .map_err(|error| error.to_string())
    }

    #[cfg(all(feature = "js", any(test, feature = "test-support")))]
    pub(crate) fn operator_overrides_for_test(
        &self,
        source: script::ScriptSource,
        name: &str,
    ) -> Map<String, Value> {
        self.operator_settings
            .as_ref()
            .map_or_else(Map::new, |settings| {
                let _ = Self::wait_operator_settings_ready_for_test(settings);
                settings.overrides(source, name)
            })
    }

    #[cfg(feature = "js")]
    pub(super) fn operator_settings_loading(&self) -> bool {
        self.operator_settings
            .as_ref()
            .is_some_and(|settings| matches!(settings.readiness(), Ok(false)))
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(super) fn operator_settings_ready(&self) -> Result<(), String> {
        match self.operator_settings.as_ref() {
            Some(settings) => match settings.readiness() {
                Ok(true) => Ok(()),
                Ok(false) => Err("operator script settings are still loading".into()),
                Err(error) => Err(error.to_string()),
            },
            None => Ok(()),
        }
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub(super) fn poll_operator_settings(&mut self) {
        let Some(settings) = self.operator_settings.as_ref() else {
            return;
        };
        let readiness = settings.readiness();
        match readiness {
            Ok(true) => self.operator_settings_error = None,
            Ok(false) => {}
            Err(error) => {
                let text = error.to_string();
                if self.operator_settings_error.as_deref() != Some(&text) {
                    self.operator_settings_error = Some(text.clone());
                    self.show(text);
                }
            }
        }
    }

    #[cfg(feature = "js")]
    /// The card library, inside this crate.
    pub(crate) fn library(&self) -> &script_js::JsLibrary {
        &self.js
    }

    #[cfg(feature = "js")]
    /// The card library.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn js(&self) -> &script_js::JsLibrary {
        &self.js
    }

    #[cfg(feature = "js")]
    /// The card library, for load/transpile.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn js_mut(&mut self) -> &mut script_js::JsLibrary {
        &mut self.js
    }

    #[cfg(feature = "js")]
    /// Replace the card library (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_js(&mut self, js: script_js::JsLibrary) {
        self.stored_catalog_root = js.references().saved_root();
        self.stored_catalog_deferred = js.references().import_deferred();
        self.pending_catalog_deferred_save = None;
        self.pending_file_cards_persist = None;
        self.js = js;
    }

    #[cfg(feature = "js")]
    /// Use a fresh card library with its transpile cache under `cache_root`
    /// (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn use_library_at(
        &mut self,
        references: std::sync::Arc<dyn api::local_state::CatalogueReferenceStore>,
        cache_root: std::path::PathBuf,
    ) {
        self.set_js(script_js::JsLibrary::with_cache(references, cache_root));
    }

    #[cfg(feature = "js")]
    /// The loaded card `name` (a File card's lookup is its path).
    pub fn card(&self, source: CardSource, name: &str) -> Option<LoadedCard<'_>> {
        self.js.get(source.to_script(), name).map(LoadedCard::new)
    }

    #[cfg(feature = "js")]
    /// Every loaded card, in library order.
    pub fn cards(&self) -> impl ExactSizeIterator<Item = LoadedCard<'_>> + '_ {
        self.js.cards().iter().map(LoadedCard::new)
    }

    #[cfg(feature = "js")]
    /// Whether the library holds any card from `source`.
    pub fn has_cards_from(&self, source: CardSource) -> bool {
        let source = source.to_script();
        self.js.cards().iter().any(|card| card.source == source)
    }

    #[cfg(feature = "js")]
    /// The recorded load failure for a card identity key.
    pub fn load_failure(&self, identity_key: &str) -> Option<LoadFailureView<'_>> {
        self.js.load_failure(identity_key).map(LoadFailureView::new)
    }

    #[cfg(feature = "js")]
    /// Every recorded load failure.
    pub fn load_failures(&self) -> impl Iterator<Item = LoadFailureView<'_>> + '_ {
        self.js
            .load_failures()
            .into_iter()
            .map(LoadFailureView::new)
    }

    #[cfg(feature = "js")]
    /// How many load failures are recorded.
    pub fn load_failure_count(&self) -> usize {
        self.js.load_failure_count()
    }

    #[cfg(feature = "js")]
    /// The recorded load failures as named, copyable lines.
    pub fn named_failure_output(&self) -> String {
        self.js.named_failure_output()
    }

    #[cfg(feature = "js")]
    /// Loaded cards whose JavaScript is not yet prepared, by lookup.
    pub fn cards_needing_transpile(&self) -> Vec<(CardSource, String)> {
        self.js
            .cards_needing_transpile()
            .into_iter()
            .map(|(source, name)| (CardSource::from_script(source), name))
            .collect()
    }

    #[cfg(feature = "js")]
    /// Whether a loaded card's JavaScript is prepared.
    pub fn card_is_prepared(&self, source: CardSource, name: &str) -> bool {
        self.js.js_is_ready(source.to_script(), name)
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// Load a file through its runtime-specific path and return its exact picker identity.
    pub(crate) fn load_file_choice<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        path: &Path,
    ) -> Result<ScriptChoice, String> {
        #[cfg(not(feature = "luau"))]
        let _ = core;
        let is_luau = path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("luau"));
        if is_luau {
            #[cfg(feature = "luau")]
            {
                return self.load_luau_file(core, path);
            }
            #[cfg(not(feature = "luau"))]
            {
                return Err("this build does not include the Luau runtime".into());
            }
        }
        #[cfg(feature = "js")]
        {
            self.load_file(path).map(|card| card.choice())
        }
        #[cfg(not(feature = "js"))]
        {
            let _ = (core, path);
            Err("this build does not include the JavaScript runtime".into())
        }
    }

    #[cfg(feature = "luau")]
    fn load_luau_file<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        path: &Path,
    ) -> Result<ScriptChoice, String> {
        if !core
            .preferences()
            .is_some_and(|preferences| crate::luau_prefs::enabled(&preferences))
        {
            return Err(crate::luau_prefs::DISABLED_REFUSAL.to_owned());
        }
        if !self.luau.enabled() {
            self.restore_luau_from_preferences(core);
        }
        let file = match self.luau.read_file(path) {
            Ok(file) => file,
            Err(failure) => {
                #[cfg(feature = "js")]
                {
                    self.last_refused_load = None;
                }
                return Err(failure.named_line());
            }
        };
        #[cfg(feature = "js")]
        {
            self.last_refused_load = None;
        }
        let card = file.card();
        let identity = card.identity_id();
        self.persist_luau_import(core, &identity)?;
        self.luau.register(card);
        Ok(ScriptChoice::luau(identity))
    }

    #[cfg(feature = "luau")]
    fn persist_luau_import<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        identity: &str,
    ) -> Result<(), String> {
        let preferences = core
            .preferences()
            .ok_or_else(|| "operator preferences are unavailable".to_string())?;
        let document = preferences.document().map_err(|error| error.to_string())?;
        let mut imports = document
            .get(luau::IMPORTS_KEY)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !self.luau_import_updates.is_empty() {
            self.merge_pending_imports(&mut imports);
        }
        if imports.iter().any(|value| value.as_str() == Some(identity)) {
            return Ok(());
        }
        imports.push(Value::String(identity.to_owned()));
        let patch = crate::prefs::PreferencePatch::set(luau::IMPORTS_KEY, Value::Array(imports))
            .map_err(|error| error.to_string())?;
        match preferences
            .begin_patch(patch)
            .map_err(|error| error.to_string())?
        {
            crate::prefs::Update::Durable => {}
            crate::prefs::Update::Queued(update) => self.luau_import_updates.push(update),
        }
        Ok(())
    }

    #[cfg(feature = "luau")]
    fn merge_pending_imports(&self, imports: &mut Vec<Value>) {
        for card in self.luau.visible_cards() {
            let path = card.path().to_string_lossy();
            if !imports
                .iter()
                .any(|value| value.as_str() == Some(path.as_ref()))
            {
                imports.push(Value::String(path.into_owned()));
            }
        }
    }

    #[cfg(feature = "luau")]
    pub(super) fn poll_luau_import_updates(&mut self) {
        let mut failure = None;
        self.luau_import_updates
            .retain_mut(|update| match update.poll() {
                Some(Ok(())) => false,
                Some(Err(error)) => {
                    failure = Some(error.to_string());
                    false
                }
                None => true,
            });
        if let Some(error) = failure {
            self.show(format!("Luau imports could not be saved: {error}"));
        }
    }

    #[cfg(feature = "js")]
    /// Load a local JS/TS file into the library and persist the store, returning the
    /// card. A refused Load stays reachable via [`Self::latest_load_refusal`] until a
    /// later Load of the file succeeds.
    pub(crate) fn load_file(&mut self, path: &Path) -> Result<LoadedCard<'_>, String> {
        let card = match self.js.load_in_memory(path) {
            Ok(card) => card,
            Err(error) => {
                #[cfg(feature = "luau")]
                self.luau.clear_refusal();
                self.last_refused_load = Some(path.to_path_buf());
                return Err(error);
            }
        };
        self.last_refused_load = None;
        #[cfg(feature = "luau")]
        self.luau.clear_refusal();
        self.queue_file_cards_persist(None);
        let lookup = card.identity_id();
        self.js
            .get(card.source, &lookup)
            .map(LoadedCard::new)
            .ok_or_else(|| format!("loaded card {lookup} is missing from the library"))
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    /// The most recent manifest or load refusal, for detail surfaces in both
    /// front ends. A later successful load clears the corresponding refusal.
    pub fn latest_load_refusal(&self) -> Option<LoadFailureView<'_>> {
        #[cfg(feature = "js")]
        if let Some(refused) = self.last_refused_load.as_deref() {
            let refused = refused.to_string_lossy();
            if let Some(failure) = self.js.load_failures().into_iter().find(|failure| {
                failure.identity_key.starts_with("file:")
                    && script::identity::paths_match(&refused, &failure.path)
            }) {
                return Some(LoadFailureView::new(failure));
            }
        }
        #[cfg(feature = "luau")]
        if let Some(failure) = self.luau.last_refusal() {
            return Some(LoadFailureView::new_luau(failure));
        }
        None
    }

    #[cfg(feature = "js")]
    /// Load one exact in-tree example and return its canonical File-card identity.
    pub fn load_live_example_identity(&mut self, file_name: &str) -> Result<String, String> {
        let path = script_js::live_example_path(file_name)
            .ok_or_else(|| format!("no in-tree example {file_name}"))?;
        let loaded = self
            .js
            .load(&path)
            .map_err(|error| format!("load {file_name}: {error}"))?;
        let identity = loaded.identity_id();
        self.js
            .get(script::ScriptSource::File, &identity)
            .map(|_| identity.clone())
            .ok_or_else(|| format!("file example {file_name} missing after identity load"))
    }

    #[cfg(feature = "js")]
    /// Same-folder `./Foo.js` sibling modules a loaded card imports, read
    /// for an isolate Start.
    pub fn card_siblings(
        &self,
        source: CardSource,
        lookup: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let card = self
            .js
            .get(source.to_script(), lookup)
            .ok_or_else(|| format!("unavailable: {lookup}"))?;
        host_play::live_start::card_siblings(&self.js, card)
    }

    /// Disjoint library, operator settings handle and inject bag for live Start.
    #[cfg(all(feature = "js", feature = "live-harness"))]
    pub(crate) fn live_start_parts(
        &mut self,
    ) -> (
        &mut script_js::JsLibrary,
        Option<&host_play::local_state::OperatorScriptSettings>,
        Option<&Map<String, Value>>,
    ) {
        (
            &mut self.js,
            self.operator_settings.as_ref(),
            self.inject.as_ref(),
        )
    }

    /// Set the scenario/live inject bag.
    pub fn set_inject(&mut self, inject: Option<Map<String, Value>>) {
        self.inject = inject;
    }

    #[cfg(feature = "js")]
    /// Fail the replacement Start for this profile (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_fail_reload_start_for(&mut self, profile: Option<String>) {
        self.fail_reload_start_for = profile;
    }
}
