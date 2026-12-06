use api::identity::RequestId;

/// The paint-hide cap: the page of a read stops being hidden this long after
/// its begin, whatever the read does. It is never renewed.
const COMPAT_PAINT_QUIET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// The read's own hold bound, in wall time: from its begin, and again from
/// its click. The host holds its auto-run press while it is live, and the
/// read ends with `modal-timeout` when it has passed.
const COMPAT_HOLD_BOUND: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
struct CompatJournalKey {
    token: u64,
    generation: u64,
}

struct CompatJournalLeaseState {
    key: CompatJournalKey,
    /// The begin. The paint-hide cap runs from here.
    since: std::time::Instant,
    /// The end of the hold: the begin plus [`COMPAT_HOLD_BOUND`], renewed at
    /// the click. A read that was paused before its click sends the click
    /// with a live hold.
    hold_until: std::time::Instant,
    /// The machine row that sent this read's latest click or close: the
    /// `mirror_owner` of that verb's seat row. The host's drain finds the
    /// read's queued rows by this identity, never by their request.
    owner: Option<RequestId>,
}

/// The owner of a live read whose hold has passed at `now`.
fn live_owner(state: &CompatJournalLeaseState, now: std::time::Instant) -> Option<RequestId> {
    state.owner.filter(|_| now >= state.hold_until)
}

/// Shared Rust-only quiet state for a compatibility journal machine. The
/// isolate thread is the producer and the host reads it without a JS/shim
/// round trip. Both token and work generation fence every transition.
pub struct CompatJournalLease {
    state: parking_lot::Mutex<Option<CompatJournalLeaseState>>,
    active: std::sync::atomic::AtomicBool,
    producer_generation: std::sync::atomic::AtomicU64,
    host_generation: std::sync::atomic::AtomicU64,
    /// The owner of the latest read that ended after its hold had expired,
    /// as a raw [`RequestId`] (`0`: none). Its rows that are still queued
    /// stay stale after the read cleared its state (finding N1 of
    /// `HOLD-MODEL-AB`). A reset or stop clears it.
    expired_owner: std::sync::atomic::AtomicU64,
}

impl Default for CompatJournalLease {
    fn default() -> Self {
        Self {
            state: parking_lot::Mutex::new(None),
            active: std::sync::atomic::AtomicBool::new(false),
            producer_generation: std::sync::atomic::AtomicU64::new(0),
            host_generation: std::sync::atomic::AtomicU64::new(0),
            expired_owner: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl CompatJournalLease {
    pub fn set_generation(&self, generation: u64) {
        self.producer_generation
            .store(generation, std::sync::atomic::Ordering::Release);
    }

    pub fn set_host_generation(&self, generation: u64) {
        self.host_generation
            .store(generation, std::sync::atomic::Ordering::Release);
    }

    pub(super) fn generation(&self) -> u64 {
        self.producer_generation
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn acquire(&self, token: u64, generation: u64, since: std::time::Instant) {
        if self.generation() != generation
            || self
                .host_generation
                .load(std::sync::atomic::Ordering::Acquire)
                != generation
        {
            return;
        }
        let mut state = self.state.lock();
        if self.generation() != generation
            || self
                .host_generation
                .load(std::sync::atomic::Ordering::Acquire)
                != generation
        {
            return;
        }
        if let Some(previous) = state.as_ref() {
            self.retire(previous, std::time::Instant::now());
        }
        *state = Some(CompatJournalLeaseState {
            key: CompatJournalKey { token, generation },
            since,
            hold_until: since + COMPAT_HOLD_BOUND,
            owner: None,
        });
        self.active
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn clear(&self, token: u64, generation: u64) {
        let mut state = self.state.lock();
        if let Some(active) = state
            .as_ref()
            .filter(|active| active.key == (CompatJournalKey { token, generation }))
        {
            self.retire(active, std::time::Instant::now());
            *state = None;
            self.active
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }

    pub fn revoke(&self) {
        *self.state.lock() = None;
        self.active
            .store(false, std::sync::atomic::Ordering::Release);
        self.expired_owner
            .store(0, std::sync::atomic::Ordering::Release);
    }

    /// A read ends (it is cleared or replaced). When its hold had expired,
    /// its owner's rows that are still queued stay stale: the read's step
    /// that failed it with `modal-timeout` can come before the host's drain.
    fn retire(&self, state: &CompatJournalLeaseState, now: std::time::Instant) {
        if let Some(owner) = state.owner.filter(|_| now >= state.hold_until) {
            self.expired_owner
                .store(owner.get(), std::sync::atomic::Ordering::Release);
        }
    }

    /// The click of the live read `token` takes a fresh hold bound from
    /// `now`. The paint-hide cap does not move. False when that read has no
    /// lease any more (cleared, revoked, or fenced by a work generation).
    pub(crate) fn renew_hold(&self, token: u64, generation: u64, now: std::time::Instant) -> bool {
        let key = CompatJournalKey { token, generation };
        self.with_state(generation, |state| {
            if state.key != key {
                return false;
            }
            state.hold_until = now + COMPAT_HOLD_BOUND;
            true
        })
        .unwrap_or(false)
    }

    /// The machine row `owner` sent the click or close of the live read
    /// `token`. The host's drain finds the verb's queued row by this
    /// identity ([`Self::expired_owners`]).
    pub(crate) fn note_owner(&self, token: u64, generation: u64, owner: Option<RequestId>) {
        let key = CompatJournalKey { token, generation };
        let _ = self.with_state(generation, |state| {
            if state.key == key {
                state.owner = owner;
            }
        });
    }

    /// An expired hold makes its queued interaction stale (finding N1 of
    /// `HOLD-MODEL-AB`). The machine renews the hold at its step and queues
    /// its click or close, and the host reads the wall time at its drain.
    /// A stall of the process between the two (a suspended or sleeping
    /// machine) can put the whole bound there. The host's drain
    /// (`SlotScript::drain_host_interacts`) drops every queued row whose
    /// `mirror_owner` is one of the owners returned here, and no other row:
    /// the live read's owner once its hold has passed at `now`, and the owner
    /// of the latest read that ended after its hold had passed (its next step
    /// failed it with `modal-timeout`, which can come before the drain). A
    /// live hold names no owner. The read's own failure is the script's
    /// retry, as before.
    pub fn expired_owners(
        &self,
        generation: u64,
        now: std::time::Instant,
    ) -> [Option<RequestId>; 2] {
        let live = self
            .with_state(generation, |state| live_owner(state, now))
            .flatten();
        let ended = RequestId::from_raw(
            self.expired_owner
                .load(std::sync::atomic::Ordering::Acquire),
        );
        [live, ended]
    }

    /// The paint lease: the read's page is hidden until the paint-hide cap
    /// from its begin.
    pub fn live(&self, generation: u64, now: std::time::Instant) -> bool {
        self.with_state(generation, |state| {
            now.saturating_duration_since(state.since) < COMPAT_PAINT_QUIET_TIMEOUT
        })
        .unwrap_or(false)
    }

    /// The live hold with its transaction identity (token and generation)
    /// and its own wall bound: [`COMPAT_HOLD_BOUND`] from the begin, renewed
    /// at the click. Each new read has its own identity, so the host starts
    /// a new hold for it even when no sample saw the lease free.
    pub fn wait(
        &self,
        generation: u64,
        now: std::time::Instant,
    ) -> Option<script::surface::JournalWait> {
        self.with_state(generation, |state| {
            (now < state.hold_until).then_some(script::surface::JournalWait {
                token: state.key.token,
                generation: state.key.generation,
                deadline: state.hold_until,
            })
        })
        .flatten()
    }

    /// Run `f` on the read of `generation`. A work generation that moved
    /// clears the lease for good. A passed bound does not clear it: the
    /// click can renew the hold, and the read itself ends its token.
    fn with_state<R>(
        &self,
        generation: u64,
        f: impl FnOnce(&mut CompatJournalLeaseState) -> R,
    ) -> Option<R> {
        if !self.active.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let mut state = self.state.lock();
        let Some(active) = state.as_mut() else {
            self.active
                .store(false, std::sync::atomic::Ordering::Release);
            return None;
        };
        if active.key.generation != generation
            || self.generation() != generation
            || self
                .host_generation
                .load(std::sync::atomic::Ordering::Acquire)
                != generation
        {
            *state = None;
            self.active
                .store(false, std::sync::atomic::Ordering::Release);
            return None;
        }
        Some(f(active))
    }
}
