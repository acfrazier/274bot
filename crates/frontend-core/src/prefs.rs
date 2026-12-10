//! The operator preferences document, as the front ends read and write it
//! (T3.3): a handle over the process local-state service's preferences
//! domain (the T5.2 I-state-port service), opened by the core
//! ([`crate::OperatorSession::open_process_state`]).
//!
//! Operator commands submit changed-member intent to the process writer.
//! Reads use its immutable cache. Neither operation waits for storage.

use serde_json::{Map, Value};
#[cfg(any(test, feature = "test-support"))]
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

pub use host_play::local_state::{
    Frontend as StateFrontend, PreferenceError, PreferencePatch, PreferenceSnapshot, Update,
};

/// Shared preferences key for [`ViewportResidency`] (absent or mistyped
/// defaults to [`ViewportResidency::ActiveOnly`]).
pub const VIEWPORT_RESIDENCY_KEY: &str = "viewport_residency";

/// How 3D viewport worlds (`Client.world`) and render heads stay resident
/// across slots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ViewportResidency {
    /// Default: only the focused slot (when a 3D viewport or game pane is
    /// open) keeps `World` and `Head` resident; unfocusing drops both at once.
    #[default]
    ActiveOnly,
    /// Focused slot plus operator-pinned or wall slots retain `World` and
    /// `Head` across tab and slot switches for instant switching.
    Pinned,
    /// Strictly headless: every slot forces `draw = false`,
    /// `render_world_wanted = false`, and `SceneDemand = None`.
    Headless,
}

impl ViewportResidency {
    /// Display order offered by front-end selectors, default first.
    pub const CHOICES: [Self; 3] = [Self::ActiveOnly, Self::Pinned, Self::Headless];

    /// Durable `snake_case` wire token stored under [`VIEWPORT_RESIDENCY_KEY`].
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ActiveOnly => "active_only",
            Self::Pinned => "pinned",
            Self::Headless => "headless",
        }
    }

    /// Plain-language selector label shared by the panel and the TUI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ActiveOnly => "Active only",
            Self::Pinned => "Pinned",
            Self::Headless => "Headless",
        }
    }

    /// Plain-language description of what this residency mode keeps in memory.
    pub const fn summary(self) -> &'static str {
        match self {
            Self::ActiveOnly => {
                "Only the focused slot keeps a 3D world while its game view is open; unfocusing drops it."
            }
            Self::Pinned => {
                "Focused and wall or pinned slots keep their 3D worlds resident across switches."
            }
            Self::Headless => {
                "No slot keeps a 3D world, renderer, or 3D scene projection."
            }
        }
    }

    /// Lossy parse: unknown tokens fall back to [`Self::ActiveOnly`] so saved
    /// data from older or newer releases never breaks startup.
    pub fn parse(text: &str) -> Self {
        match text {
            "pinned" => Self::Pinned,
            "headless" => Self::Headless,
            _ => Self::ActiveOnly,
        }
    }

    /// Next choice in selector cycle order.
    pub const fn next(self) -> Self {
        match self {
            Self::ActiveOnly => Self::Pinned,
            Self::Pinned => Self::Headless,
            Self::Headless => Self::ActiveOnly,
        }
    }
}

impl serde::Serialize for ViewportResidency {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ViewportResidency {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(value.as_str().map(Self::parse).unwrap_or_default())
    }
}

/// Read the saved [`ViewportResidency`] from `preferences`; absent, unreadable
/// or mistyped values return [`ViewportResidency::ActiveOnly`].
pub fn load_viewport_residency(preferences: &UiPreferences) -> ViewportResidency {
    preferences
        .document()
        .map(|document| viewport_residency_in(&document))
        .unwrap_or_default()
}

/// Read [`ViewportResidency`] from a parsed preferences document.
pub(crate) fn viewport_residency_in(document: &Map<String, Value>) -> ViewportResidency {
    document
        .get(VIEWPORT_RESIDENCY_KEY)
        .and_then(|value| value.as_str().map(ViewportResidency::parse))
        .unwrap_or_default()
}

/// Enqueue a durable [`ViewportResidency`] write on `preferences`.
pub(crate) fn persist_viewport_residency(
    preferences: &UiPreferences,
    residency: ViewportResidency,
) -> Result<Update, PreferenceError> {
    preferences.begin_set(VIEWPORT_RESIDENCY_KEY, residency.as_str().into())
}

/// Run a `state preferences …` maintenance command line (the arguments
/// after the binary name) for the shipped `frontend`, before any frontend,
/// vault or Play startup: same-root export, or a recovery that preserves
/// the old database set and starts a new preference history. `None` when
/// the arguments are not a maintenance command; otherwise the process exit
/// code, after the report or refusal is printed.
pub fn maintenance_command(frontend: StateFrontend, args: &[String]) -> Option<i32> {
    host_play::local_state::maintenance_command(frontend, args)
}

/// A handle on the preferences document. [`Self::share`] gives another
/// handle on the same document (no copy of it).
pub struct UiPreferences {
    inner: host_play::local_state::Preferences,
}

impl UiPreferences {
    pub(crate) fn new(inner: host_play::local_state::Preferences) -> Self {
        Self { inner }
    }

    pub(crate) fn inner(&self) -> &host_play::local_state::Preferences {
        &self.inner
    }

    /// Another handle on the same document.
    pub fn share(&self) -> Self {
        Self::new(self.inner.clone())
    }

    /// The state database behind the preferences, for messages.
    pub fn path(&self) -> PathBuf {
        self.inner.path()
    }

    /// Why the next save is waiting, while it is (another process holds
    /// the guard or the write lock, or a reader keeps the WAL from its
    /// reset). This never waits.
    pub fn wait_cause(&self) -> Option<&'static str> {
        self.inner.wait_cause()
    }

    /// The cached document, or its cold/refused state. This never waits.
    pub fn document(&self) -> Result<Arc<Map<String, Value>>, PreferenceError> {
        self.inner.document()
    }

    /// The cached document with its durable version (the applied-version
    /// key of the core's reconciliation), or its cold/refused state. This
    /// never waits.
    pub fn snapshot(&self) -> Result<PreferenceSnapshot, PreferenceError> {
        self.inner.snapshot()
    }

    /// One top-level preference; `None` when it is absent or the store
    /// cannot be read.
    pub fn value(&self, key: &str) -> Option<Value> {
        self.inner.value(key)
    }

    /// Whether the process writer published a readable preferences snapshot.
    pub fn ready(&self) -> bool {
        self.document().is_ok()
    }

    /// Submit only the members this action changed, without waiting.
    /// The process service owns accepted intent until terminal settlement.
    pub fn begin_patch(&self, patch: PreferencePatch) -> Result<Update, PreferenceError> {
        self.inner.begin_patch(patch)
    }

    /// Submit one top-level member without waiting.
    pub(crate) fn begin_set(&self, key: &str, value: Value) -> Result<Update, PreferenceError> {
        self.inner.begin_set(key, value)
    }

    /// Fixture-only readback. Product readers use the cached document.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reload(&self) -> io::Result<Arc<Map<String, Value>>> {
        self.inner.reload()
    }

    /// Fixture-only synchronous mutation.
    #[cfg(any(test, feature = "test-support"))]
    pub fn update(
        &self,
        merge: impl FnMut(&mut Map<String, Value>) -> io::Result<()> + Send + 'static,
    ) -> io::Result<()> {
        self.inner.update(merge)
    }

    /// Fixture-only synchronous member replacement.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set(&self, key: &str, value: Value) -> io::Result<()> {
        self.inner.set(key, value)
    }
}

/// Test seam: the terminal of a preference write that may still be
/// queued. The writer thread settles every queued write (durable,
/// refused, or cancelled when its service stops), so this waits for that
/// settlement; [`WRITE_HANG_GUARD`] only ends a test whose writer hung.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn settled_for_test(write: Result<Update, PreferenceError>) -> io::Result<()> {
    match write.map_err(io::Error::other)? {
        Update::Durable => Ok(()),
        Update::Queued(mut queued) => match queued.wait(WRITE_HANG_GUARD) {
            Some(result) => result.map_err(io::Error::other),
            None => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("the preference write was still queued after {WRITE_HANG_GUARD:?}"),
            )),
        },
    }
}

/// How long a test waits for one step of a queued preference write
/// before it calls the writer hung. Not a pass condition: a loaded host
/// delays the step (round 3 saw more than 5 s on a busy disk), and the
/// step ends by itself; ten minutes is far above any such delay.
#[cfg(any(test, feature = "test-support"))]
const WRITE_HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(600);

#[cfg(any(test, feature = "test-support"))]
impl UiPreferences {
    /// Fixture seam: the preferences of `service` (a test's own process
    /// service, shared with its loadouts or a peer writer).
    pub fn of_service_for_test(service: &Arc<host_play::local_state::LocalStateService>) -> Self {
        Self::new(service.preferences())
    }

    /// Fixture seam: preferences of a process local-state service opened
    /// over `root` (a test's scratch state directory).
    pub fn open_for_test(root: PathBuf) -> Self {
        Self::new(
            host_play::local_state::LocalStateService::open_process(
                host_play::local_state::StateRoot::new(root),
            )
            .preferences(),
        )
    }
}

#[cfg(test)]
#[path = "prefs_tests.rs"]
mod tests;
