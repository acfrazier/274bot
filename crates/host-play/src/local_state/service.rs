use std::sync::Arc;
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{RequestId, RequestIdMinter, Settlement};
use api::local_state::{
    DomainEdit, DomainIdentity, DomainLease, ErrorCode, LocalStateDomain, LocalStatePort,
    StoreVersion, SubmitReceipt,
};
use parking_lot::{Condvar, Mutex};
use script::local_state::{KnowledgeTicket, StatePort};

use super::files::{self, StoreKey};
use super::frontend::{PreferenceError, Preferences, ServiceLoadouts};
use super::gate::{gate, growth_of, refused_visibly, Gate};
use super::schedule::{domain_index, lease_of};
use super::store::{DbSeed, FileState, Retry, State, WriteIntent, WriterPhase};
use super::writer::Shared;
#[cfg(any(test, feature = "test-support"))]
use super::ReadStall;
use super::{Frontend, RequestState, RootUse, StateRoot, SHUTDOWN_TIMEOUT};

/// The process service: the port plus the host-only bounded waits. Cheap
/// to share as `Arc`; dropping the last handle drains and joins the writer.
pub struct LocalStateService {
    pub(super) shared: Arc<Shared>,
}
impl LocalStateService {
    /// Open the service at `root` for `domains`. Domains not named stay
    /// closed: their leases and submissions answer [`ErrorCode::NotReady`],
    /// and no file is read or written for them.
    pub fn open(
        root: StateRoot,
        domains: &[LocalStateDomain],
        minter: Arc<RequestIdMinter>,
    ) -> Arc<Self> {
        Self::open_with_state(root, domains, minter, State::default())
    }
    fn open_with_state(
        root: StateRoot,
        domains: &[LocalStateDomain],
        minter: Arc<RequestIdMinter>,
        mut state: State,
    ) -> Arc<Self> {
        let mut open = [false; LocalStateDomain::ALL.len()];
        for domain in domains {
            open[domain_index(*domain)] = true;
        }
        if state.db_seed.is_none() {
            state.db_seed = Some(DbSeed::default());
        }
        let preference_path: Arc<str> = Arc::from(root.database_file().display().to_string());
        let preference_not_ready = PreferenceError::from_cached(
            Arc::clone(&preference_path),
            Arc::from("preference document is not ready yet"),
            Some(ErrorCode::NotReady {
                domain: LocalStateDomain::Preferences,
            }),
        );
        let service = Arc::new(Self {
            shared: Arc::new(Shared {
                root,
                open,
                minter,
                preference_path,
                preference_not_ready,
                state: Mutex::new(state),
                wake: Condvar::new(),
                settled: Condvar::new(),
                writer: Mutex::new(None),
            }),
        });
        host_log!(
            Category::Lifecycle,
            Level::Info,
            "local state: root={} open={}",
            service.shared.root.path().display(),
            domains
                .iter()
                .map(|domain| domain.code())
                .collect::<Vec<_>>()
                .join(",")
        );
        for (domain, key) in [
            (LocalStateDomain::LoadoutsReferences, StoreKey::Loadouts),
            (LocalStateDomain::Preferences, StoreKey::Preferences),
        ] {
            if service.is_open(domain) {
                let mut state = service.shared.state.lock();
                if state.admit(&key).is_ok() {
                    service.shared.request_readback(&mut state, &key);
                }
            }
        }
        service
    }
    /// Open the process stores with a read stall installed before any worker
    /// hydration can begin. Used to exercise cold cache-only readers.
    #[cfg(any(test, feature = "test-support"))]
    pub fn open_process_with_read_stall_for_test(
        root: StateRoot,
        read_stall: ReadStall,
    ) -> Arc<Self> {
        let state = State {
            read_stall: Some(read_stall),
            ..State::default()
        };
        Self::open_with_state(
            root,
            &[
                LocalStateDomain::Preferences,
                LocalStateDomain::LoadoutsReferences,
                LocalStateDomain::BankHints,
                LocalStateDomain::ScriptRuntimeSettings,
                LocalStateDomain::OperatorScriptSettings,
                LocalStateDomain::Knowledge,
            ],
            Arc::new(RequestIdMinter::new()),
            state,
        )
    }
    /// The process service a frontend's composition root opens once at
    /// `root`: every domain with a current file, with its own request ids.
    /// The frontend's `Play` adopts the same service, so one process has one
    /// writer for these files.
    pub fn open_process(root: StateRoot) -> Arc<Self> {
        Self::open_process_with(root, Frontend::Headless, None)
    }
    /// [`Self::open_process`] with `frontend`'s maintenance commands. Product
    /// roots must pass their startup permit's `root_use` so the service shares
    /// the locked descriptor; `None` takes a shared lease instead.
    pub fn open_process_with(
        root: StateRoot,
        frontend: Frontend,
        root_use: Option<RootUse>,
    ) -> Arc<Self> {
        let state = State {
            db_seed: Some(DbSeed { frontend, root_use }),
            ..State::default()
        };
        Self::open_with_state(
            root,
            &[
                LocalStateDomain::Preferences,
                LocalStateDomain::LoadoutsReferences,
                LocalStateDomain::BankHints,
                LocalStateDomain::ScriptRuntimeSettings,
                LocalStateDomain::OperatorScriptSettings,
                LocalStateDomain::Knowledge,
            ],
            Arc::new(RequestIdMinter::new()),
            state,
        )
    }
    /// Return the cached immutable preference document without file I/O.
    pub(super) fn preferences_document(
        self: &Arc<Self>,
        identity: &DomainIdentity,
        freshness: Duration,
    ) -> Result<Arc<serde_json::Map<String, serde_json::Value>>, PreferenceError> {
        self.preferences_snapshot(identity, freshness)
            .map(|(_, document)| document)
    }
    /// The cached immutable preference document and the durable version it
    /// was published under, without file I/O. The version moves only when the
    /// document's bytes changed, so it is a reader's applied-version key.
    pub(super) fn preferences_snapshot(
        self: &Arc<Self>,
        identity: &DomainIdentity,
        freshness: Duration,
    ) -> Result<
        (
            StoreVersion,
            Arc<serde_json::Map<String, serde_json::Value>>,
        ),
        PreferenceError,
    > {
        if !self.is_open(identity.domain()) {
            return Err(self.shared.preference_not_ready.clone());
        }
        let key = StoreKey::Preferences;
        let mut state = self.shared.state.lock();
        let Some(store) = state.stores.get(&key) else {
            return Err(self.shared.preference_not_ready.clone());
        };
        let (version, document, stale) = match &store.file {
            FileState::Cold => return Err(self.shared.preference_not_ready.clone()),
            FileState::Rejected(rejection) => {
                return Err(PreferenceError::from_cached(
                    Arc::clone(&self.shared.preference_path),
                    Arc::clone(&rejection.detail),
                    Some(ErrorCode::Failed {
                        domain: LocalStateDomain::Preferences,
                        reason: rejection.reason,
                    }),
                ));
            }
            FileState::Read(cached) => {
                let document = cached
                    .preferences
                    .as_ref()
                    .map(|projection| Arc::clone(&projection.document))
                    .unwrap_or_else(|| Arc::clone(&state.preference_default.document));
                (
                    cached.version,
                    document,
                    cached.refreshed_at.elapsed() >= freshness,
                )
            }
        };
        if stale {
            self.shared.request_readback(&mut state, &key);
        }
        Ok((version, document))
    }
    pub(super) fn preferences_walk_globals(
        self: &Arc<Self>,
        identity: &DomainIdentity,
        freshness: Duration,
    ) -> Result<crate::walk_permissions::WalkGlobals, PreferenceError> {
        self.preferences_projection(identity, freshness, |projection| {
            projection.walk_globals.clone()
        })
    }
    pub(super) fn preferences_pvp_globals(
        self: &Arc<Self>,
        identity: &DomainIdentity,
        freshness: Duration,
    ) -> Result<script::native::PvpGlobals, PreferenceError> {
        self.preferences_projection(identity, freshness, |projection| {
            projection.pvp_globals.clone()
        })
    }
    /// One worker-built projection of the cached preferences, read without
    /// waiting for storage; a cold or refused store is a typed error.
    fn preferences_projection<T>(
        self: &Arc<Self>,
        identity: &DomainIdentity,
        freshness: Duration,
        pick: impl FnOnce(&files::PreferenceProjection) -> Result<T, Arc<str>>,
    ) -> Result<T, PreferenceError> {
        if !self.is_open(identity.domain()) {
            return Err(self.shared.preference_not_ready.clone());
        }
        let key = StoreKey::Preferences;
        let mut state = self.shared.state.lock();
        let Some(store) = state.stores.get(&key) else {
            return Err(self.shared.preference_not_ready.clone());
        };
        let (projected, stale) = match &store.file {
            FileState::Cold => return Err(self.shared.preference_not_ready.clone()),
            FileState::Rejected(rejection) => {
                return Err(PreferenceError::from_cached(
                    Arc::clone(&self.shared.preference_path),
                    Arc::clone(&rejection.detail),
                    Some(ErrorCode::Failed {
                        domain: LocalStateDomain::Preferences,
                        reason: rejection.reason,
                    }),
                ));
            }
            FileState::Read(cached) => {
                let projection = cached
                    .preferences
                    .as_ref()
                    .unwrap_or(&state.preference_default);
                (pick(projection), cached.refreshed_at.elapsed() >= freshness)
            }
        };
        if stale {
            self.shared.request_readback(&mut state, &key);
        }
        projected.map_err(|cause| {
            PreferenceError::from_cached(Arc::clone(&self.shared.preference_path), cause, None)
        })
    }
    /// The operator preferences (`panel-ui.json`) through this service.
    pub fn preferences(self: &Arc<Self>) -> Preferences {
        Preferences::new(Arc::clone(self))
    }
    /// The operator loadouts a frontend's form edits, through this
    /// service.
    pub fn operator_loadouts(self: &Arc<Self>) -> ServiceLoadouts {
        ServiceLoadouts::new(Arc::clone(self))
    }
    /// The explicit root every path derives from.
    pub fn root(&self) -> &StateRoot {
        &self.shared.root
    }
    /// Whether `domain` was opened.
    pub fn is_open(&self, domain: LocalStateDomain) -> bool {
        self.shared.open[domain_index(domain)]
    }
    pub(super) fn store_key(&self, identity: &DomainIdentity) -> Result<StoreKey, ErrorCode> {
        let domain = identity.domain();
        if !self.is_open(domain) {
            return Err(ErrorCode::NotReady { domain });
        }
        StoreKey::of(identity).ok_or(ErrorCode::NotReady { domain })
    }
}
impl StatePort for LocalStateService {
    fn lease_version(&self, identity: &DomainIdentity) -> Result<StoreVersion, ErrorCode> {
        if identity.domain() == LocalStateDomain::Knowledge {
            return self.knowledge_lease(identity).map(|lease| lease.version());
        }
        let key = self.store_key(identity)?;
        let domain = identity.domain();
        let mut state = self.shared.state.lock();
        let answer = match &state.admit(&key)?.file {
            FileState::Read(cached) => Some(Ok(cached.version)),
            FileState::Rejected(rejection) => Some(Err(ErrorCode::Failed {
                domain,
                reason: rejection.reason,
            })),
            FileState::Cold => None,
        };
        if let Some(answer) = answer {
            return answer;
        }
        // Cold, as a lease would be: queue the hydration, read nothing.
        self.shared.request_readback(&mut state, &key);
        Err(ErrorCode::NotReady { domain })
    }

    fn start_knowledge_read(
        &self,
        identity: &DomainIdentity,
    ) -> Result<KnowledgeTicket, ErrorCode> {
        self.port_start_knowledge_read(identity)
    }

    fn poll_knowledge_read(
        &self,
        identity: &DomainIdentity,
        ticket: KnowledgeTicket,
        key: &api::local_state::KnowledgeKey,
    ) -> Option<Result<Option<script::local_state::StoredKnowledge>, ErrorCode>> {
        self.port_poll_knowledge_read(identity, ticket, key)
    }
}
impl LocalStatePort for LocalStateService {
    fn lease(&self, identity: &DomainIdentity) -> Result<DomainLease, ErrorCode> {
        if identity.domain() == LocalStateDomain::Knowledge {
            return self.knowledge_lease(identity);
        }
        let key = self.store_key(identity)?;
        let domain = identity.domain();
        let mut state = self.shared.state.lock();
        let answer = match &state.admit(&key)?.file {
            FileState::Read(cached) => Some(lease_of(identity, cached)),
            FileState::Rejected(rejection) => Some(Err(ErrorCode::Failed {
                domain,
                reason: rejection.reason,
            })),
            FileState::Cold => None,
        };
        if let Some(answer) = answer {
            return answer;
        }
        // Cold: queue the hydration so a later lease succeeds; never read
        // the disk here.
        self.shared.request_readback(&mut state, &key);
        Err(ErrorCode::NotReady { domain })
    }
    fn runtime_setting_raw(
        &self,
        identity: &DomainIdentity,
        namespace: &str,
        key: &str,
    ) -> Result<Option<String>, ErrorCode> {
        let store_key = self.store_key(identity)?;
        let domain = identity.domain();
        let mut state = self.shared.state.lock();
        let store = state.admit(&store_key)?;
        let queued = store
            .queue
            .iter()
            .rev()
            .find_map(|queued| match &queued.intent {
                WriteIntent::Port(DomainEdit::ScriptRuntimeSettings(edit))
                    if edit.namespace() == namespace && edit.key() == key =>
                {
                    Some(edit.value())
                }
                _ => None,
            });
        let pending = queued.or_else(|| {
            let setting = store.in_flight.as_ref()?.setting.as_ref()?;
            (setting.namespace == namespace && setting.key == key)
                .then_some(setting.value.as_deref())
        });
        if let Some(raw) = pending {
            return Ok(raw.map(str::to_owned));
        }
        match &store.file {
            FileState::Read(cached) => {
                let rows =
                    cached
                        .snapshot
                        .as_script_runtime_settings()
                        .ok_or(ErrorCode::Validation {
                            domain,
                            reason: api::local_state::ValidationReason::Identity,
                        })?;
                return Ok(files::runtime_setting_index(rows, namespace, key)
                    .ok()
                    .map(|index| rows[index].raw().to_owned()));
            }
            FileState::Rejected(rejection) => {
                return Err(ErrorCode::Failed {
                    domain,
                    reason: rejection.reason,
                })
            }
            FileState::Cold => {}
        }
        // Cold: queue hydration rather than reading a file in the caller.
        self.shared.request_readback(&mut state, &store_key);
        Err(ErrorCode::NotReady { domain })
    }

    fn submit(&self, edit: DomainEdit) -> SubmitReceipt {
        if let DomainEdit::Knowledge(record) = edit {
            return self.publish_knowledge(record);
        }
        let key = match &edit {
            DomainEdit::Loadout(edit) if self.is_open(LocalStateDomain::LoadoutsReferences) => {
                StoreKey::from_loadout_key(edit.key())
            }
            _ => match self.store_key(edit.identity()) {
                Ok(key) => key,
                Err(code) => return SubmitReceipt::Refused(code),
            },
        };
        self.submit_edit(edit, &key, 0)
    }

    fn observe(&self, request: RequestId) -> Option<api::local_state::WriteSettlement> {
        match self.request_state(request) {
            RequestState::Settled(settlement) => Some(settlement),
            RequestState::Pending | RequestState::Forgotten => None,
        }
    }
}
/// What an accepted submission carries from admission to the queue: the held
/// state lock, the version and growth the gate charged, the minted request id,
/// and the two cold-store flags that decide whether a readback must precede
/// the writer.
struct Admission<'a> {
    state: parking_lot::MutexGuard<'a, State>,
    accepted_at: StoreVersion,
    growth: super::store::Growth,
    request: RequestId,
    cold_runtime_settings: bool,
    cold_bank: bool,
}

impl LocalStateService {
    pub(super) fn submit_edit(
        &self,
        edit: DomainEdit,
        key: &StoreKey,
        bank_observation: u64,
    ) -> SubmitReceipt {
        let admission = match self.admit_edit(&edit, key, bank_observation) {
            Ok(admission) => admission,
            Err(receipt) => return receipt,
        };
        let Admission {
            mut state,
            accepted_at,
            growth,
            request,
            cold_runtime_settings,
            cold_bank,
        } = admission;
        let seq = state.next_seq();
        let store = state
            .stores
            .get_mut(key)
            .expect("the store was admitted under this lock");
        let superseded = supersede_pending(store, key, &edit);
        let external = store.external;
        store.queue.push_back(super::store::Queued {
            request,
            intent: WriteIntent::Port(edit),
            seq,
            accepted_at,
            external,
            bank_observation,
            growth,
            retry: Retry {
                first: cold_bank.then(Instant::now),
                ..Retry::default()
            },
        });
        state.requests.insert(request, key.clone());
        if bank_observation != 0 {
            state.record_bank_attempt(key, request);
        }
        if cold_runtime_settings
            || (cold_bank
                && state
                    .stores
                    .get(key)
                    .is_some_and(|store| store.readback == super::store::Readback::Idle))
        {
            // The writer cannot take a cold store's queue until a readback settles.
            let _ = self.shared.request_readback(&mut state, key);
        }
        let cancelled = Settlement::Cancelled(api::identity::Cancellation::Superseded);
        let superseded = superseded.filter(|terminal| {
            state.settle(key, terminal.request, cancelled.clone(), Some(request))
        });
        drop(state);
        self.shared.wake.notify_one();
        if let Some(terminal) = superseded {
            self.shared.settled.notify_all();
            self.shared.terminal(&terminal, &cancelled, Some(request));
        }
        SubmitReceipt::Accepted { request }
    }

    /// Admit `edit` against `key`: measure the loadout growth, take the state
    /// lock, refuse a shutdown or a stale bank observation, admit the store,
    /// run the gate, start the writer, and mint the request id. Every refusal
    /// is a `SubmitReceipt`; success carries everything the queue needs.
    fn admit_edit(
        &self,
        edit: &DomainEdit,
        key: &StoreKey,
        bank_observation: u64,
    ) -> Result<Admission<'_>, SubmitReceipt> {
        let domain = key.domain();
        // A loadout row is measured before the lock is taken.
        let growth = growth_of(edit).map_err(|code| refused_visibly(key, code))?;
        let mut state = self.shared.state.lock();
        if state.shutdown {
            return Err(SubmitReceipt::Refused(ErrorCode::Busy { domain }));
        }
        if bank_observation != 0 {
            if let Err(code) = state.check_bank_observation(key, bank_observation) {
                return Err(SubmitReceipt::Refused(code));
            }
        }
        let store = state.admit(key).map_err(SubmitReceipt::Refused)?;
        let cold_runtime_settings = matches!(key, StoreKey::ScriptRuntimeSettings { .. })
            && edit.expected().is_none()
            && matches!(&store.file, FileState::Cold);
        let cold_bank = bank_observation != 0 && matches!(&store.file, FileState::Cold);
        let admission = if cold_bank {
            Gate::Accept(StoreVersion::INITIAL, growth)
        } else {
            gate(key, store, edit, growth)
        };
        let (accepted_at, growth) = match admission {
            Gate::Accept(version, growth) => (version, growth),
            Gate::Hydrate(code) => {
                // Cold, or a refused file: (re)read it, so a later
                // submission finds it ready or repaired. Never written
                // meanwhile.
                self.shared.request_readback(&mut state, key);
                return Err(SubmitReceipt::Refused(code));
            }
            Gate::Refuse(code) => {
                drop(state);
                return Err(refused_visibly(key, code));
            }
        };
        if !self.shared.start_writer(&mut state) {
            return Err(SubmitReceipt::Refused(ErrorCode::Busy { domain }));
        }
        let request = self
            .shared
            .minter
            .mint()
            .map_err(|_| SubmitReceipt::Refused(ErrorCode::Busy { domain }))?;
        Ok(Admission {
            state,
            accepted_at,
            growth,
            request,
            cold_runtime_settings,
            cold_bank,
        })
    }
}

/// The queued edit this submission supersedes, if any: a bank hint replaces
/// the head of the queue, and a script-runtime-settings edit replaces its own
/// pending twin.
fn supersede_pending(
    store: &mut super::store::Store,
    key: &StoreKey,
    edit: &DomainEdit,
) -> Option<super::store::Terminal> {
    match (key, edit) {
        (StoreKey::BankHint { .. }, _) => store.queue.pop_front().map(|queued| queued.terminal()),
        (StoreKey::ScriptRuntimeSettings { .. }, DomainEdit::ScriptRuntimeSettings(edit)) => {
            let replaced = store.queue.iter().position(|queued| {
                matches!(
                    &queued.intent,
                    WriteIntent::Port(DomainEdit::ScriptRuntimeSettings(pending))
                        if pending.namespace() == edit.namespace()
                            && pending.key() == edit.key()
                )
            });
            replaced
                .and_then(|index| store.queue.remove(index))
                .map(|queued| queued.terminal())
        }
        _ => None,
    }
}
impl Drop for LocalStateService {
    fn drop(&mut self) {
        let (outstanding, timeout) = {
            let mut state = self.shared.state.lock();
            state.shutdown = true;
            #[cfg(test)]
            let timeout = state.shutdown_timeout.unwrap_or(SHUTDOWN_TIMEOUT);
            #[cfg(not(test))]
            let timeout = SHUTDOWN_TIMEOUT;
            (state.outstanding_writes(), timeout)
        };
        self.shared.wake.notify_all();
        if outstanding > 0 {
            host_log!(
                Category::Lifecycle,
                Level::Info,
                "local state: stopping with {outstanding} write(s) accepted; finishing them"
            );
        }
        let deadline = Instant::now() + timeout;
        let stopped = {
            let mut state = self.shared.state.lock();
            while state.writer == WriterPhase::Running {
                if self
                    .shared
                    .settled
                    .wait_until(&mut state, deadline)
                    .timed_out()
                {
                    break;
                }
            }
            state.writer != WriterPhase::Running
        };
        let handle = self.shared.writer.lock().take();
        if stopped {
            if let Some(handle) = handle {
                if handle.join().is_err() {
                    host_log!(
                        Category::Lifecycle,
                        Level::Error,
                        "local state: the writer thread ended in a panic"
                    );
                }
            }
            return;
        }
        // Past the bound: every accepted write the writer has not begun gets
        // its terminal now and the writer begins nothing more; one already
        // begun is left to its own outcome.
        let (cancelled, publishing) = self.shared.abandon();
        self.shared.settled.notify_all();
        host_log!(
            Category::Lifecycle,
            Level::Warn,
            "local state: shutdown bound of {timeout:?} passed; {cancelled} accepted write(s) \
             settled cancelled, {publishing} already begun (a rename or an SQL transaction) \
             settle when they finish"
        );
    }
}
