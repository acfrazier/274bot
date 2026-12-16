use std::sync::Arc;
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{Cancellation, DurableTimestamp, RequestId, Settlement};
use api::local_state::{ErrorCode, FailureReason, StoreVersion, WriteSettlement};

use super::adoption::Adoption;
use super::files::{Rewrite, StoreKey};
use super::gate::{bounded_store_limit, same_bounded_store_kind};
use super::store::{Cached, FileState, Readback, Rejection, Settled, State, Store, Terminal};
use super::{RequestState, SETTLED_PER_STORE};

impl State {
    pub(super) fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// The next version of any store, or `None` once the space is spent:
    /// versions refuse instead of wrapping or reusing a value.
    pub(super) fn next_version(&mut self) -> Option<StoreVersion> {
        let next = match self.clock {
            None => StoreVersion::INITIAL,
            Some(last) => last.checked_next()?,
        };
        self.clock = Some(next);
        Some(next)
    }

    /// The store of `key`, admitted and stamped used if new; a new bounded
    /// identity evicts the least recently used idle store, or is refused
    /// `Busy`.
    pub(super) fn admit(&mut self, key: &StoreKey) -> Result<&mut Store, ErrorCode> {
        let used = self.next_seq();
        if !self.stores.contains_key(key) {
            if let Some(limit) = bounded_store_limit(key) {
                let held = self
                    .stores
                    .keys()
                    .filter(|candidate| same_bounded_store_kind(candidate, key))
                    .count();
                if held >= limit {
                    self.evict_idle_bounded_store(key, limit)?;
                }
            }
            self.stores.insert(
                key.clone(),
                Store {
                    resident: used,
                    ..Store::default()
                },
            );
        }
        let store = self.stores.get_mut(key).expect("admitted above");
        store.used = used;
        Ok(store)
    }

    pub(super) fn evict_idle_bounded_store(
        &mut self,
        wanted: &StoreKey,
        limit: usize,
    ) -> Result<(), ErrorCode> {
        let victim = self
            .stores
            .iter()
            .filter(|(key, store)| same_bounded_store_kind(key, wanted) && store.idle())
            .min_by_key(|(_, store)| store.used)
            .map(|(key, _)| key.clone());
        let Some(victim) = victim else {
            host_log!(
                Category::Lifecycle,
                Level::Warn,
                "local state: {} refused: {limit} identities held and none idle",
                wanted.domain()
            );
            return Err(ErrorCode::Busy {
                domain: wanted.domain(),
            });
        };
        if let Some(store) = self.stores.remove(&victim) {
            for settled in store.settled {
                self.requests.remove(&settled.request);
            }
        }
        let (profile, account) = match &victim {
            StoreKey::BankHint {
                profile, account, ..
            }
            | StoreKey::ScriptRuntimeSettings {
                profile, account, ..
            }
            | StoreKey::AccountLoadouts {
                profile, account, ..
            } => (profile, account),
            StoreKey::Loadouts | StoreKey::Preferences => {
                unreachable!("only bounded account stores can be evicted")
            }
        };
        host_log!(
            Category::Lifecycle,
            Level::Info,
            "local state: {} holds {limit} identities; forgot idle {profile}/{account}",
            wanted.domain()
        );
        Ok(())
    }

    /// Record `request`'s settlement in its store's bounded list once; a
    /// request already settled keeps its first terminal.
    pub(super) fn settle(
        &mut self,
        key: &StoreKey,
        request: RequestId,
        settlement: WriteSettlement,
        successor: Option<RequestId>,
    ) -> bool {
        let State {
            stores,
            requests,
            preference_watches,
            preference_queue_bytes,
            ..
        } = self;
        let Some(store) = stores.get(key) else {
            requests.remove(&request);
            if let Some(watch) = preference_watches.remove(&request) {
                *preference_queue_bytes = preference_queue_bytes.saturating_sub(watch.queued_bytes);
            }
            return false;
        };
        if store
            .settled
            .iter()
            .any(|settled| settled.request == request)
            || preference_watches
                .get(&request)
                .is_some_and(|watch| watch.settlement.is_some())
        {
            return false;
        }
        if let Some(watch) = preference_watches.get_mut(&request) {
            if watch.settlement.is_none() {
                *preference_queue_bytes = preference_queue_bytes.saturating_sub(watch.queued_bytes);
                watch.queued_bytes = 0;
                watch.settlement = Some(settlement.clone());
            }
        }
        let store = stores.get_mut(key).expect("the store was checked above");
        store.settled.push_back(Settled {
            request,
            settlement,
            successor,
        });
        while store.settled.len() > SETTLED_PER_STORE {
            if let Some(forgotten) = store.settled.pop_front() {
                requests.remove(&forgotten.request);
            }
        }
        true
    }

    /// The shutdown bound passed: settle every accepted write the writer has
    /// not begun to rename `Cancelled(Shutdown)` and stop further publishing.
    /// Returns the terminals to log and how many writes are still renaming.
    pub(super) fn abandon(&mut self) -> (Vec<Terminal>, usize) {
        self.abandoned = true;
        let mut terminals = Vec::new();
        let mut publishing = 0;
        let mut cancelled = Vec::new();
        for (key, store) in &mut self.stores {
            for queued in store.queue.drain(..) {
                terminals.push(queued.terminal());
                cancelled.push((key.clone(), queued.request));
            }
            match &store.in_flight {
                Some(in_flight) if in_flight.publishing => publishing += 1,
                Some(in_flight) => {
                    terminals.push(in_flight.terminal.clone());
                    cancelled.push((key.clone(), in_flight.terminal.request));
                }
                None => {}
            }
        }
        for (key, request) in cancelled {
            self.settle(
                &key,
                request,
                Settlement::Cancelled(Cancellation::Shutdown),
                None,
            );
        }
        (terminals, publishing)
    }

    /// `Some(Some)` settled, `Some(None)` pending, `None` forgotten.
    pub(super) fn settled_of(&self, request: RequestId) -> Option<Option<&Settled>> {
        let Some(key) = self.requests.get(&request) else {
            return self.knowledge.settled_of(request);
        };
        let store = self.stores.get(key)?;
        Some(
            store
                .settled
                .iter()
                .find(|settled| settled.request == request),
        )
    }

    pub(super) fn request_state(&self, request: RequestId) -> RequestState {
        match self.settled_of(request) {
            None => RequestState::Forgotten,
            Some(None) => RequestState::Pending,
            Some(Some(settled)) => RequestState::Settled(settled.settlement.clone()),
        }
    }

    pub(super) fn outstanding_writes(&self) -> usize {
        self.stores
            .values()
            .map(|store| store.queue.len() + usize::from(store.in_flight.is_some()))
            .sum::<usize>()
            + self.operator_settings.inflight_and_queued()
            + self.knowledge.outstanding()
    }

    /// A readback of `key` completed: count it, and run the next one when
    /// it was asked for again while this one ran.
    pub(super) fn readback_done(&mut self, key: &StoreKey) {
        if matches!(
            key,
            StoreKey::ScriptRuntimeSettings { .. }
                | StoreKey::Loadouts
                | StoreKey::AccountLoadouts { .. }
        ) {
            self.runtime_readback_retries.remove(key);
        }
        let seq = self.next_seq();
        if let Some(store) = self.stores.get_mut(key) {
            store.readbacks += 1;
            store.readback = match store.readback {
                Readback::InFlightAgain => {
                    store.readback_seq = seq;
                    Readback::Queued
                }
                _ => Readback::Idle,
            };
        }
    }

    /// The clock follows every durable version the database allocated, so
    /// a later version of any store is never one already used.
    pub(super) fn observe_version(&mut self, version: StoreVersion) {
        if self.clock.is_none_or(|clock| clock < version) {
            self.clock = Some(version);
        }
    }

    /// Take what the preferences database holds into the store at its own
    /// durable version; a version this service did not hold is an outside
    /// change, counted once. The writer prepared `adoption` before taking the
    /// lock, so this is a short in-memory swap.
    pub(super) fn adopt_durable(&mut self, adoption: Adoption) {
        let (durable, snapshot) = match adoption {
            Adoption::Same(version) => {
                self.observe_version(version);
                if let Some(store) = self.stores.get_mut(&StoreKey::Preferences) {
                    if let FileState::Read(cached) = &mut store.file {
                        if cached.version == version {
                            cached.refreshed_at = Instant::now();
                        }
                    }
                }
                return;
            }
            Adoption::New { durable, snapshot } => (durable, snapshot),
        };
        self.observe_version(durable.version);
        let Some(store) = self.stores.get_mut(&StoreKey::Preferences) else {
            return;
        };
        if let FileState::Read(cached) = &mut store.file {
            if cached.version == durable.version {
                cached.refreshed_at = Instant::now();
                return;
            }
        }
        let known = matches!(store.file, FileState::Read(_));
        if known {
            store.external += 1;
            host_log!(
                Category::Lifecycle,
                Level::Info,
                "local state: preferences changed outside this service, now {}",
                durable.version
            );
        }
        store.file = FileState::Read(Cached {
            version: durable.version,
            at: DurableTimestamp::now(),
            snapshot,
            preferences: Some(durable.projection),
            refreshed_at: Instant::now(),
            digest: Some(durable.digest),
            durable: true,
            written_len: durable.len,
            rewrite: Rewrite::Lossless,
        });
    }

    /// The database refused the preferences: no lease and no save until a
    /// later open accepts it. Logged once per distinct cause.
    pub(super) fn reject_preferences(&mut self, reason: FailureReason, detail: Arc<str>) {
        let Some(store) = self.stores.get_mut(&StoreKey::Preferences) else {
            return;
        };
        if let FileState::Rejected(rejection) = &store.file {
            if rejection.detail == detail {
                return;
            }
        }
        host_log!(
            Category::Lifecycle,
            Level::Warn,
            "local state: preferences refused: {detail}; they are neither leased nor saved until \
             the database opens cleanly"
        );
        if matches!(store.file, FileState::Read(_)) {
            store.external += 1;
        }
        store.file = FileState::Rejected(Rejection { reason, detail });
    }
}
