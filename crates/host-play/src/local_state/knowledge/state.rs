//! The knowledge store's per-identity entries, admission, job queue and settlement.

use super::*;

pub(in crate::local_state) struct Entry {
    pub(in crate::local_state) identity: DomainIdentity,
    pub(in crate::local_state) resident: u64,
    pub(in crate::local_state) used: u64,
    pub(in crate::local_state) pin: Arc<()>,
    pub(in crate::local_state) rows: Option<Arc<Rows>>,
    pub(in crate::local_state) retired: Weak<Rows>,
    pub(in crate::local_state) error: Option<ErrorCode>,
    pub(in crate::local_state) readback: Readback,
    pub(in crate::local_state) reads: u64,
    pub(in crate::local_state) order: u64,
    pub(in crate::local_state) retry: Retry,
    pub(in crate::local_state) history: VecDeque<RequestId>,
}

impl Entry {
    pub(in crate::local_state) fn snapshot(&self) -> Result<KnowledgeSnapshot, ErrorCode> {
        if let Some(code) = self.error {
            return Err(code);
        }
        Ok(KnowledgeSnapshot {
            rows: Arc::clone(self.rows.as_ref().ok_or(not_ready())?),
            _pin: Arc::clone(&self.pin),
        })
    }

    pub(in crate::local_state) fn can_replace(&self) -> bool {
        self.retired.strong_count() == 0
    }

    /// A read waits on the writer queue, with or without a coalesced caller.
    pub(in crate::local_state) fn read_queued(&self) -> bool {
        matches!(self.readback, Readback::Queued | Readback::QueuedAgain)
    }

    /// End every pending read with `error`. A caller coalesced behind the
    /// pending read (`*Again`) waits for the count after it, so it ends too
    /// instead of waiting until its deadline.
    pub(in crate::local_state) fn end_reads(&mut self, error: ErrorCode) {
        let again = matches!(
            self.readback,
            Readback::InFlightAgain | Readback::QueuedAgain
        );
        self.error = Some(error);
        self.readback = Readback::Idle;
        self.reads += 1 + u64::from(again);
    }

    /// Adopt `rows` unless a third live generation would result: a held
    /// current generation can only retire while no older one is still held.
    /// An unheld current generation is dropped and `retired` keeps tracking
    /// the older held one. Returns whether `rows` became current.
    pub(in crate::local_state) fn adopt(&mut self, rows: Arc<Rows>) -> bool {
        let held = self
            .rows
            .as_ref()
            .is_some_and(|current| Arc::strong_count(current) > 1);
        if held && !self.can_replace() {
            return false;
        }
        if let Some(previous) = self.rows.replace(rows) {
            if held {
                self.retired = Arc::downgrade(&previous);
            }
        }
        self.error = None;
        true
    }
}

#[derive(Default)]
pub(in crate::local_state) struct KnowledgeState {
    pub(in crate::local_state) entries: Vec<Entry>,
    pub(in crate::local_state) queue: VecDeque<Write>,
    pub(in crate::local_state) active: Option<(u64, RequestId, bool)>,
    pub(in crate::local_state) results: HashMap<RequestId, Option<Settled>>,
    pub(in crate::local_state) serial: u64,
}

pub(in crate::local_state) struct Write {
    pub(in crate::local_state) resident: u64,
    pub(in crate::local_state) request: RequestId,
    pub(in crate::local_state) record: Arc<KnowledgeRecord>,
    pub(in crate::local_state) retry: Retry,
}

impl Write {
    pub(in crate::local_state) fn terminal(&self) -> Terminal {
        Terminal {
            identity: self.record.identity().clone(),
            action: CommitAction::KnowledgeWrite,
            request: self.request,
        }
    }

    #[cfg(test)]
    pub(in crate::local_state) fn invalidating(&self) -> bool {
        self.record.revocation().is_some()
    }
}

pub(in crate::local_state) enum KnowledgeJob {
    Read {
        resident: u64,
        identity: DomainIdentity,
    },
    Write(Write),
}

pub(in crate::local_state) fn not_ready() -> ErrorCode {
    ErrorCode::NotReady { domain: DOMAIN }
}

pub(in crate::local_state) fn busy() -> ErrorCode {
    ErrorCode::Busy { domain: DOMAIN }
}

/// The root already holds facts for [`MAX_KNOWLEDGE_STORES`] identities and
/// no fact is ever reclaimed, so a new identity is refused for good: not a
/// transient `Busy` a caller would retry.
pub(in crate::local_state) fn identities_full() -> ErrorCode {
    ErrorCode::Validation {
        domain: DOMAIN,
        reason: ValidationReason::TooManyRows,
    }
}

pub(in crate::local_state) fn failed(reason: FailureReason) -> ErrorCode {
    ErrorCode::Failed {
        domain: DOMAIN,
        reason,
    }
}

impl KnowledgeState {
    pub(in crate::local_state) fn admit(
        &mut self,
        identity: &DomainIdentity,
    ) -> Result<&mut Entry, ErrorCode> {
        self.serial = self.serial.checked_add(1).ok_or_else(busy)?;
        let index = if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.identity == *identity)
        {
            index
        } else {
            if self.entries.len() == MAX_KNOWLEDGE_STORES {
                let victim = self
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| self.evictable(entry))
                    .min_by_key(|(_, entry)| entry.used)
                    .map(|(index, _)| index)
                    .ok_or_else(busy)?;
                let old = self.entries.swap_remove(victim);
                for request in old.history {
                    self.results.remove(&request);
                }
            }
            self.entries.push(Entry {
                identity: identity.clone(),
                resident: self.serial,
                used: self.serial,
                pin: Arc::new(()),
                rows: None,
                retired: Weak::new(),
                error: None,
                readback: Readback::Idle,
                reads: 0,
                order: 0,
                retry: Retry::default(),
                history: VecDeque::new(),
            });
            self.entries.len() - 1
        };
        self.entries[index].used = self.serial;
        Ok(&mut self.entries[index])
    }

    pub(in crate::local_state) fn entry(&mut self, resident: u64) -> Option<&mut Entry> {
        self.entries
            .iter_mut()
            .find(|entry| entry.resident == resident)
    }

    pub(in crate::local_state) fn settled_of(
        &self,
        request: RequestId,
    ) -> Option<Option<&Settled>> {
        self.results.get(&request).map(Option::as_ref)
    }

    pub(in crate::local_state) fn outstanding(&self) -> usize {
        self.queue.len() + usize::from(self.active.is_some())
    }

    pub(in crate::local_state) fn settle(
        &mut self,
        write: &Write,
        settlement: WriteSettlement,
    ) -> bool {
        if self.active.is_some_and(|active| active.1 == write.request) {
            self.active = None;
        }
        let Some(result) = self.results.get_mut(&write.request) else {
            return false;
        };
        if result.is_some() {
            return false;
        }
        *result = Some(Settled {
            request: write.request,
            settlement,
            successor: None,
        });
        if let Some(entry) = self.entry(write.resident) {
            entry.history.push_back(write.request);
            if entry.history.len() > SETTLED_PER_STORE {
                let forgotten = entry.history.pop_front().expect("bounded history");
                self.results.remove(&forgotten);
            }
        }
        true
    }

    pub(in crate::local_state) fn take_job(
        &mut self,
        now: Instant,
        stopping: bool,
    ) -> Result<KnowledgeJob, Option<Instant>> {
        let mut next = None;
        for entry in &mut self.entries {
            if stopping && entry.readback != Readback::Idle {
                entry.end_reads(not_ready());
            }
        }
        if let Some(entry) = self
            .entries
            .iter_mut()
            .filter(|entry| entry.read_queued() && entry.retry.due(now))
            .min_by_key(|entry| entry.order)
        {
            entry.readback = if entry.readback == Readback::QueuedAgain {
                Readback::InFlightAgain
            } else {
                Readback::InFlight
            };
            return Ok(KnowledgeJob::Read {
                resident: entry.resident,
                identity: entry.identity.clone(),
            });
        }
        if let Some(index) = self.queue.iter().position(|write| write.retry.due(now)) {
            let mut write = self.queue.remove(index).expect("selected write");
            write.retry.first.get_or_insert(now);
            self.active = Some((write.resident, write.request, false));
            return Ok(KnowledgeJob::Write(write));
        }
        for at in self
            .entries
            .iter()
            .filter(|entry| entry.read_queued())
            .filter_map(|entry| entry.retry.at)
            .chain(self.queue.iter().filter_map(|write| write.retry.at))
        {
            next = Some(next.map_or(at, |earlier: Instant| earlier.min(at)));
        }
        Err(next)
    }

    pub(in crate::local_state) fn requeue(
        &mut self,
        job: KnowledgeJob,
        now: Instant,
        abandoned: bool,
    ) -> Option<(Terminal, WriteSettlement)> {
        match job {
            KnowledgeJob::Read { resident, .. } => {
                if let Some(entry) = self.entry(resident) {
                    if abandoned || entry.retry.expired(now) {
                        entry.end_reads(busy());
                    } else {
                        entry.retry.first.get_or_insert(now);
                        entry.retry.delay(now);
                        // A caller that asked while this read ran still waits
                        // for the read after the retried one.
                        entry.readback = if entry.readback == Readback::InFlightAgain {
                            Readback::QueuedAgain
                        } else {
                            Readback::Queued
                        };
                    }
                }
            }
            KnowledgeJob::Write(mut write) => {
                self.active = None;
                if abandoned || write.retry.expired(now) {
                    let settlement = if abandoned {
                        Settlement::Cancelled(Cancellation::Shutdown)
                    } else {
                        Settlement::Failed(busy())
                    };
                    if self.settle(&write, settlement.clone()) {
                        return Some((write.terminal(), settlement));
                    }
                } else {
                    write.retry.delay(now);
                    self.queue.push_front(write);
                }
            }
        }
        None
    }

    pub(in crate::local_state) fn contain(
        &mut self,
        job: &KnowledgeJob,
    ) -> Option<(Terminal, WriteSettlement)> {
        match job {
            KnowledgeJob::Read { resident, .. } => {
                if let Some(entry) = self.entry(*resident) {
                    entry.end_reads(failed(FailureReason::Io));
                }
            }
            KnowledgeJob::Write(write) => {
                let settlement = Settlement::Failed(failed(FailureReason::Io));
                if self.settle(write, settlement.clone()) {
                    return Some((write.terminal(), settlement));
                }
            }
        }
        None
    }

    pub(in crate::local_state) fn abandon(&mut self) -> (Vec<Terminal>, usize) {
        let mut terminals = Vec::new();
        while let Some(write) = self.queue.pop_front() {
            if self.settle(&write, Settlement::Cancelled(Cancellation::Shutdown)) {
                terminals.push(write.terminal());
            }
        }
        let mut publishing = 0;
        if let Some((resident, request, begun)) = self.active {
            if begun {
                publishing = 1;
            } else if let Some(terminal) = self.cancel_unbegun(resident, request) {
                terminals.push(terminal);
            }
        }
        (terminals, publishing)
    }

    /// Whether an entry may be evicted to admit another identity: unpinned,
    /// idle, with no queued write and no active job of its own.
    fn evictable(&self, entry: &Entry) -> bool {
        Arc::strong_count(&entry.pin) == 1
            && entry.readback == Readback::Idle
            && !self
                .queue
                .iter()
                .any(|write| write.resident == entry.resident)
            && self.active.is_none_or(|active| active.0 != entry.resident)
    }

    /// Cancel the active job that has not begun publishing, and name its
    /// terminal when its entry is still resident.
    fn cancel_unbegun(&mut self, resident: u64, request: RequestId) -> Option<Terminal> {
        let result = self.results.get_mut(&request)?;
        if result.is_some() {
            return None;
        }
        *result = Some(Settled {
            request,
            settlement: Settlement::Cancelled(Cancellation::Shutdown),
            successor: None,
        });
        let entry = self.entry(resident)?;
        Some(Terminal {
            identity: entry.identity.clone(),
            action: CommitAction::KnowledgeWrite,
            request,
        })
    }
}
