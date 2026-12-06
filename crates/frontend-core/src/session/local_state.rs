//! The process local-state service the session binds at startup: the preference
//! reads and snapshot following, and the startup refusal book (`startup_error`).

use std::sync::Arc;

use api::host_log;
use api::hostlog::{Category, Level};

use super::OperatorSession;

impl<Io> OperatorSession<Io> {
    /// Bind the process local-state service the front end's composition
    /// root opened, before any `Play` starts: [`Self::start`] hands it to
    /// each `Play`, so slots and forms write through one service.
    pub fn bind_local_state(&mut self, service: Arc<host_play::local_state::LocalStateService>) {
        self.preference_reader = Some(crate::prefs::UiPreferences::new(service.preferences()));
        self.local_state = Some(service);
        self.preferences_adopted = false;
        self.preference_error = None;
        self.refresh_startup_error();
        self.initial_preference_failure = None;
        self.core_version = None;
        self.models_version = None;
        self.session_log_wanted = None;
        self.durable_order_doc = None;
        self.session_sink_reported = false;
    }
    /// Open the process local-state service at the composition root's
    /// resolved path and bind it. The service shares the instance permit's
    /// locked descriptor instead of opening a competing lease.
    pub fn open_process_state(
        &mut self,
        root: host_play::local_state::StateRoot,
        frontend: host_play::local_state::Frontend,
    ) -> Arc<host_play::local_state::LocalStateService> {
        let service = host_play::local_state::LocalStateService::open_process_with(
            root,
            frontend,
            self._instance.root_use(),
        );
        self.bind_local_state(Arc::clone(&service));
        service
    }
    /// The bound service's preferences document.
    pub fn preferences(&self) -> Option<crate::prefs::UiPreferences> {
        self.preference_reader
            .as_ref()
            .map(crate::prefs::UiPreferences::share)
    }
    /// The retained startup or quiet-save preference error, if one occurred.
    pub fn preference_error(&self) -> Option<&str> {
        self.preference_error.as_deref()
    }
    /// Why the next preference save waits, while it does (another process holds the
    /// guard or write lock, or a reader keeps the WAL from resetting). `None` otherwise.
    pub fn preference_wait_cause(&self) -> Option<&'static str> {
        self.preference_reader
            .as_ref()
            .and_then(crate::prefs::UiPreferences::wait_cause)
    }
    /// Read the latest durable preference snapshot and let session state follow it
    /// once per durable version. A cold store returns `None`; nothing is saved over it.
    pub(crate) fn sync_snapshot(&mut self) -> Option<crate::prefs::PreferenceSnapshot> {
        // The handle is made once at the bind: a per-poll handle would
        // allocate on every frame of a steady session.
        let preferences = self.preference_reader.as_ref()?.share();
        match preferences.snapshot() {
            Ok(snapshot) => {
                if self.initial_preference_failure.take().is_some() {
                    self.preference_error = None;
                    self.refresh_startup_error();
                }
                if self.core_version != Some(snapshot.version()) {
                    let first = self.core_version.is_none();
                    self.core_version = Some(snapshot.version());
                    self.follow_snapshot(&preferences, &snapshot, first);
                }
                Some(snapshot)
            }
            Err(error) if error.is_not_ready() => None,
            Err(error) => {
                if self.initial_preference_failure.as_ref() != Some(&error) {
                    host_log!(
                        Category::Lifecycle,
                        Level::Error,
                        "preferences not loaded: {error}"
                    );
                    self.preference_error = Some(error.to_string());
                    self.initial_preference_failure = Some(error);
                    self.refresh_startup_error();
                }
                None
            }
        }
    }
    /// Record a refused or corrupt catalogue source or store found at startup: one
    /// host-log error, and the text kept for [`Self::startup_error`]. Nothing is saved
    /// over a refused source or store.
    pub fn report_library_error(&mut self, error: String) {
        host_log!(
            Category::Lifecycle,
            Level::Error,
            "script library not loaded: {error}"
        );
        self.library_error = Some(error);
        self.refresh_startup_error();
    }
    /// The script library refusal startup reported, if any.
    pub fn library_error(&self) -> Option<&str> {
        self.library_error.as_deref()
    }
    /// Every startup refusal and retired-source notice standing now, each
    /// with its path and remedy, joined by `"; "`. A preference refusal
    /// clears when a later snapshot reads successfully.
    pub fn startup_error(&self) -> Option<&str> {
        self.startup_error.as_deref()
    }
    /// Put [`Self::startup_error`] on the front end's message (`message`) when it
    /// changes, and take it off again when the refusal clears and it still shows.
    /// A newer message of the front end's own is left alone.
    pub fn project_startup_error(&mut self, message: &mut Option<String>) {
        if self.shown_startup_error == self.startup_error {
            return;
        }
        if self.shown_startup_error.is_some() && *message == self.shown_startup_error {
            *message = None;
        }
        self.shown_startup_error.clone_from(&self.startup_error);
        if let Some(error) = &self.shown_startup_error {
            *message = Some(error.clone());
        }
    }
    fn refresh_startup_error(&mut self) {
        let mut combined: Option<String> = None;
        for text in [
            self.library_error.as_deref(),
            self.preference_error.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            match &mut combined {
                Some(combined) => {
                    combined.push_str("; ");
                    combined.push_str(text);
                }
                None => combined = Some(text.to_owned()),
            }
        }
        self.startup_error = combined;
    }
    /// Prepare automatic startup without loading or selecting a profile.
    /// Both front ends use this gate before consuming a deferred request.
    /// A cold or failed preference store is not an empty saved order.
    pub fn prepare_startup(&mut self) -> bool {
        self.sync_snapshot();
        if self.vault.is_none() || (self.local_state.is_some() && !self.preferences_adopted) {
            return false;
        }
        self.reconcile_profile_order();
        true
    }
    /// The process local-state service bound at startup, if any.
    pub(crate) fn local_state(&self) -> Option<&Arc<host_play::local_state::LocalStateService>> {
        self.local_state.as_ref()
    }
    /// [`Self::local_state`] for front-end tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn local_state_for_test(&self) -> Option<&Arc<host_play::local_state::LocalStateService>> {
        self.local_state.as_ref()
    }
}
