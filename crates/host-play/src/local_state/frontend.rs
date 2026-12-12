//! What a frontend holds of the process local-state service: the
//! operator preferences (`panel-ui.json`, [`Preferences`]) and the operator
//! loadouts its form edits ([`ServiceLoadouts`]). Both are operator-wide
//! stores in the shared state database, so a frontend uses one fixed operator
//! identity for their leases and edits.
//!
//! File reads and writes belong to the service's writer thread; nothing
//! here opens a file. Preference reads use the cached document; cold or
//! refused stores fail immediately, and stale reads queue a refresh.
//! `PreferencePatch` captures changed JSON members and returns a service-owned
//! result without waiting for hydration or I/O; poll `QueuedUpdate` later.
//! Loadout-form calls retain their bounded request behavior.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
#[cfg(any(test, feature = "test-support"))]
use std::time::Instant;

use api::identity::{RequestId, Settlement};
use api::local_state::{
    AccountKey, ContentScope, DomainEdit, DomainIdentity, DomainLease, DurableReceipt, ErrorCode,
    FailureReason, LoadoutEdit, LoadoutOp, LocalStateDomain, LocalStatePort, StoreVersion,
    SubmitReceipt, ValidationReason, MAX_PREF_EDIT_BYTES, MAX_PREF_EDIT_CHANGES,
    MAX_PREF_KEY_CHARS, MAX_PREF_VALUE_BYTES,
};
#[cfg(any(test, feature = "test-support"))]
use api::local_state::{PreferenceChange, PreferencesEdit};
#[cfg(any(test, feature = "test-support"))]
use parking_lot::Mutex;
use script::{LoadoutsBacking, LoadoutsBaseline, LoadoutsSaveError};
use serde_json::{Map, Value};

#[cfg(any(test, feature = "test-support"))]
use super::{files, ReadbackTicket};
use super::{LocalStateService, PreferenceWatchPoll, RequestState};

mod error;
mod patch;
mod service;
#[cfg(any(test, feature = "test-support"))]
mod testing;

pub use error::PreferenceError;
pub use patch::*;
pub use service::*;
#[cfg(any(test, feature = "test-support"))]
pub use testing::*;

/// Product bound for front-end operations. Test-support readbacks use a
/// longer hang guard; writes retain the product timeout.
pub const FRONTEND_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(any(test, feature = "test-support"))]
const FRONTEND_READBACK_HANG_GUARD: Duration = FIXTURE_READBACK_TIMEOUT;

#[cfg(any(test, feature = "test-support"))]
fn frontend_readback_wait_limit() -> Duration {
    FRONTEND_READBACK_HANG_GUARD
}

#[cfg(not(any(test, feature = "test-support")))]
fn frontend_readback_wait_limit() -> Duration {
    FRONTEND_TIMEOUT
}

/// How stale the preferences a frontend reads may be: once a document is
/// held, a read older than this asks the writer thread to read the file
/// again (without waiting), and a later read sees the result.
pub const PREFERENCES_FRESHNESS: Duration = Duration::from_secs(1);

/// How long the fixture-only [`Preferences::reload`] waits for the first
/// readback, which opens the database. A bound against a hang, not a
/// timing assertion: test and test-support only.
#[cfg(any(test, feature = "test-support"))]
pub const FIXTURE_READBACK_TIMEOUT: Duration = Duration::from_secs(60);

/// How many times an update reads and merges again after another writer
/// changed the file under it.
#[cfg(any(test, feature = "test-support"))]
const UPDATE_ATTEMPTS: usize = 4;

/// The identity a frontend reads and writes the operator stores under. The
/// operator stores ignore account and scope (every identity of their
/// domain is the one file), but a durable identity needs both.
pub(super) fn operator_identity(domain: LocalStateDomain) -> DomainIdentity {
    DomainIdentity::new(
        domain,
        AccountKey::try_new("operator", "operator").expect("a fixed login identity"),
        ContentScope::try_new(client::io::ClientRevision::R289, "operator")
            .expect("a fixed content identity"),
    )
}
/// The preference document and the durable version it was published under.
/// A clone is one reference count: the document is immutable and shared.
#[derive(Debug, Clone)]
pub struct PreferenceSnapshot {
    version: StoreVersion,
    document: Arc<Map<String, Value>>,
}

impl PreferenceSnapshot {
    /// The durable version the document was published under.
    pub fn version(&self) -> StoreVersion {
        self.version
    }

    /// The immutable document.
    pub fn document(&self) -> &Arc<Map<String, Value>> {
        &self.document
    }
}

/// The operator preferences shared by the panel, the TUI and the
/// composition (walk permissions, the quester Path folder, the session log
/// switch, ...), through the process service. One top-level member of the
/// file is one preference row; an object too long for one row is held one
/// row per member. One update is one write: every row it changes is
/// replaced in one file replacement, or none is. A clone is one reference
/// count: clones share the service handle, the identity and what was last
/// read.
#[derive(Clone)]
pub struct Preferences {
    shared: Arc<Shared>,
}

/// What every clone of one [`Preferences`] holds.
struct Shared {
    service: Arc<LocalStateService>,
    identity: DomainIdentity,
    #[cfg(any(test, feature = "test-support"))]
    held: Mutex<Held>,
}

/// A fixture-only cache for synchronous preference helpers.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct Held {
    version: Option<StoreVersion>,
    document: Arc<Map<String, Value>>,
    read_at: Option<Instant>,
}

impl Preferences {
    pub(super) fn new(service: Arc<LocalStateService>) -> Self {
        Self {
            shared: Arc::new(Shared {
                service,
                identity: operator_identity(LocalStateDomain::Preferences),
                #[cfg(any(test, feature = "test-support"))]
                held: Mutex::default(),
            }),
        }
    }

    /// The service behind these preferences.
    pub(super) fn service(&self) -> &Arc<LocalStateService> {
        &self.shared.service
    }

    /// The state database behind the store, for messages.
    pub fn path(&self) -> PathBuf {
        self.service().root().database_file()
    }

    /// Why the next save is waiting, while it is (another process holds
    /// the guard or the write lock, or a reader keeps the WAL from its
    /// reset): what a pending setting shows next to its "saving" state.
    pub fn wait_cause(&self) -> Option<&'static str> {
        self.shared.service.preference_wait()
    }

    /// The cached immutable document. Cold and refused stores fail immediately;
    /// a stale snapshot only queues a refresh on the writer thread.
    pub fn document(&self) -> Result<Arc<Map<String, Value>>, PreferenceError> {
        self.shared
            .service
            .preferences_document(&self.shared.identity, PREFERENCES_FRESHNESS)
    }

    /// The cached immutable document and the durable version it was
    /// published under, in one read. The version moves only when the
    /// document's bytes changed (this service's write or another writer's),
    /// so a reader applies a snapshot once per version. Same cold, refused
    /// and stale behaviour as [`Self::document`].
    pub fn snapshot(&self) -> Result<PreferenceSnapshot, PreferenceError> {
        self.shared
            .service
            .preferences_snapshot(&self.shared.identity, PREFERENCES_FRESHNESS)
            .map(|(version, document)| PreferenceSnapshot { version, document })
    }

    /// The worker-projected, cached walk permission view.
    pub fn walk_globals(&self) -> Result<crate::walk_permissions::WalkGlobals, PreferenceError> {
        self.shared
            .service
            .preferences_walk_globals(&self.shared.identity, PREFERENCES_FRESHNESS)
    }

    /// The worker-projected, cached global PvP setting (`pvp.start_fights`).
    /// A cold or refused store, or a malformed member, is the typed error a
    /// caller must read as off.
    pub fn pvp_globals(&self) -> Result<script::native::PvpGlobals, PreferenceError> {
        self.shared
            .service
            .preferences_pvp_globals(&self.shared.identity, PREFERENCES_FRESHNESS)
    }

    /// The worker-projected, cached friend-or-foe combat target lockout config.
    pub fn friendly_targets(
        &self,
    ) -> Result<crate::friendly::FriendlyTargetConfig, PreferenceError> {
        self.shared
            .service
            .preferences_friendly_targets(&self.shared.identity, PREFERENCES_FRESHNESS)
    }

    /// The worker-projected, cached combat-engine choice.
    pub fn combat_engine(
        &self,
    ) -> Result<crate::combat_engine::CombatEnginePreference, PreferenceError> {
        self.shared
            .service
            .preferences_combat_engine(&self.shared.identity, PREFERENCES_FRESHNESS)
    }

    /// One top-level preference; `None` when it is absent or the store
    /// cannot be read.
    pub fn value(&self, key: &str) -> Option<Value> {
        self.document().ok()?.get(key).cloned()
    }

    /// Accept one changed-member intent without waiting for hydration or I/O.
    pub fn begin_patch(&self, patch: PreferencePatch) -> Result<Update, PreferenceError> {
        if patch.is_empty() {
            return Ok(Update::Durable);
        }
        let request = self
            .shared
            .service
            .enqueue_preference_patch(&self.shared.identity, patch)
            .map_err(|(code, detail)| match detail {
                Some(cause) => PreferenceError::Store {
                    path: Arc::from(self.path().display().to_string()),
                    cause,
                    code,
                },
                None => PreferenceError::from_code(self.path().display().to_string(), code),
            })?;
        Ok(Update::Queued(QueuedUpdate::service(self.clone(), request)))
    }

    /// Accept a single-member update without waiting for hydration or I/O.
    pub fn begin_set(&self, key: &str, value: Value) -> Result<Update, PreferenceError> {
        self.begin_patch(PreferencePatch::set(key, value)?)
    }

    /// Reattach to a service-owned result that has not been projected yet.
    pub fn watch(&self, request: RequestId) -> Option<QueuedUpdate> {
        self.shared
            .service
            .has_preference_watch(request)
            .then(|| QueuedUpdate::service(self.clone(), request))
    }

    fn poll_preference(&self, request: RequestId) -> Option<Result<(), PreferenceError>> {
        self.project_watch(self.shared.service.poll_preference_watch(request))
    }

    #[cfg(any(test, feature = "test-support"))]
    fn wait_preference(
        &self,
        request: RequestId,
        wait: Duration,
    ) -> Option<Result<(), PreferenceError>> {
        self.project_watch(self.shared.service.wait_preference_watch(request, wait))
    }

    fn project_watch(&self, poll: PreferenceWatchPoll) -> Option<Result<(), PreferenceError>> {
        let path = || self.path().display().to_string();
        match poll {
            PreferenceWatchPoll::Pending => None,
            PreferenceWatchPoll::Missing => Some(Err(PreferenceError::result_not_retained(path()))),
            PreferenceWatchPoll::Settled {
                settlement: Settlement::Completed(_),
                ..
            } => Some(Ok(())),
            PreferenceWatchPoll::Settled {
                settlement: Settlement::Failed(code),
                detail,
                outcome_unknown,
            } => Some(Err(match detail {
                Some(cause) if outcome_unknown => PreferenceError::Unresolved {
                    path: Arc::from(path()),
                    cause,
                    code,
                },
                Some(cause) => PreferenceError::Store {
                    path: Arc::from(path()),
                    cause,
                    code,
                },
                None => PreferenceError::from_code(path(), code),
            })),
            PreferenceWatchPoll::Settled {
                settlement: Settlement::Cancelled(cancellation),
                ..
            } => Some(Err(PreferenceError::cancelled(
                path(),
                format!("request cancelled ({cancellation:?})"),
            ))),
        }
    }

    /// The retained request IDs whose terminal results have not been projected.
    pub fn unprojected_requests(&self) -> Vec<RequestId> {
        self.shared.service.unprojected_preference_requests()
    }

    /// Read the file again and wait. Available to test fixtures and
    /// test-support callers only. While the preferences are still cold the
    /// readback opens the database, which a loaded CI host can delay past
    /// [`FRONTEND_TIMEOUT`]; that first wait is [`FIXTURE_READBACK_TIMEOUT`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn reload(&self) -> io::Result<Arc<Map<String, Value>>> {
        let wait = match self.snapshot() {
            Err(error) if error.is_not_ready() => FIXTURE_READBACK_TIMEOUT,
            _ => frontend_readback_wait_limit(),
        };
        let shared = &*self.shared;
        let read = shared.service.readback(&shared.identity, wait);
        shared.held.lock().read_at = Some(Instant::now());
        let (lease, _) = read.map_err(|code| self.error(code))?;
        self.adopt(&lease)
    }

    /// Read the current document from the file, let `merge` change it, and
    /// write every changed top-level preference (an object too long for
    /// one row, each changed or removed member) in one edit: one durable
    /// file replacement that applies all of them or none. When another
    /// writer changed the file first, read and merge again (a few times at
    /// most). The read is a save's
    /// ([`LocalStateService::start_readback`]): a file whose content is
    /// malformed is moved aside and the update starts from fresh
    /// preferences, as the old shared writer did.
    #[cfg(any(test, feature = "test-support"))]
    pub fn update(
        &self,
        merge: impl FnMut(&mut Map<String, Value>) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut run = self.begin_run(merge)?;
        match self.drive(&mut run, Some(FRONTEND_TIMEOUT)) {
            Some(result) => result,
            None => Err(self.waited_out(&run)),
        }
    }

    /// Set one top-level preference.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set(&self, key: &str, value: Value) -> io::Result<()> {
        self.update(|document| {
            document.insert(key.to_string(), value.clone());
            Ok(())
        })
    }

    /// Queue the update's first read (a save's read: see
    /// [`LocalStateService::start_readback`]).
    #[cfg(any(test, feature = "test-support"))]
    fn begin_run<F>(&self, merge: F) -> io::Result<UpdateRun<F>> {
        let ticket = self
            .shared
            .service
            .start_readback(&self.shared.identity)
            .map_err(|code| self.error(code))?;
        Ok(UpdateRun {
            merge,
            stage: Stage::Reading(ticket),
            reads: 1,
        })
    }

    /// Advance `run` until it ends, each wait for the writer thread
    /// bounded by `wait` (without one, nothing waits: a frame's check).
    /// `None` while its read or its write is still queued.
    #[cfg(any(test, feature = "test-support"))]
    fn drive<F: FnMut(&mut Map<String, Value>) -> io::Result<()>>(
        &self,
        run: &mut UpdateRun<F>,
        wait: Option<Duration>,
    ) -> Option<io::Result<()>> {
        loop {
            let step = match &run.stage {
                Stage::Reading(ticket) => {
                    let ticket = *ticket;
                    self.drive_read(run, ticket, wait)
                }
                Stage::Writing(request) => {
                    let request = *request;
                    self.drive_write(run, request, wait)
                }
            };
            if let std::ops::ControlFlow::Break(outcome) = step {
                return outcome;
            }
        }
    }

    /// One read step of `drive`: a finished read starts the edit or ends the run.
    #[cfg(any(test, feature = "test-support"))]
    fn drive_read<F: FnMut(&mut Map<String, Value>) -> io::Result<()>>(
        &self,
        run: &mut UpdateRun<F>,
        ticket: ReadbackTicket,
        wait: Option<Duration>,
    ) -> std::ops::ControlFlow<Option<io::Result<()>>> {
        let shared = &*self.shared;
        let Some(read) = shared.service.finish_readback(
            &shared.identity,
            ticket,
            wait.map(|wait| Instant::now() + wait),
        ) else {
            return std::ops::ControlFlow::Break(None);
        };
        let started = read
            .map_err(|code| self.error(code))
            .and_then(|(lease, _)| self.start_edits(&mut run.merge, &lease));
        match started {
            Err(error) => std::ops::ControlFlow::Break(Some(Err(error))),
            Ok(None) => std::ops::ControlFlow::Break(Some(self.finished())),
            Ok(Some(stage)) => {
                run.stage = stage;
                std::ops::ControlFlow::Continue(())
            }
        }
    }

    /// One write step of `drive`: a settled write ends the run, or a conflict
    /// starts another read while the attempts last.
    #[cfg(any(test, feature = "test-support"))]
    fn drive_write<F: FnMut(&mut Map<String, Value>) -> io::Result<()>>(
        &self,
        run: &mut UpdateRun<F>,
        request: RequestId,
        wait: Option<Duration>,
    ) -> std::ops::ControlFlow<Option<io::Result<()>>> {
        use std::ops::ControlFlow::Break;
        let shared = &*self.shared;
        let state = match wait {
            Some(wait) => shared.service.wait_request(request, wait),
            None => shared.service.request_state(request),
        };
        match state {
            RequestState::Pending => Break(None),
            RequestState::Settled(Settlement::Completed(_)) => Break(Some(self.finished())),
            RequestState::Settled(Settlement::Failed(code @ ErrorCode::Conflict { .. })) => {
                self.restart_after_conflict(run, code)
            }
            RequestState::Settled(Settlement::Failed(code)) => Break(Some(Err(self.error(code)))),
            RequestState::Settled(Settlement::Cancelled(why)) => {
                Break(Some(Err(self.wrap(io::Error::new(
                    io::ErrorKind::Interrupted,
                    format!("the write was cancelled ({why:?})"),
                )))))
            }
            RequestState::Forgotten => Break(Some(Err(self.wrap(io::Error::other(
                "the service no longer holds the write's settlement",
            ))))),
        }
    }

    /// Another writer changed the file first: read and merge again, a few times at most.
    #[cfg(any(test, feature = "test-support"))]
    fn restart_after_conflict<F: FnMut(&mut Map<String, Value>) -> io::Result<()>>(
        &self,
        run: &mut UpdateRun<F>,
        code: ErrorCode,
    ) -> std::ops::ControlFlow<Option<io::Result<()>>> {
        use std::ops::ControlFlow::{Break, Continue};
        if run.reads == UPDATE_ATTEMPTS {
            return Break(Some(Err(self.error(code))));
        }
        match self.shared.service.start_readback(&self.shared.identity) {
            Ok(ticket) => {
                run.reads += 1;
                run.stage = Stage::Reading(ticket);
                Continue(())
            }
            Err(code) => Break(Some(Err(self.error(code)))),
        }
    }

    /// Adopt what the read found, merge, and submit the changed
    /// preferences as one edit; `None` when the merge changed nothing.
    #[cfg(any(test, feature = "test-support"))]
    fn start_edits<F: FnMut(&mut Map<String, Value>) -> io::Result<()>>(
        &self,
        merge: &mut F,
        lease: &DomainLease,
    ) -> io::Result<Option<Stage>> {
        let before = self.adopt(lease)?;
        let mut after = (*before).clone();
        merge(&mut after)?;
        let changes = preference_changes(&before, &after).map_err(|code| self.error(code))?;
        if changes.is_empty() {
            return Ok(None);
        }
        let shared = &*self.shared;
        let edit = PreferencesEdit::batch(shared.identity.clone(), Some(lease.version()), changes)
            .map_err(|code| self.error(code))?;
        match shared.service.submit(DomainEdit::Preferences(edit)) {
            SubmitReceipt::Accepted { request } => Ok(Some(Stage::Writing(request))),
            SubmitReceipt::Refused(code) => Err(self.error(code)),
        }
    }

    /// An update ended durable: what it read is fresh.
    #[cfg(any(test, feature = "test-support"))]
    fn finished(&self) -> io::Result<()> {
        self.shared.held.lock().read_at = Some(Instant::now());
        Ok(())
    }

    /// Why a bounded [`Self::update`] gave up on `run`.
    #[cfg(any(test, feature = "test-support"))]
    fn waited_out<F>(&self, run: &UpdateRun<F>) -> io::Error {
        match run.stage {
            Stage::Reading(_) => self.error(ErrorCode::NotReady {
                domain: self.shared.identity.domain(),
            }),
            Stage::Writing { .. } => io::Error::new(
                io::ErrorKind::TimedOut,
                PreferenceFailure::expired_wait(format!(
                    "preferences: the write was not durable within {FRONTEND_TIMEOUT:?}; it stays \
                     queued and settles later ({})",
                    self.path().display()
                )),
            ),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn adopt(&self, lease: &DomainLease) -> io::Result<Arc<Map<String, Value>>> {
        let rows = lease.snapshot().as_preferences().unwrap_or(&[]);
        let document = Arc::new(files::preference_document(rows).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("preferences: unreadable rows ({})", self.path().display()),
            )
        })?);
        let mut held = self.shared.held.lock();
        held.version = Some(lease.version());
        held.document = Arc::clone(&document);
        Ok(document)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn error(&self, code: ErrorCode) -> io::Error {
        io::Error::new(
            error_kind(code),
            PreferenceFailure::store(
                format!("preferences: {code} ({})", self.path().display()),
                code,
            ),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    fn wrap(&self, error: io::Error) -> io::Error {
        io::Error::new(
            error.kind(),
            PreferenceFailure::other(format!("preferences: {error} ({})", self.path().display())),
        )
    }
}
