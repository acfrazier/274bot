//! The slot's locked lifecycle: its frozen mailbox, the one running
//! handshake, the session gate, owner-clock evidence, and the test-only
//! cancel guards that watch them.

use std::collections::VecDeque;
use std::time::Instant;

use api::identity::{Event, Scope, SessionKey, SlotKey};
use api::lifecycle::{
    HandshakeKind, IntentCommand, IntentMailbox, LifecycleFact, LoginLatch, SessionEndCause,
    SessionEventOut, SessionGate, WorldChoice as IntentWorldChoice,
};
use client_adapter::io::client_stream::LoginCancel;

use super::*;
pub(crate) struct CleanExit {
    pub(crate) observed: Instant,
    pub(crate) not_before: Instant,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) uid: i32,
    pub(crate) world_generation: u64,
}

/// Maximum unconsumed session boundaries per slot. Overflow drops the oldest
/// boundary and reports its count with the next consuming read.
pub(crate) const SESSION_BOUNDARY_LIMIT: usize = 32;

/// The frozen mailbox, the one currently running handshake, and owner-clock
/// evidence share one lock. Posting an invalidating row takes its cancel
/// handle under this lock and fires it only after dropping the lock.
pub(crate) struct SlotLifecycle {
    pub(crate) mailbox: IntentMailbox,
    pub(crate) session: SessionGate,
    pub(crate) last_session: Option<SessionKey>,
    pub(crate) scene_ready: bool,
    /// The public world the slot's client is configured for: the world
    /// the next handshake logs in to.
    pub(crate) configured_world: Option<u16>,
    /// The public world the current session logged in to (copied from
    /// `configured_world` at its handshake), bound to that session.
    pub(crate) session_world: Option<u16>,
    pub(crate) latest_event: Option<Event<SessionEventOut>>,
    /// Bounded, chronological unconsumed session boundaries. Overflow is
    /// counted separately rather than silently replacing an unread boundary.
    pub(crate) pending_session_ends: VecDeque<Event<SessionEventOut>>,
    pub(crate) missed_session_ends: u64,
    pub(crate) last_queue: Option<SessionEventOut>,
    pub(crate) attempt: Option<LoginCancel>,
    pub(crate) unexpected_logout_times: [Option<Instant>; UNEXPECTED_LOGOUT_THRESHOLD],
    /// Logout/turnover policy captured before SessionExited clears its command;
    /// current script activity is sampled when the boundary is consumed.
    pub(crate) boundary_work_allowed: Option<bool>,
    pub(crate) clean_exit: Option<CleanExit>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(crate) file_logout_sent: Option<(api::lifecycle::IntentGeneration, SessionKey)>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(crate) file_logout_clean: bool,
}

impl SlotLifecycle {
    pub(crate) fn slot_event(&mut self, payload: SessionEventOut) {
        self.latest_event = Some(Event::new(Scope::Slot(self.session.slot()), None, payload));
    }

    pub(crate) fn session_event(&mut self, payload: SessionEventOut) {
        if let Some(key) = self.session.current() {
            self.session
                .observe(key, &payload)
                .expect("owner stamped current session");
            let event = Event::new(Scope::Session(key), None, payload);
            if matches!(payload, SessionEventOut::SessionEnded { .. }) {
                if self.pending_session_ends.len() == SESSION_BOUNDARY_LIMIT {
                    self.pending_session_ends.pop_front();
                    self.missed_session_ends = self.missed_session_ends.saturating_add(1);
                }
                self.pending_session_ends.push_back(event.clone());
            }
            self.latest_event = Some(event);
        }
    }
}

impl SlotLifecycle {
    pub(crate) fn login_succeeded(&mut self, command: IntentCommand, kind: HandshakeKind) {
        self.mailbox
            .observe(LifecycleFact::LoginSucceeded)
            .expect("slot success generation exhausted");
        self.mailbox.acknowledge_login(command);
        self.clean_exit = None;
        let next = match self.last_session {
            Some(previous) => previous.next().expect("session epoch exhausted"),
            None => SessionKey::first(self.session.slot()),
        };
        self.session
            .begin(next)
            .expect("owner minted a new session");
        self.last_session = Some(next);
        self.scene_ready = false;
        self.session_world = self.configured_world;
        self.last_queue = None;
        self.slot_event(SessionEventOut::HandshakeOk { kind });
    }

    pub(crate) fn observe_exit(&mut self, cause: SessionEndCause, resumable: bool) {
        if !self.mailbox.session_online() {
            return;
        }
        let snapshot = self.mailbox.snapshot();
        self.boundary_work_allowed = Some(
            !snapshot.logout_wanted()
                && !snapshot.turnover_pending()
                && !matches!(
                    snapshot.latch(),
                    Some(LoginLatch::OperatorLogout | LoginLatch::PersistedLogout)
                ),
        );
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        {
            self.file_logout_clean = cause.is_clean()
                && self
                    .file_logout_sent
                    .is_some_and(|(_, session)| self.session.current() == Some(session));
        }
        self.session_event(SessionEventOut::SessionEnded { cause, resumable });
        self.scene_ready = false;
        self.mailbox
            .observe(LifecycleFact::SessionExited {
                clean: cause.is_clean(),
                resumable,
            })
            .expect("slot session exit generation exhausted");
    }

    pub(crate) fn record_unexpected_logout_at(
        &mut self,
        now: Instant,
    ) -> Option<UnexpectedLogoutRecord> {
        let snapshot = self.mailbox.snapshot();
        if snapshot.latch().is_some() || snapshot.logout_wanted() || snapshot.turnover_pending() {
            return None;
        }
        let mut retained = [None; UNEXPECTED_LOGOUT_THRESHOLD];
        let mut count = 0;
        for timestamp in self.unexpected_logout_times.iter().flatten().copied() {
            if now.saturating_duration_since(timestamp) <= UNEXPECTED_LOGOUT_WINDOW {
                retained[count] = Some(timestamp);
                count += 1;
            }
        }
        if count < UNEXPECTED_LOGOUT_THRESHOLD {
            retained[count] = Some(now);
            count += 1;
        }
        self.unexpected_logout_times = retained;
        let latched = count >= UNEXPECTED_LOGOUT_THRESHOLD;
        if latched {
            self.mailbox
                .observe(LifecycleFact::RepeatGuardTripped {
                    count: count as u8,
                    window_seconds: UNEXPECTED_LOGOUT_WINDOW.as_secs(),
                })
                .expect("slot repeat-guard generation exhausted");
            self.clean_exit = None;
        }
        Some(UnexpectedLogoutRecord { count, latched })
    }
}

#[cfg(test)]
pub(crate) type WorkerStartGate = (
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
);
#[cfg(test)]
pub(crate) type RetryRaceGate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);
#[cfg(test)]
pub(crate) type WorkerQueuePanicGate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

/// Watches an explicitly armed test's token from K4 entry until unlock.
/// Drop catches even a second, direct `cancel()` inserted inside the lock.
#[cfg(test)]
pub(crate) struct K4CancelGuard<'a> {
    pub(crate) lifecycle: parking_lot::MutexGuard<'a, SlotLifecycle>,
    pub(crate) pending: Option<LoginCancel>,
}

#[cfg(test)]
impl<'a> K4CancelGuard<'a> {
    pub(crate) fn new(
        lifecycle: parking_lot::MutexGuard<'a, SlotLifecycle>,
        enabled: bool,
    ) -> Self {
        let pending = enabled
            .then(|| lifecycle.attempt.as_ref())
            .flatten()
            .filter(|cancel| !cancel.is_cancelled())
            .cloned();
        Self { lifecycle, pending }
    }
}

#[cfg(test)]
impl std::ops::Deref for K4CancelGuard<'_> {
    type Target = SlotLifecycle;

    fn deref(&self) -> &Self::Target {
        &self.lifecycle
    }
}

#[cfg(test)]
impl std::ops::DerefMut for K4CancelGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.lifecycle
    }
}

#[cfg(test)]
impl Drop for K4CancelGuard<'_> {
    fn drop(&mut self) {
        if let Some(cancel) = &self.pending {
            assert!(
                !cancel.is_cancelled(),
                "login token fired while K4 was held"
            );
        }
    }
}
/// Watches an armed test's queue cancellation effects until K1 unlocks.
#[cfg(test)]
pub(crate) struct K1CancelGuard<'a> {
    pub(crate) queue: parking_lot::MutexGuard<'a, LoginQueue>,
    pub(crate) pending: Vec<LoginCancel>,
    pub(crate) enabled: bool,
}

#[cfg(test)]
impl<'a> K1CancelGuard<'a> {
    pub(crate) fn new(queue: parking_lot::MutexGuard<'a, LoginQueue>, enabled: bool) -> Self {
        Self {
            queue,
            pending: Vec::new(),
            enabled,
        }
    }

    pub(crate) fn watch(&mut self, cancels: &[LoginCancel]) {
        if self.enabled {
            self.pending.extend(
                cancels
                    .iter()
                    .filter(|cancel| !cancel.is_cancelled())
                    .cloned(),
            );
        }
    }
}

#[cfg(test)]
impl std::ops::Deref for K1CancelGuard<'_> {
    type Target = LoginQueue;

    fn deref(&self) -> &Self::Target {
        &self.queue
    }
}

#[cfg(test)]
impl std::ops::DerefMut for K1CancelGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.queue
    }
}

#[cfg(test)]
impl Drop for K1CancelGuard<'_> {
    fn drop(&mut self) {
        for cancel in &self.pending {
            assert!(
                !cancel.is_cancelled(),
                "login token fired while K1 was held"
            );
        }
    }
}

impl SlotLifecycle {
    /// A fresh lifecycle for `slot`, with its mailbox set to the spawn want.
    pub(crate) fn new(slot: SlotKey, want_login: bool) -> Self {
        Self {
            mailbox: IntentMailbox::new(want_login, IntentWorldChoice::Automatic),
            session: SessionGate::new(slot),
            last_session: None,
            scene_ready: false,
            configured_world: None,
            session_world: None,
            latest_event: None,
            pending_session_ends: VecDeque::new(),
            missed_session_ends: 0,
            last_queue: None,
            attempt: None,
            unexpected_logout_times: [None; UNEXPECTED_LOGOUT_THRESHOLD],
            clean_exit: None,
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            file_logout_sent: None,
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            file_logout_clean: false,
            boundary_work_allowed: None,
        }
    }
}
