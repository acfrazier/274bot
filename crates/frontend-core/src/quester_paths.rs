//! Durable operator configuration for optional Quester v2 quest folder overrides.

use nav_planner::contract::NavLease;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::prefs::{PreferenceError, PreferencePatch, UiPreferences};
use host_play::local_state::Update;

/// Shared settings label used by panel and TUI.
pub const LOAD_PATHS_LABEL: &str = "Load quest Paths from folder";
/// Shared explicit reload label used by panel and TUI.
pub const RELOAD_PATHS_LABEL: &str = "Reload Paths";
/// Heading for the Path-folder settings, which apply to every bot.
pub const QUEST_PATHS_HEADING: &str = "Quest Paths (all bots)";
/// The Quester settings heading that the Path-folder settings sit under.
pub const QUESTER_HEADING: &str = "Quester";

static REGISTRY_REVISION: AtomicU64 = AtomicU64::new(1);

/// Current Quester quest-source revision for UI caches.
pub(crate) fn quester_registry_revision() -> u64 {
    REGISTRY_REVISION.load(Ordering::Acquire)
}

/// Persisted host-wide folder source for optional Quester v2 JSON overrides.
#[derive(Debug, PartialEq, Eq)]
pub struct QuesterPathsView {
    enabled: bool,
    folder: PathBuf,
}

impl Default for QuesterPathsView {
    fn default() -> Self {
        Self {
            enabled: false,
            folder: script::bot_file("quester/paths/289"),
        }
    }
}

impl QuesterPathsView {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn set_folder(&mut self, folder: PathBuf) {
        self.folder = folder;
    }

    pub fn new(enabled: bool, folder: PathBuf) -> Self {
        Self { enabled, folder }
    }

    fn read(preferences: &UiPreferences) -> Self {
        match preferences.document() {
            Ok(document) => Self::read_document(&document),
            Err(_) => Self::default(),
        }
    }

    pub(crate) fn read_document(document: &serde_json::Map<String, serde_json::Value>) -> Self {
        let Some(settings) = document
            .get("quester_paths")
            .and_then(serde_json::Value::as_object)
        else {
            return Self::default();
        };
        Self {
            enabled: settings
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            folder: settings
                .get("folder")
                .and_then(serde_json::Value::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| Self::default().folder),
        }
    }

    fn persist_changed(
        preferences: &UiPreferences,
        before: &Self,
        after: &Self,
    ) -> Result<Update, PreferenceError> {
        let enabled_changed = before.enabled != after.enabled;
        let folder_changed = before.folder != after.folder;
        if !enabled_changed && !folder_changed {
            return Ok(Update::Durable);
        }
        let mut patch = PreferencePatch::default();
        if enabled_changed {
            patch.set_member(
                &["quester_paths", "enabled"],
                Some(serde_json::Value::Bool(after.enabled)),
            )?;
        }
        if folder_changed {
            patch.set_member(
                &["quester_paths", "folder"],
                Some(serde_json::Value::String(
                    after.folder.to_string_lossy().into_owned(),
                )),
            )?;
        }
        preferences.begin_patch(patch)
    }
}

/// Owns the shared Quester folder-override settings and notice state for both front ends.
#[derive(Default)]
pub struct QuesterPathsController {
    settings: QuesterPathsView,
    notice: Option<Result<Arc<str>, Arc<str>>>,
    settled_reload: Option<(api::identity::RequestId, Result<(), String>)>,
}

/// Why an explicit Reload Paths was not started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReloadRefused {
    #[error("a Path reload is already running")]
    Running,
    #[error("load a profile before reloading quest Paths")]
    NoGameData,
    #[error("wait for the navigation map before reloading quest Paths")]
    NoNavData,
}

impl QuesterPathsController {
    pub fn restore(&mut self, preferences: &UiPreferences) {
        self.settings = QuesterPathsView::read(preferences);
        self.notice = None;
    }

    pub fn settings(&self) -> &QuesterPathsView {
        &self.settings
    }

    pub(crate) fn submit_changed(
        preferences: &UiPreferences,
        before: &QuesterPathsView,
        after: &QuesterPathsView,
    ) -> Result<Update, PreferenceError> {
        QuesterPathsView::persist_changed(preferences, before, after)
    }

    pub(crate) fn apply_unsaved(&mut self, after: &QuesterPathsView) {
        if after == &self.settings {
            return;
        }
        self.settings.enabled = after.enabled;
        self.settings.folder.clone_from(&after.folder);
        REGISTRY_REVISION.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn adopt_durable(&mut self, durable: QuesterPathsView, first: bool) {
        if !first && durable == self.settings {
            return;
        }
        self.settings = durable;
        REGISTRY_REVISION.fetch_add(1, Ordering::AcqRel);
        if first {
            self.notice = None;
        }
    }

    pub(crate) fn request_reload_for(
        &mut self,
        request: api::identity::RequestId,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
        _nav: Option<NavLease>,
    ) -> Result<(), ReloadRefused> {
        if selected.is_none() {
            self.set_notice(Err(Arc::from(
                "Load a profile before reloading quest Paths.",
            )));
            return Err(ReloadRefused::NoGameData);
        }
        REGISTRY_REVISION.fetch_add(1, Ordering::AcqRel);
        if self.settings.enabled && !self.settings.folder.is_dir() {
            let msg = format!(
                "Path reload failed: folder not found ({})",
                self.settings.folder.display()
            );
            self.set_notice(Err(Arc::from(msg.as_str())));
            self.settled_reload = Some((request, Err(msg)));
            return Ok(());
        }
        let count = script::quester_v2::registry::bundled_quest_list().len();
        self.set_notice(Ok(Arc::from(format!(
            "Quester v2 ready ({count} bundled quests)."
        ))));
        self.settled_reload = Some((request, Ok(())));
        Ok(())
    }

    pub(crate) fn take_settled_reload(
        &mut self,
    ) -> Option<(api::identity::RequestId, Result<(), String>)> {
        self.settled_reload.take()
    }

    pub(crate) fn needs_navigation(&self) -> bool {
        false
    }

    pub fn advance(
        &mut self,
        _selected: Option<Arc<api::game_data::SelectedGameData>>,
        _nav: Option<NavLease>,
    ) {
    }

    pub fn is_running(&self) -> bool {
        self.settled_reload.is_some()
    }

    pub fn notice(&self) -> Option<&Result<Arc<str>, Arc<str>>> {
        self.notice.as_ref()
    }

    pub fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|notice| match notice {
            Ok(message) | Err(message) => message.as_ref(),
        })
    }

    pub fn notice_is_error(&self) -> bool {
        matches!(self.notice, Some(Err(_)))
    }

    pub(crate) fn clear_notice(&mut self) {
        self.notice = None;
    }

    fn set_notice(&mut self, notice: Result<Arc<str>, Arc<str>>) {
        let (level, message) = match &notice {
            Ok(message) => (crate::log::Level::Info, message.as_ref()),
            Err(message) => (crate::log::Level::Error, message.as_ref()),
        };
        crate::log::global().process_line(crate::log::Source::Host, level, message);
        self.notice = Some(notice);
    }
}
