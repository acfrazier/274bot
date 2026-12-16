use std::sync::Arc;
use std::time::{Duration, Instant};

use api::identity::{Cancellation, RequestId, Settlement};
use api::local_state::{
    DomainIdentity, DomainLease, ErrorCode, LocalStateDomain, StoreVersion, ValidationReason,
};

use super::files::{self, StoreKey};
use super::frontend::PreferencePatch;
use super::schedule::lease_of;
use super::sql;
use super::store::{
    FileState, Growth, PreferenceWatch, PreferenceWatchPoll, Queued, Retry, State, Store,
    WriteIntent,
};
#[cfg(any(test, feature = "test-support"))]
use super::{AuditHook, WriteFault, WriteStall, WriteUnknown};
use super::{
    Durability, LocalStateService, ReadbackTicket, RequestState, OPERATOR_QUEUE_CAP,
    PREFERENCE_WATCH_CAP,
};

impl LocalStateService {
    pub(super) fn has_preference_watch(&self, request: RequestId) -> bool {
        self.shared
            .state
            .lock()
            .preference_watches
            .contains_key(&request)
    }
    pub(super) fn unprojected_preference_requests(&self) -> Vec<RequestId> {
        self.shared
            .state
            .lock()
            .preference_watches
            .iter()
            .filter_map(|(request, watch)| watch.settlement.is_some().then_some(*request))
            .collect()
    }
    pub(super) fn poll_preference_watch(&self, request: RequestId) -> PreferenceWatchPoll {
        let mut state = self.shared.state.lock();
        match state
            .preference_watches
            .get(&request)
            .and_then(PreferenceWatch::settled)
        {
            Some(settled) => {
                state.preference_watches.remove(&request);
                settled
            }
            None if state.preference_watches.contains_key(&request) => PreferenceWatchPoll::Pending,
            None => PreferenceWatchPoll::Missing,
        }
    }
    /// Why the preference save at the front of the queue is waiting, while
    /// it is: what a pending setting shows.
    pub(super) fn preference_wait(&self) -> Option<&'static str> {
        self.shared
            .state
            .lock()
            .preference_wait
            .map(sql::WaitCause::text)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn wait_preference_watch(
        &self,
        request: RequestId,
        wait: Duration,
    ) -> PreferenceWatchPoll {
        let deadline = Instant::now() + wait;
        let mut state = self.shared.state.lock();
        loop {
            match state
                .preference_watches
                .get(&request)
                .and_then(PreferenceWatch::settled)
            {
                Some(settled) => {
                    state.preference_watches.remove(&request);
                    return settled;
                }
                None if !state.preference_watches.contains_key(&request) => {
                    return PreferenceWatchPoll::Missing;
                }
                None => {}
            }
            if wait.is_zero()
                || self
                    .shared
                    .settled
                    .wait_until(&mut state, deadline)
                    .timed_out()
            {
                return PreferenceWatchPoll::Pending;
            }
        }
    }
    /// Accept one preference patch for the writer. A refusal names its code,
    /// and the store refusal's path, cause and remedy, so the setting shows
    /// why it failed.
    pub(super) fn enqueue_preference_patch(
        &self,
        identity: &DomainIdentity,
        patch: PreferencePatch,
    ) -> Result<RequestId, (ErrorCode, Option<Arc<str>>)> {
        let domain = LocalStateDomain::Preferences;
        let key = StoreKey::Preferences;
        if !self.is_open(domain) {
            return Err((ErrorCode::NotReady { domain }, None));
        }
        let mut state = self.shared.state.lock();
        let operator_writes = state.operator_settings.inflight_and_queued();
        if state.shutdown
            || state.preference_watches.len() >= PREFERENCE_WATCH_CAP
            || (operator_writes != 0
                && state.preference_watches.len() + operator_writes > OPERATOR_QUEUE_CAP)
        {
            return Err((ErrorCode::Busy { domain }, None));
        }
        if state
            .preference_queue_bytes
            .saturating_add(patch.encoded_bytes)
            > files::MAX_PREFERENCES_BYTES as usize
        {
            return Err((
                ErrorCode::Validation {
                    domain,
                    reason: ValidationReason::TooLong,
                },
                None,
            ));
        }
        let store = state
            .stores
            .get(&key)
            .ok_or((ErrorCode::NotReady { domain }, None))?;
        if let Some(err) = Self::preference_store_refusal(store, domain) {
            return Err(err);
        }
        if !self.shared.start_writer(&mut state) {
            return Err((ErrorCode::Busy { domain }, None));
        }
        let request = self.queue_preference_patch(&mut state, identity, patch, domain)?;
        drop(state);
        self.shared.wake.notify_one();
        Ok(request)
    }

    fn preference_store_refusal(
        store: &Store,
        domain: LocalStateDomain,
    ) -> Option<(ErrorCode, Option<Arc<str>>)> {
        if store.queue.len() >= OPERATOR_QUEUE_CAP {
            return Some((ErrorCode::Busy { domain }, None));
        }
        if let FileState::Rejected(rejection) = &store.file {
            return Some((
                ErrorCode::Failed {
                    domain,
                    reason: rejection.reason,
                },
                Some(Arc::clone(&rejection.detail)),
            ));
        }
        None
    }

    fn queue_preference_patch(
        &self,
        state: &mut State,
        identity: &DomainIdentity,
        patch: PreferencePatch,
        domain: LocalStateDomain,
    ) -> Result<RequestId, (ErrorCode, Option<Arc<str>>)> {
        let key = StoreKey::Preferences;
        let request = self
            .shared
            .minter
            .mint()
            .map_err(|_| (ErrorCode::Busy { domain }, None))?;
        let seq = state.next_seq();
        let accepted_at = state.clock.unwrap_or(StoreVersion::INITIAL);
        let queued_bytes = patch.encoded_bytes;
        let store = state
            .stores
            .get_mut(&key)
            .expect("the preference store was opened before admission");
        let external = store.external;
        store.queue.push_back(Queued {
            request,
            intent: WriteIntent::Preference {
                identity: identity.clone(),
                patch,
            },
            seq,
            accepted_at,
            external,
            bank_observation: 0,
            growth: Growth::default(),
            retry: Retry::default(),
        });
        state.preference_queue_bytes += queued_bytes;
        state.preference_watches.insert(
            request,
            PreferenceWatch {
                settlement: None,
                queued_bytes,
                detail: None,
                outcome_unknown: false,
            },
        );
        state.requests.insert(request, key);
        Ok(request)
    }
    /// Re-read `identity`'s current file on the writer thread and lease the
    /// result, waiting at most `timeout`. `Ok(None)` means no file yet;
    /// `Ok(Some)` holds the rows the file holds now, including another
    /// writer's edits. Only a read that began after this call counts. A
    /// refused file is [`ErrorCode::Failed`], never `Ok(None)`.
    ///
    /// For synchronous callers such as script Start and slot exit, never a
    /// frame. A Start's read waits outside the writer's queue while the first
    /// preferences import runs, and `timeout` counts that wait; a merely
    /// queued or retrying import holds nothing back.
    pub fn readback_lease(
        &self,
        identity: &DomainIdentity,
        timeout: Duration,
    ) -> Result<Option<DomainLease>, ErrorCode> {
        let (lease, exists) = self.readback(identity, timeout)?;
        Ok(exists.then_some(lease))
    }
    /// [`Self::readback_lease`] that leases an absent file too: its empty
    /// rows at the store's real version, and whether a file exists.
    pub(crate) fn readback(
        &self,
        identity: &DomainIdentity,
        timeout: Duration,
    ) -> Result<(DomainLease, bool), ErrorCode> {
        let deadline = Instant::now() + timeout;
        let ticket = self.queue_readback(identity, Some(deadline))?;
        self.finish_readback(identity, ticket, Some(deadline))
            .unwrap_or(Err(ErrorCode::NotReady {
                domain: identity.domain(),
            }))
    }
    /// Queue a re-read of `identity`'s store and return what
    /// [`Self::finish_readback`] waits for: a read that began after this
    /// call. `NotReady`, with nothing queued, while the first preferences
    /// import runs on the writer, since the read cannot be preempted.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn start_readback(
        &self,
        identity: &DomainIdentity,
    ) -> Result<ReadbackTicket, ErrorCode> {
        self.queue_readback(identity, None)
    }
    /// Queue a re-read of `identity`'s store. Without `wait_until` it returns
    /// `NotReady` at once while a first import is in flight; with it, it waits
    /// outside the writer's queue. Waiting and queueing are one critical
    /// section, so the import cannot begin between them.
    pub(super) fn queue_readback(
        &self,
        identity: &DomainIdentity,
        wait_until: Option<Instant>,
    ) -> Result<ReadbackTicket, ErrorCode> {
        let key = self.store_key(identity)?;
        let domain = identity.domain();
        let mut state = self.shared.state.lock();
        while self.shared.behind_first_preferences_read(&key, &state) {
            let Some(deadline) = wait_until else {
                return Err(ErrorCode::NotReady { domain });
            };
            if state.shutdown
                || self
                    .shared
                    .settled
                    .wait_until(&mut state, deadline)
                    .timed_out()
            {
                return Err(ErrorCode::NotReady { domain });
            }
        }
        self.enqueue_readback(&mut state, &key)
    }
    pub(super) fn enqueue_readback(
        &self,
        state: &mut State,
        key: &StoreKey,
    ) -> Result<ReadbackTicket, ErrorCode> {
        let resident = state.admit(key)?.resident;
        let target = self
            .shared
            .request_readback(state, key)
            .ok_or(ErrorCode::NotReady {
                domain: key.domain(),
            })?;
        Ok(ReadbackTicket { resident, target })
    }
    /// The result of the read `ticket` waits for: rows at the store's durable
    /// version and whether source-backed content exists, or the typed refusal.
    /// `None` until it completes; without a deadline, `None` at once.
    pub(crate) fn finish_readback(
        &self,
        identity: &DomainIdentity,
        ticket: ReadbackTicket,
        deadline: Option<Instant>,
    ) -> Option<Result<(DomainLease, bool), ErrorCode>> {
        let key = match self.store_key(identity) {
            Ok(key) => key,
            Err(code) => return Some(Err(code)),
        };
        self.finish_readback_key(identity, &key, ticket, deadline)
    }
    pub(super) fn finish_readback_key(
        &self,
        identity: &DomainIdentity,
        key: &StoreKey,
        ticket: ReadbackTicket,
        deadline: Option<Instant>,
    ) -> Option<Result<(DomainLease, bool), ErrorCode>> {
        let domain = key.domain();
        let mut state = self.shared.state.lock();
        loop {
            let Some(store) = state
                .stores
                .get(key)
                .filter(|store| store.resident == ticket.resident)
            else {
                return Some(Err(ErrorCode::NotReady { domain }));
            };
            if store.readbacks >= ticket.target {
                return Some(match &store.file {
                    FileState::Cold => Err(ErrorCode::NotReady { domain }),
                    FileState::Rejected(rejection) => Err(ErrorCode::Failed {
                        domain,
                        reason: rejection.reason,
                    }),
                    FileState::Read(cached) => {
                        lease_of(identity, cached).map(|lease| (lease, cached.digest.is_some()))
                    }
                });
            }
            let deadline = deadline?;
            if self
                .shared
                .settled
                .wait_until(&mut state, deadline)
                .timed_out()
            {
                return None;
            }
        }
    }
    /// Queue a durable readback without waiting. A later lease sees its result.
    /// Nothing happens for a closed domain or a service that is stopping.
    pub fn refresh(&self, identity: &DomainIdentity) {
        let Ok(key) = self.store_key(identity) else {
            return;
        };
        let mut state = self.shared.state.lock();
        if state.admit(&key).is_ok() {
            self.shared.request_readback(&mut state, &key);
        }
    }
    /// Where `request` stands now: what a slot reads on its frames.
    pub fn request_state(&self, request: RequestId) -> RequestState {
        self.shared.state.lock().request_state(request)
    }
    /// Wait at most `timeout` for `request` to leave
    /// [`RequestState::Pending`].
    pub fn wait_request(&self, request: RequestId, timeout: Duration) -> RequestState {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state.lock();
        loop {
            let current = state.request_state(request);
            if current != RequestState::Pending {
                return current;
            }
            if self
                .shared
                .settled
                .wait_until(&mut state, deadline)
                .timed_out()
            {
                return RequestState::Pending;
            }
        }
    }
    /// Wait at most `timeout` until `request`'s rows are durable or known not
    /// to be, following each request that superseded it.
    pub fn wait_durable(&self, request: RequestId, timeout: Duration) -> Durability {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state.lock();
        let mut current = request;
        loop {
            match state.settled_of(current) {
                None => return Durability::Forgotten,
                Some(None) => {
                    if self
                        .shared
                        .settled
                        .wait_until(&mut state, deadline)
                        .timed_out()
                    {
                        return Durability::Pending;
                    }
                }
                Some(Some(settled)) => match (&settled.settlement, settled.successor) {
                    (Settlement::Completed(receipt), _) => {
                        return Durability::Durable(receipt.clone())
                    }
                    (Settlement::Cancelled(Cancellation::Superseded), Some(next)) => {
                        current = next;
                    }
                    (settlement, _) => return Durability::NotDurable(settlement.clone()),
                },
            }
        }
    }
    /// Test-support seam for front-end tests: run `stall` on the writer
    /// thread at the start of every file write (a busy disk on demand).
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_write_stall_for_test(&self, stall: WriteStall) {
        self.shared.state.lock().write_stall = Some(stall);
    }
    /// Test-support seam: `fault` runs on the writer thread at the start of
    /// each file write, after the stall; true settles that write `Failed(Io)`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_write_fault_for_test(&self, fault: WriteFault) {
        self.shared.state.lock().write_fault = Some(fault);
    }
    /// Test-support seam: `unknown` runs on the writer thread at the start of
    /// each preference save, after the fault; true settles that save as a
    /// COMMIT that ended in an unsettleable disk error (`Failed(Io)`, outcome
    /// unknown), with nothing written.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_write_unknown_for_test(&self, unknown: WriteUnknown) {
        self.shared.state.lock().write_unknown = Some(unknown);
    }
    /// Call `hook` with every audit record where its line is logged.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_audit_hook(&self, hook: AuditHook) {
        self.shared.state.lock().hooks.audit = Some(hook);
    }
}
