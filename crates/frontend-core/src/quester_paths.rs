//! Durable operator configuration and asynchronous reload for Quester Paths.

use api::identity::{Scope, WorkIdentity};
use nav_planner::contract::NavLease;
use std::path::{Path, PathBuf};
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

/// Persisted host-wide folder source for the Quester Path registry.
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
    /// Whether Paths load from the configured folder.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Set whether Paths load from the configured folder.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// The configured Path folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Replace the configured Path folder.
    pub fn set_folder(&mut self, folder: PathBuf) {
        self.folder = folder;
    }

    /// A Path-folder view for a form draft or a persist.
    pub fn new(enabled: bool, folder: PathBuf) -> Self {
        Self { enabled, folder }
    }

    /// Read the host-wide settings object without touching any Path files.
    fn read(preferences: &UiPreferences) -> Self {
        match preferences.document() {
            Ok(document) => Self::read_document(&document),
            Err(_) => Self::default(),
        }
    }

    /// The host-wide settings a preference document holds (the defaults
    /// for a member that is absent or the wrong type).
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

    /// Write only fields changed by this editor through the shared
    /// preferences. A write still queued when the bounded wait ends comes
    /// back [`Update::Queued`].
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

    /// Apply the durable source to the process-wide registry configuration.
    fn apply(&self) {
        script::quester::registry::set_source(script::quester::registry::FolderSource {
            enabled: self.enabled,
            folder: self.folder.clone(),
        });
    }
}

enum ReloadValue {
    Prepared(script::quester::registry::PreparedRegistry),
}

struct PendingReload {
    selected: Arc<api::game_data::SelectedGameData>,
    source: script::quester::registry::FolderSource,
    nav: Option<NavLease>,
}

/// Non-blocking owner for one Path-registry reload. Only a consumed
/// WorkAdmission terminal may publish the current snapshot.
#[derive(Default)]
struct ReloadPaths {
    worker: Option<script::preparation::PreparedTask<Result<ReloadValue, String>>>,
    pending: Option<PendingReload>,
    current: Option<WorkIdentity>,
    revision: u64,
}
impl ReloadPaths {
    fn start(
        &mut self,
        selected: Arc<api::game_data::SelectedGameData>,
        source: script::quester::registry::FolderSource,
        nav: Option<NavLease>,
    ) -> Result<(), String> {
        if self.is_running() {
            return Err("a Path reload is already running".into());
        }
        let pending = PendingReload {
            selected,
            source,
            nav,
        };
        match self.submit(&pending) {
            Ok(()) => Ok(()),
            Err(SubmissionError::Full) => {
                self.pending = Some(pending);
                Ok(())
            }
            Err(SubmissionError::Failed(error)) => Err(error),
        }
    }

    fn retry_pending(&mut self) -> Result<(), String> {
        let Some(pending) = self.pending.take() else {
            return Ok(());
        };
        match self.submit(&pending) {
            Ok(()) => Ok(()),
            Err(SubmissionError::Full) => {
                self.pending = Some(pending);
                Ok(())
            }
            Err(SubmissionError::Failed(error)) => Err(error),
        }
    }

    fn submit(&mut self, pending: &PendingReload) -> Result<(), SubmissionError> {
        let (revision, input) = admit_folder_reload(self.revision, &pending.source)?;
        let worker = submit_folder_reload(input, pending)?;
        self.current = Some(worker.identity());
        self.worker = Some(worker);
        self.revision = revision;
        Ok(())
    }

    /// Take a completed summary or error without blocking the UI/pump.
    fn poll(&mut self) -> Option<Result<Arc<str>, String>> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        let worker = self.worker.take().expect("finished Path preparation");
        let completed = worker.identity();
        let current = self.current.take().expect("current Path preparation");
        let result = worker
            .join()
            .map_err(|error| format!("Path reload worker: {error}"))
            .and_then(|result| result)
            .and_then(|value| match value {
                ReloadValue::Prepared(candidate) => finish_prepared(candidate, completed, current),
            });
        Some(result)
    }

    fn is_running(&self) -> bool {
        self.worker.is_some() || self.pending.is_some()
    }
}

/// Advance the family revision and admit the bounded settings tree and
/// the folder registry's retained documents a Path reload carries.
fn admit_folder_reload(
    revision: u64,
    source: &script::quester::registry::FolderSource,
) -> Result<(u64, script::preparation::PreparationInput), SubmissionError> {
    let revision = revision
        .checked_add(1)
        .ok_or_else(|| SubmissionError::Failed("Path reload revision exhausted".into()))?;
    let settings =
        script::preparation::PreparationInput::new(revision, 0, 0, 0).map_err(|error| {
            SubmissionError::Failed(format!("could not admit Path reload settings: {error}"))
        })?;
    let input =
        script::preparation::PreparationInput::for_quester_folder(revision, settings, source)
            .map_err(|error| {
                SubmissionError::Failed(format!("could not admit Path reload: {error}"))
            })?;
    Ok((revision, input))
}

/// Submit one folder-sourced Path reload to the shared worker.
fn submit_folder_reload(
    input: script::preparation::PreparationInput,
    pending: &PendingReload,
) -> Result<script::preparation::PreparedTask<Result<ReloadValue, String>>, SubmissionError> {
    let mut folder = FolderReload {
        selected: Arc::clone(&pending.selected),
        source: Some(pending.source.clone()),
        nav: pending.nav.clone(),
        preparation: None,
        actions: 0,
    };
    script::preparation::submit_cooperative(
        script::preparation::PreparationKind::Catalogue,
        Scope::Process,
        input,
        move |context| folder.step(context),
    )
    .map_err(|error| match error {
        script::preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full) => {
            SubmissionError::Full
        }
        error => SubmissionError::Failed(format!("could not start Path reload: {error}")),
    })
}

/// The owned state of one cooperative Path-registry reload: the selected
/// game data, the folder source and navigation its first step consumes, the
/// registry it builds step by step, and its bounded action count.
struct FolderReload {
    selected: Arc<api::game_data::SelectedGameData>,
    source: Option<script::quester::registry::FolderSource>,
    nav: Option<NavLease>,
    preparation: Option<script::quester::registry::RegistryPreparation<'static>>,
    actions: u32,
}

impl FolderReload {
    fn step(
        &mut self,
        context: &mut api::selected::FamilyPreparation,
    ) -> script::preparation::CooperativePreparationStep<Result<ReloadValue, String>> {
        use script::preparation::CooperativePreparationStep as Step;
        use script::quester::registry::RegistryPreparation;

        self.actions = self
            .actions
            .checked_add(1)
            .expect("bounded folder action count");
        if self.preparation.is_none() {
            let source = self.source.take().expect("first registry initialization");
            let selected = Arc::clone(&self.selected);
            let nav = self.nav.take();
            match RegistryPreparation::from_source_without_catalog(source, selected, nav) {
                Ok(candidate) => self.preparation = Some(candidate),
                Err(error) => {
                    return Step::Complete {
                        output: Err(compile_error_message(&error)),
                        completed: self.actions,
                        total: Some(self.actions),
                    };
                }
            }
        }
        let candidate = self.preparation.as_mut().expect("registry initialized");
        let result = match candidate.step(context) {
            Ok(Some(candidate)) => Some(Ok(ReloadValue::Prepared(candidate))),
            Ok(None) => None,
            Err(error) => Some(Err(compile_error_message(&error))),
        };
        match result {
            Some(output) => Step::Complete {
                output,
                completed: self.actions,
                total: Some(self.actions),
            },
            None => Step::Continue {
                completed: self.actions,
                total: None,
            },
        }
    }
}

/// Commit the prepared registry and build the reload summary line.
fn finish_prepared(
    candidate: script::quester::registry::PreparedRegistry,
    completed: WorkIdentity,
    current: WorkIdentity,
) -> Result<Arc<str>, String> {
    let registry = script::quester::registry::commit_snapshot(candidate, completed, current)
        .map_err(|error| compile_error_message(&error))?;
    Ok(registry.report().cloned().unwrap_or_else(|| {
        Arc::from(format!(
            "Reload Paths: bundled release registry active ({} rows)",
            registry.rows().len()
        ))
    }))
}

enum SubmissionError {
    Full,
    Failed(String),
}

/// Owns the shared settings, reload lifecycle, notice state and user-facing
/// messages for both front ends.
#[derive(Default)]
pub struct QuesterPathsController {
    settings: QuesterPathsView,
    reload: ReloadPaths,
    notice: Option<Result<Arc<str>, Arc<str>>>,
    reload_when_ready: bool,
    /// A changed source asked for a reload before any game data was
    /// supplied: [`Self::advance`] says so once.
    profile_notice_due: bool,
    /// The `ReloadQuesterPaths` command the running reload answers.
    reload_request: Option<api::identity::RequestId>,
    /// That command's outcome, once the reload finished, until the
    /// session settles it.
    settled_reload: Option<(api::identity::RequestId, Result<(), String>)>,
}

/// Why an explicit Reload Paths was not started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReloadRefused {
    /// A reload is already running.
    #[error("a Path reload is already running")]
    Running,
    /// No profile's game data is loaded yet.
    #[error("load a profile before reloading quest Paths")]
    NoGameData,
    /// The selected navigation catalog is not loaded yet.
    #[error("wait for the navigation map before reloading quest Paths")]
    NoNavData,
}

impl QuesterPathsController {
    /// Restore and apply saved settings. An enabled source is reloaded the
    /// first time selected game data is supplied to [`Self::advance`].
    pub fn restore(&mut self, preferences: &UiPreferences) {
        self.settings = QuesterPathsView::read(preferences);
        self.settings.apply();
        self.reload_when_ready = self.settings.enabled;
        self.notice = None;
    }

    pub fn settings(&self) -> &QuesterPathsView {
        &self.settings
    }

    /// Submit the source members that differ between `before` (the source
    /// the last accepted write asked for, or the active one) and `after`.
    /// Nothing is applied here: the source takes effect when the write is
    /// durable ([`Self::adopt_durable`]), and a failed write leaves the prior
    /// source active.
    pub(crate) fn submit_changed(
        preferences: &UiPreferences,
        before: &QuesterPathsView,
        after: &QuesterPathsView,
    ) -> Result<Update, PreferenceError> {
        QuesterPathsView::persist_changed(preferences, before, after)
    }

    /// Apply and reload `after` at once without saving it (a live harness
    /// run, whose source is never the operator's).
    pub(crate) fn apply_unsaved(&mut self, after: &QuesterPathsView) {
        if after == &self.settings {
            return;
        }
        self.settings.enabled = after.enabled;
        self.settings.folder.clone_from(&after.folder);
        self.settings.apply();
        self.reload_when_ready = true;
        self.profile_notice_due = true;
    }

    /// Follow the durable source: apply it to the process registry and
    /// reload it when it differs from the active one. The first adoption
    /// is the restore at startup (an enabled source reloads once game data
    /// is supplied to [`Self::advance`]).
    pub(crate) fn adopt_durable(&mut self, durable: QuesterPathsView, first: bool) {
        if !first && durable == self.settings {
            return;
        }
        self.settings = durable;
        self.settings.apply();
        if first {
            self.reload_when_ready = self.settings.enabled;
            self.notice = None;
        } else {
            self.reload_when_ready = true;
            self.profile_notice_due = true;
        }
    }

    /// Handle an explicit Reload Paths action (`ReloadQuesterPaths`
    /// `request`): its outcome is kept for [`Self::take_settled_reload`].
    pub(crate) fn request_reload_for(
        &mut self,
        request: api::identity::RequestId,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
        nav: Option<NavLease>,
    ) -> Result<(), ReloadRefused> {
        if self.reload.is_running() {
            self.set_notice(Ok(Arc::from("A Path reload is already running.")));
            Err(ReloadRefused::Running)
        } else if selected.is_some() && self.settings.enabled && nav.is_none() {
            self.set_notice(Err(Arc::from(
                "Wait for the navigation map before reloading quest Paths.",
            )));
            Err(ReloadRefused::NoNavData)
        } else if let Some(selected) = selected {
            self.reload_when_ready = false;
            self.start_reload(selected, nav);
            if self.reload.is_running() || self.reload.pending.is_some() {
                self.reload_request = Some(request);
            } else {
                let error = self
                    .notice_text()
                    .unwrap_or("Path reload refused")
                    .to_string();
                self.settled_reload = Some((request, Err(error)));
            }
            Ok(())
        } else {
            self.set_notice(Err(Arc::from(
                "Load a profile before reloading quest Paths.",
            )));
            Err(ReloadRefused::NoGameData)
        }
    }

    /// The explicit reload command that finished since the last call, with
    /// its outcome.
    pub(crate) fn take_settled_reload(
        &mut self,
    ) -> Option<(api::identity::RequestId, Result<(), String>)> {
        self.settled_reload.take()
    }

    /// Whether an automatic folder reload is waiting for its navigation input.
    pub(crate) fn needs_navigation(&self) -> bool {
        self.reload_when_ready && self.settings.enabled && !self.reload.is_running()
    }

    /// Start a saved-setting reload once its game data and navigation are ready.
    /// Poll the worker without blocking the caller.
    pub fn advance(
        &mut self,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
        nav: Option<NavLease>,
    ) {
        self.settle_poll_result();
        if self.reload_when_ready
            && !self.reload.is_running()
            && self.begin_ready_reload(selected, nav)
        {
            return;
        }
        if self.reload.worker.is_none() {
            self.retry_pending_notice();
        }
    }

    /// Settle a finished reload: record its outcome and show its notice.
    fn settle_poll_result(&mut self) {
        if let Some(result) = self.reload.poll() {
            let outcome = match &result {
                Ok(_) => Ok(()),
                Err(error) => Err(error.clone()),
            };
            if let Some(request) = self.reload_request.take() {
                self.settled_reload = Some((request, outcome));
            }
            match result {
                Ok(message) => self.set_notice(Ok(message)),
                Err(error) => self.set_notice(Err(reload_error(error))),
            }
        }
    }

    /// Start a ready reload once game data is present. `true` when one
    /// started, so the caller stops; otherwise show the waiting notice.
    fn begin_ready_reload(
        &mut self,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
        nav: Option<NavLease>,
    ) -> bool {
        let waiting_for_navigation = self.settings.enabled && selected.is_some() && nav.is_none();
        if let Some(selected) = selected.filter(|_| !waiting_for_navigation) {
            self.reload_when_ready = false;
            self.profile_notice_due = false;
            self.start_reload(selected, nav);
            return true;
        }
        if std::mem::take(&mut self.profile_notice_due) {
            let reason = if waiting_for_navigation {
                "Wait for the navigation map before reloading quest Paths."
            } else {
                "Load a profile before reloading quest Paths."
            };
            self.set_notice(Err(Arc::from(reason)));
        }
        false
    }

    /// Retry a pending reload once no worker runs, and report the outcome.
    fn retry_pending_notice(&mut self) {
        let was_pending = self.reload.pending.is_some();
        match self.reload.retry_pending() {
            Ok(()) if was_pending && self.reload.pending.is_none() => {
                self.set_notice(Ok(Arc::from("Reloading quest Paths…")));
            }
            Ok(()) => {}
            Err(error) => {
                if let Some(request) = self.reload_request.take() {
                    self.settled_reload = Some((request, Err(error.clone())));
                }
                self.set_notice(Err(reload_error(error)));
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.reload.is_running() || self.reload.pending.is_some() || self.settled_reload.is_some()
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

    fn start_reload(
        &mut self,
        selected: Arc<api::game_data::SelectedGameData>,
        nav: Option<NavLease>,
    ) {
        let source = script::quester::registry::source_for_preparation();
        match self.reload.start(selected, source, nav) {
            Ok(()) if self.reload.pending.is_some() => self.set_notice(Ok(Arc::from(
                "Reload Paths queued until background capacity is available.",
            ))),
            Ok(()) => self.set_notice(Ok(Arc::from("Reloading quest Paths…"))),
            Err(error) => self.set_notice(Err(reload_error(error))),
        }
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

fn reload_error(error: String) -> Arc<str> {
    if error.starts_with("Path reload failed:") {
        error.into()
    } else {
        format!("Path reload failed: {error}").into()
    }
}

fn compile_error_message(error: &script::quester::compile::CompileError) -> String {
    let step = error.step.as_ref().map_or("-", |step| step.0.as_ref());
    let detail = error.detail.as_deref().unwrap_or("Path reload failed");
    format!(
        "Path reload failed: path={} step={} code={} detail={detail}",
        error.path.0, step, error.code
    )
}
