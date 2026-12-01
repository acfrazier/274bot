//! Login FIFO: one login handshake at a time, paced, and under Lost City's
//! **production** login rate limits.
//!
//! Source of truth (local engine checkout, usually `$ENGINE_DIR`):
//! - `src/util/WorldConfig.ts:108-109` — `rateLimitAddressLogin: 30` (the
//!   engine rejects after incrementing to `>= 30`, so only 29 are admitted),
//!   `rateLimitDeviceLogin: 5` (`NODE_RATELIMIT_*` can override)
//! - `src/engine/World.ts:176-177` — `loginAddressAttempts` TTL **60 s**,
//!   refreshed on each attempt (`:2134-2144`), `loginDeviceAttempts` TTL
//!   **15 s** (`:2202-2212`); both counters run **only** when
//!   `node.production` is true. Local default is `production: false`, so a
//!   loopback engine does not apply these at all.
//! - `src/engine/World.ts:120,384,809-957` — the world admits new players
//!   in `processLogins`, once per 600 ms tick, and answers them there
//!   (response 2).
//! - `src/server/tcp/TcpServer.ts:19,61-67` — the engine destroys a socket
//!   that has been silent for 30 s.
//!
//! The host stays under the production numbers (so flipping
//! `NODE_PRODUCTION` does not 16 us), and it does not burst: at most one
//! handshake is in flight, attempts start at least [`LOGIN_START_SPACING`]
//! apart, and each started handshake has a [`HANDSHAKE_HOLD`] deadline.
//! Expiry produces one cancellation effect after [`LEASE_SLACK`], but its
//! flight remains `Retiring` and blocks admission until actual return.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use client::io::client_stream::{LoginCancel, READ_TIMEOUT};

/// Permit outcome of [`LoginQueue::poll_owner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permit {
    /// Login handshake may start now.
    Grant,
    /// The queue throttled this request; retry after this long.
    Wait(Duration),
}

/// Admission and cancellation effects produced by one queue poll.
///
/// The caller must execute every cancellation only after releasing the queue
/// lock. An empty `cancels` vector does not allocate.
#[derive(Debug)]
pub struct PollResult {
    /// The permit decision for this owner.
    pub permit: Permit,
    /// Cancellation effects to fire after releasing the queue lock.
    pub cancels: Vec<LoginCancel>,
}

/// Why the eligible queue head may not start its login yet. The deadline is a
/// monotonic instant on this host; `None` means it waits for a live or
/// retiring handshake to return first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmitBlocker {
    /// Another bot's live login handshake has not returned yet.
    Handshake,
    /// A timed-out handshake has not acknowledged its actual return yet.
    Retiring,
    /// The minimum gap after a prior login start or this owner's release wait.
    Spacing { until: Instant },
    /// The address's recent login attempts reached the server's limit; the
    /// next attempt waits for the server's idle period after the latest one.
    AddressBudget {
        attempts: u32,
        until: Option<Instant>,
    },
    /// This device id reached the server's per-device attempt limit.
    DeviceBudget { until: Option<Instant> },
    /// The server refused an attempt as too many (response 16).
    ServerHold { until: Instant },
}

impl AdmitBlocker {
    /// When this blocker lifts, if known.
    pub fn until(self) -> Option<Instant> {
        match self {
            Self::Handshake | Self::Retiring => None,
            Self::Spacing { until } | Self::ServerHold { until } => Some(until),
            Self::AddressBudget { until, .. } | Self::DeviceBudget { until } => until,
        }
    }
}

/// One server tick (`World.TICKRATE`, `World.ts:120`).
const SERVER_TICK: Duration = Duration::from_millis(600);

/// Minimum gap between two login attempts, measured from the moment each
/// attempt starts (its connect). This is a host policy, not a server rule:
/// the engine has no spacing requirement, and two ticks of spacing alone
/// would not keep two attempts in separate admission batches, because
/// network delay can bunch or split them. Batches are kept apart by the
/// one-in-flight rule instead: a successful handshake returns only after
/// `processLogins` answered it, so the next attempt starts after that
/// tick. The spacing only stops a fleet of fast handshakes (about 0.4 s
/// on a local engine) from following each other back to back.
pub const LOGIN_START_SPACING: Duration = Duration::from_millis(2 * SERVER_TICK.as_millis() as u64);

/// Longest one login handshake may hold the in-flight slot, measured from
/// its start. This is a host policy. The 30 s matches the read timeouts on
/// both ends: the original client's `setSoTimeout(30000)`
/// (`ClientStream.java:47`, this client's [`READ_TIMEOUT`]) and the engine
/// destroying a socket silent for 30 s (`TcpServer.ts:19,61-67`). Neither
/// bounds a whole multi-step handshake; this deadline does. The slot worker
/// hands the deadline from [`LoginQueue::start_attempt`] to the client,
/// which stops the connect and every read and write of the handshake at it.
pub const HANDSHAKE_HOLD: Duration = READ_TIMEOUT;

/// How long after a handshake's deadline the queue waits before requesting
/// cancellation. The expired flight remains in `Retiring` until its owner
/// acknowledges the actual return; elapsed time alone never frees its slot.
pub const LEASE_SLACK: Duration = Duration::from_secs(1);

/// Production `rateLimitDeviceLogin` is 5 in a 15 s TTL (`>= 5` rejects,
/// so 4 grants then wait the remaining TTL). Each grant refreshes the
/// host reservation count; cooldown is measured from the latest actual
/// `client.login` return while any unreturned grant prevents expiry.
const UID_GRANT_CAP: usize = 4;
const UID_COOLDOWN: Duration = Duration::from_secs(15);

/// Not-head poll. `wait_for_permit` sleeps this; do not multiply by queue
/// depth (that invented a 2.5 s × position stall the engine does not have).
const QUEUE_POLL: Duration = Duration::from_millis(20);

/// Snapshot of a queued uid's place: `position` is 1-based among `total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuePos {
    pub position: u32,
    pub total: u32,
}

/// Login FIFO with focused-slot priority among eligible owners.
///
/// FIFO identity is a slot-owner token, not a device UID: two configured
/// accounts may share the same UID and must still own two independently
/// pollable places. Rate accounting remains keyed by UID because that is the
/// server's device limit.
#[derive(Debug)]
pub struct LoginQueue {
    spacing: Duration,
    max_in_flight: usize,
    handshake_hold: Duration,
    ip_cap: usize,
    ip_window: Duration,
    queue: VecDeque<QueueEntry>,
    preferred: Option<u64>,
    /// When the latest attempt actually started.
    last_start: Option<Instant>,
    /// Granted logins that have neither returned nor been abandoned, including
    /// started flights awaiting an actual-return acknowledgement.
    flights: Vec<Flight>,
    ip_count: usize,
    ip_last: Option<Instant>,
    throttle_until: Option<Instant>,
    by_uid: HashMap<i32, UidState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct QueueEntry {
    owner: u64,
    uid: i32,
    not_before: Option<Instant>,
}

/// One granted login, owned by its slot owner until it returns.
#[derive(Debug, Clone)]
struct Flight {
    owner: u64,
    uid: i32,
    granted: Instant,
    /// When the slot worker started the attempt ([`LoginQueue::start_attempt`]).
    started: Option<Instant>,
    /// Cancellation effect for the started attempt, taken into a poll result
    /// once when its lease expires.
    cancel: Option<LoginCancel>,
    /// The cancellation effect was returned; only the actual return releases
    /// this flight.
    retiring: bool,
}

impl Flight {
    /// When cancellation is requested. This deadline never removes a started
    /// flight: it remains in `Retiring` until the owner acknowledges return.
    fn lease_end(&self, hold: Duration) -> Instant {
        self.started.unwrap_or(self.granted) + hold + LEASE_SLACK
    }

    /// A grant reserves spacing until the owner actually starts it.
    fn pacing_start(&self) -> Instant {
        self.started.unwrap_or(self.granted)
    }
}

#[derive(Debug)]
struct UidState {
    count: usize,
    last: Option<Instant>,
}

impl LoginQueue {
    /// Construct a queue with an explicit start spacing, address permit
    /// cap, and address idle TTL. The default permits one login attempt at a
    /// time; a started flight that times out continues occupying its slot
    /// until its actual return is acknowledged. `ip_cap` counts completed
    /// attempts plus pending reservations, and a full `ip_window` starts at
    /// the latest actual login return only after no reservation remains.
    pub fn new(spacing: Duration, ip_cap: usize, ip_window: Duration) -> Self {
        assert!(ip_cap > 0, "ip_cap must be positive");
        Self {
            spacing,
            max_in_flight: 1,
            handshake_hold: HANDSHAKE_HOLD,
            ip_cap,
            ip_window,
            queue: VecDeque::new(),
            preferred: None,
            last_start: None,
            flights: Vec::new(),
            ip_count: 0,
            ip_last: None,
            throttle_until: None,
            by_uid: HashMap::new(),
        }
    }

    /// Replace [`HANDSHAKE_HOLD`] (regressions that wait for a lease to run
    /// out use a short one).
    pub fn with_handshake_hold(mut self, hold: Duration) -> Self {
        self.handshake_hold = hold;
        self
    }

    /// Enter one slot owner into the FIFO exactly once at its Queueing
    /// transition. Worker arrival is FIFO; the currently preferred owner is
    /// the sole exception and enters at the front.
    pub fn enqueue_owner(&mut self, owner: u64, uid: i32) {
        if self.queue.iter().any(|entry| entry.owner == owner) {
            return;
        }
        let entry = QueueEntry {
            owner,
            uid,
            not_before: None,
        };
        if self.preferred == Some(owner) {
            self.queue.push_front(entry);
        } else {
            self.queue.push_back(entry);
        }
    }

    /// Defer an already queued owner without reserving a handshake or charging
    /// an attempt. Its place is preserved, but eligible siblings may pass it.
    pub fn defer_owner_until(&mut self, owner: u64, until: Instant) {
        if let Some(entry) = self.queue.iter_mut().find(|entry| entry.owner == owner) {
            entry.not_before = Some(entry.not_before.map_or(until, |old| old.max(until)));
        }
    }

    /// Clear an owner's defer without changing its queue place.
    ///
    /// Returns whether a deadline was cleared.
    pub fn clear_owner_defer(&mut self, owner: u64) -> bool {
        let Some(entry) = self.queue.iter_mut().find(|entry| entry.owner == owner) else {
            return false;
        };
        entry.not_before.take().is_some()
    }

    /// Poll a slot-owner place already entered through
    /// [`Self::enqueue_owner`]. Cancellation effects must be fired by the
    /// caller after releasing the queue lock.
    pub fn poll_owner(&mut self, owner: u64, uid: i32, now: Instant) -> PollResult {
        let cancels = self.expire(now);
        let Some(index) = self.queue.iter().position(|entry| entry.owner == owner) else {
            return PollResult {
                permit: Permit::Wait(QUEUE_POLL),
                cancels,
            };
        };
        debug_assert_eq!(self.queue[index].uid, uid);
        if self.eligible_head_index(now) != Some(index) {
            let permit =
                self.head_blocker(owner, now)
                    .map_or(Permit::Wait(QUEUE_POLL), |blocker| {
                        Permit::Wait(
                            blocker
                                .until()
                                .map_or(QUEUE_POLL, |until| until.saturating_duration_since(now)),
                        )
                    });
            return PollResult { permit, cancels };
        }
        let permit = match self.blocker(uid, now) {
            Some(blocker) => Permit::Wait(
                blocker
                    .until()
                    .map_or(QUEUE_POLL, |until| until.saturating_duration_since(now)),
            ),
            None => {
                self.grant(index, now);
                Permit::Grant
            }
        };
        PollResult { permit, cancels }
    }

    /// Where a slot owner sits in the queue. `position` is 1-based; a
    /// granted owner is popped and no longer present.
    pub fn status_owner(&self, owner: u64) -> Option<QueuePos> {
        let i = self.queue.iter().position(|entry| entry.owner == owner)?;
        Some(QueuePos {
            position: (i as u32) + 1,
            total: self.queue.len() as u32,
        })
    }

    /// What keeps `owner` from starting at `now`: its active defer, its own
    /// device budget when it yields to another device, or the admission blocker
    /// for the first eligible queued owner. `None` when it is behind another
    /// eligible owner and its selected blocker is not its own device budget,
    /// or the eligible head could start now.
    pub fn head_blocker(&self, owner: u64, now: Instant) -> Option<AdmitBlocker> {
        let index = self.queue.iter().position(|entry| entry.owner == owner)?;
        let entry = self.queue[index];
        if let Some(until) = entry.not_before.filter(|until| *until > now) {
            return self
                .blocker(entry.uid, now)
                .or(Some(AdmitBlocker::Spacing { until }));
        }
        if self.eligible_head_index(now) != Some(index) {
            return match self.blocker(entry.uid, now) {
                Some(blocker @ AdmitBlocker::DeviceBudget { .. }) => Some(blocker),
                _ => None,
            };
        }
        self.blocker(entry.uid, now)
    }

    /// The first owner past its defer whose selected admission blocker is not
    /// its own device budget. If every otherwise eligible owner is blocked by
    /// its device budget, keep the first so its poll can wait for that cooldown.
    fn eligible_head_index(&self, now: Instant) -> Option<usize> {
        let mut first_device_blocked = None;
        for (index, entry) in self.queue.iter().enumerate() {
            if entry.not_before.is_some_and(|until| until > now) {
                continue;
            }
            first_device_blocked.get_or_insert(index);
            if !matches!(
                self.blocker(entry.uid, now),
                Some(AdmitBlocker::DeviceBudget { .. })
            ) {
                return Some(index);
            }
        }
        first_device_blocked
    }

    /// Drop one slot owner's place. Other owners with the same device UID
    /// remain queued.
    pub fn leave_owner(&mut self, owner: u64) -> bool {
        let before = self.queue.len();
        self.queue.retain(|entry| entry.owner != owner);
        self.queue.len() != before
    }

    /// Give one slot owner focused priority without manufacturing membership.
    pub fn prefer_owner(&mut self, owner: u64) {
        self.set_preferred_owner(Some(owner));
    }

    /// Remember the focused slot owner for subsequent handshakes.
    pub fn set_preferred_owner(&mut self, owner: Option<u64>) {
        self.preferred = owner;
        if let Some(owner) = owner {
            if self.queue.iter().any(|entry| entry.owner == owner) {
                let entry = self
                    .queue
                    .iter()
                    .find(|entry| entry.owner == owner)
                    .copied()
                    .expect("queued owner exists");
                self.queue.retain(|entry| entry.owner != owner);
                self.queue.push_front(entry);
            }
        }
    }

    /// Mark `owner`'s granted login as started now, its connect about to
    /// begin. Start spacing counts from here, so a worker delayed between
    /// its grant and its connect cannot start closer than the spacing to the
    /// previous attempt. Returns the deadline by which the attempt must stop
    /// all socket I/O, or `None` if the grant's lease already ran out
    /// (nothing may be attempted on it; the owner queues again). The queue
    /// returns a cancellation effect from a later poll if the attempt is
    /// still running at the lease end, and retains the flight until its
    /// actual return is acknowledged.
    pub fn start_attempt(
        &mut self,
        owner: u64,
        now: Instant,
        cancel: LoginCancel,
    ) -> Option<Instant> {
        let index = self
            .flights
            .iter()
            .position(|flight| flight.owner == owner && flight.started.is_none())?;
        if self.flights[index].lease_end(self.handshake_hold) <= now {
            let flight = self.flights.remove(index);
            self.release_reservation(flight.uid);
            return None;
        }
        let flight = &mut self.flights[index];
        flight.started = Some(now);
        flight.cancel = Some(cancel);
        self.last_start = Some(self.last_start.map_or(now, |last| last.max(now)));
        Some(now + self.handshake_hold)
    }

    /// Record the actual return of `owner`'s login call. Success, error and
    /// `Retiring` returns all count once as an attempt. A timeout alone never
    /// settles or releases the flight.
    pub fn acknowledge_login_return(&mut self, owner: u64, now: Instant) -> bool {
        let Some(i) = self.flights.iter().position(|flight| flight.owner == owner) else {
            return false;
        };
        let flight = self.flights.remove(i);
        let started = flight.pacing_start();
        self.last_start = Some(self.last_start.map_or(started, |last| last.max(started)));
        self.settle(flight.uid, now);
        true
    }

    /// Give back `owner`'s grant that never started a login. This removes its
    /// reservation without refreshing either server TTL.
    pub fn abandon_permit(&mut self, owner: u64) -> bool {
        let Some(i) = self
            .flights
            .iter()
            .position(|flight| flight.owner == owner && flight.started.is_none())
        else {
            return false;
        };
        let flight = self.flights.remove(i);
        self.release_reservation(flight.uid);
        true
    }

    /// Front-first copy of queued device UIDs (tests / panel diagnostics).
    pub fn queued_uids(&self) -> Vec<i32> {
        self.queue.iter().map(|entry| entry.uid).collect()
    }

    /// Pause all sibling attempts after the server reports an address/device
    /// login throttle. Repeated reports may extend, but never shorten, it.
    pub fn hold_for(&mut self, now: Instant, duration: Duration) {
        let deadline = now + duration;
        self.throttle_until = Some(
            self.throttle_until
                .map_or(deadline, |old| old.max(deadline)),
        );
    }

    /// The server TTLs run from an attempt's actual return.
    fn settle(&mut self, uid: i32, at: Instant) {
        if let Some(state) = self.by_uid.get_mut(&uid) {
            state.last = Some(state.last.map_or(at, |last| last.max(at)));
        }
        self.ip_last = Some(self.ip_last.map_or(at, |last| last.max(at)));
    }

    /// Remove an unused permit's address and device reservations without
    /// starting either server TTL.
    fn release_reservation(&mut self, uid: i32) {
        let unused_uid = {
            let state = self.by_uid.get_mut(&uid).expect("a granted uid is tracked");
            state.count = state
                .count
                .checked_sub(1)
                .expect("pending uid grant is counted");
            state.count == 0 && state.last.is_none()
        };
        self.ip_count = self
            .ip_count
            .checked_sub(1)
            .expect("pending address grant is counted");
        if unused_uid && !self.flights.iter().any(|flight| flight.uid == uid) {
            self.by_uid.remove(&uid);
        }
    }

    /// Expire unstarted reservations and move timed-out started flights into
    /// `Retiring`. The returned cancellation effects are fired by the caller
    /// only after it releases the queue lock.
    fn expire(&mut self, now: Instant) -> Vec<LoginCancel> {
        let mut cancels = Vec::new();
        let hold = self.handshake_hold;
        let mut i = 0;
        while i < self.flights.len() {
            if self.flights[i].lease_end(hold) > now {
                i += 1;
                continue;
            }
            if self.flights[i].started.is_none() {
                let flight = self.flights.remove(i);
                self.release_reservation(flight.uid);
                continue;
            }
            if !self.flights[i].retiring {
                self.flights[i].retiring = true;
                cancels.push(
                    self.flights[i]
                        .cancel
                        .take()
                        .expect("a started flight owns its cancellation token"),
                );
            }
            i += 1;
        }
        self.prune_uid(now);
        if self.throttle_until.is_some_and(|until| until <= now) {
            self.throttle_until = None;
        }
        if self.address_idle(now) {
            self.ip_count = 0;
            self.ip_last = None;
        }
        cancels
    }

    /// The address count has gone a whole idle TTL without an attempt.
    fn address_idle(&self, now: Instant) -> bool {
        self.flights.is_empty()
            && self
                .ip_last
                .is_some_and(|last| now.saturating_duration_since(last) >= self.ip_window)
    }

    /// The constraint that releases `uid` last, or `None` when it may start
    /// now. A limit that waits for the in-flight login ranks by the least it
    /// can still take (its whole TTL after that return).
    fn blocker(&self, uid: i32, now: Instant) -> Option<AdmitBlocker> {
        let mut worst: Option<(AdmitBlocker, Instant)> = None;
        let mut consider = |blocker: AdmitBlocker, release: Instant| {
            if worst.is_none_or(|(_, latest)| release > latest) {
                worst = Some((blocker, release));
            }
        };

        let mut has_retiring_flight = false;
        let in_flight = self
            .flights
            .iter()
            .filter(|flight| {
                let expired = flight.lease_end(self.handshake_hold) <= now;
                let retiring = flight.retiring || (flight.started.is_some() && expired);
                has_retiring_flight |= retiring;
                retiring || !expired
            })
            .count();
        if in_flight >= self.max_in_flight {
            consider(
                if has_retiring_flight {
                    AdmitBlocker::Retiring
                } else {
                    AdmitBlocker::Handshake
                },
                now,
            );
        } else if let Some(until) = self
            .last_start
            .into_iter()
            .chain(self.flights.iter().map(Flight::pacing_start))
            .max()
            .map(|last| last + self.spacing)
            .filter(|until| *until > now)
        {
            consider(AdmitBlocker::Spacing { until }, until);
        }
        if let Some(until) = self.throttle_until.filter(|until| *until > now) {
            consider(AdmitBlocker::ServerHold { until }, until);
        }
        if self.ip_count >= self.ip_cap && !self.address_idle(now) {
            let until = self.flights.is_empty().then(|| {
                self.ip_last
                    .expect("address ack time exists when cap is reached")
                    + self.ip_window
            });
            consider(
                AdmitBlocker::AddressBudget {
                    attempts: self.ip_count as u32,
                    until,
                },
                until.unwrap_or(now + self.ip_window),
            );
        }
        if let Some(state) = self
            .by_uid
            .get(&uid)
            .filter(|state| state.count >= UID_GRANT_CAP)
        {
            if self.flights.iter().any(|flight| flight.uid == uid) {
                consider(
                    AdmitBlocker::DeviceBudget { until: None },
                    now + UID_COOLDOWN,
                );
            } else if let Some(until) = state
                .last
                .map(|last| last + UID_COOLDOWN)
                .filter(|until| *until > now)
            {
                consider(AdmitBlocker::DeviceBudget { until: Some(until) }, until);
            }
        }
        worst.map(|(blocker, _)| blocker)
    }

    fn grant(&mut self, queue_index: usize, now: Instant) {
        let entry = self
            .queue
            .remove(queue_index)
            .expect("the eligible queue entry exists");
        debug_assert!(entry.not_before.is_none_or(|until| until <= now));
        let owner = entry.owner;
        let uid = entry.uid;
        self.ip_count += 1;

        let pending = self.flights.iter().any(|flight| flight.uid == uid);
        let state = self.by_uid.entry(uid).or_insert(UidState {
            count: 0,
            last: None,
        });
        if state.count >= UID_GRANT_CAP {
            // Cooldown has elapsed; restart the uid window.
            debug_assert!(!pending);
            state.count = 0;
            state.last = None;
        }
        state.count += 1;
        self.flights.push(Flight {
            owner,
            uid,
            granted: now,
            started: None,
            cancel: None,
            retiring: false,
        });
    }

    /// Drop every uid accounting row after 15 s idle when it has no pending
    /// permit. Queue identity is stored separately, so an expired waiting uid
    /// keeps its FIFO place while its partial counter resets.
    fn prune_uid(&mut self, now: Instant) {
        let flights = &self.flights;
        self.by_uid.retain(|uid, state| {
            flights.iter().any(|flight| flight.uid == *uid)
                || state
                    .last
                    .is_some_and(|last| now.saturating_duration_since(last) < UID_COOLDOWN)
        });
    }
}

impl Default for LoginQueue {
    fn default() -> Self {
        // The engine's configured address threshold 30 rejects the 30th
        // attempt, hence 29 grants / 60 s idle.
        Self::new(LOGIN_START_SPACING, 29, Duration::from_secs(60))
    }
}

/// First retry after a transport failure or a world-full refusal.
const RETRY_BASE: Duration = Duration::from_secs(5);
/// Longest retry delay: the engine's address login-attempt TTL
/// (`World.ts:176`, 60 s). After that much quiet the server has forgotten
/// this address's earlier attempts.
const RETRY_CAP: Duration = Duration::from_secs(60);

/// One slot's escalating retry delays. Reset after a successful login.
#[derive(Debug, Default)]
pub struct LoginBackoff {
    throttle_hits: u32,
    retry_hits: u32,
}

impl LoginBackoff {
    pub fn new() -> Self {
        Self::default()
    }

    /// Delay after a response-16 (too many login attempts) rejection:
    /// 20 s + 45 s per prior hit.
    pub fn throttle_delay(&mut self) -> Duration {
        let delay = self.next_throttle_delay();
        self.throttle_hits += 1;
        delay
    }

    /// What the next [`Self::throttle_delay`] returns, without counting a
    /// hit: the shared hold a response 16 publishes when its login returns.
    pub fn next_throttle_delay(&self) -> Duration {
        Duration::from_secs(20) + Duration::from_secs(45 * u64::from(self.throttle_hits))
    }

    /// Delay after a failed connection or a full world: 5, 10, 20, 40, then
    /// 60 s, each scaled by a jitter of 80–120 % taken from `entropy` and
    /// never above 60 s, so slots that failed together retry apart.
    pub fn retry_delay(&mut self, entropy: u32) -> Duration {
        let doublings = self.retry_hits.min(4);
        self.retry_hits = self.retry_hits.saturating_add(1);
        let nominal = (RETRY_BASE * (1 << doublings)).min(RETRY_CAP);
        let permille = 800 + u64::from(entropy) % 401;
        let jittered = Duration::from_millis(nominal.as_millis() as u64 * permille / 1000);
        jittered.min(RETRY_CAP)
    }

    pub fn reset(&mut self) {
        self.throttle_hits = 0;
        self.retry_hits = 0;
    }
}
