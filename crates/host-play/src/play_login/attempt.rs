//! One login attempt: its begin and finish against the lifecycle, the
//! clean-release pacing after a client exit, and the login identity sync.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::lifecycle::{
    AbortedAttempt, HandshakeKind, Intent, IntentCommand, LoginLatch, SessionEndCause,
    SessionEventOut, TransportFailure, WorldChoice as IntentWorldChoice,
};
use client::client::LoginError;
use client::io::client_stream::LoginCancel;

use super::lifecycle::{CleanExit, SlotLifecycle};

#[cfg(test)]
use super::lifecycle::K4CancelGuard;
use super::*;
impl SlotArm {
    pub(crate) fn login_attempt_is_current(
        &self,
        command: IntentCommand,
        world_generation: u64,
    ) -> bool {
        self.lifecycle
            .lock()
            .mailbox
            .attempt_is_current(command, world_generation)
            && !self.stop.load(Ordering::Acquire)
    }

    pub fn world_choice(&self) -> Option<u16> {
        let world = self.lifecycle.lock().mailbox.snapshot().world();
        match world {
            IntentWorldChoice::Automatic => None,
            IntentWorldChoice::World(number) => Some(number),
        }
    }

    pub(crate) fn world_generation(&self) -> u64 {
        self.lifecycle.lock().mailbox.snapshot().world_generation()
    }

    pub(crate) fn has_clean_release(&self) -> bool {
        self.lifecycle.lock().clean_exit.is_some()
    }

    /// Start only if the command and endpoint are still current after the
    /// FIFO grant. The queue's token becomes the mailbox's cancellation
    /// effect before any socket connect starts.
    pub(crate) fn begin_attempt(
        &self,
        command: IntentCommand,
        world_generation: u64,
        cancel: LoginCancel,
    ) -> bool {
        let mut lifecycle = self.lifecycle.lock();
        if self.stop.load(Ordering::Acquire)
            || !lifecycle
                .mailbox
                .attempt_is_current(command, world_generation)
        {
            return false;
        }
        lifecycle.attempt = Some(cancel);
        lifecycle.last_queue = None;
        let kind = if lifecycle.mailbox.reconnects() {
            HandshakeKind::Reconnect
        } else {
            HandshakeKind::Fresh
        };
        let world = match lifecycle.mailbox.snapshot().world() {
            IntentWorldChoice::Automatic => None,
            IntentWorldChoice::World(number) => Some(number),
        };
        lifecycle.slot_event(SessionEventOut::AttemptStarted { kind, world });
        true
    }

    /// An expired unused grant has no network or queue settlement to retire.
    pub(crate) fn clear_unused_attempt(&self) {
        self.lifecycle.lock().attempt = None;
    }

    /// The sole post-login handoff, before any Ready publication. A late,
    /// cancelled or superseded success cannot be promoted to a session; an
    /// error still reaches the owner's status/retry path when its deadline
    /// passed, so a timed-out handshake names its actual failure.
    pub(crate) fn finish_attempt(
        &self,
        command: IntentCommand,
        world_generation: u64,
        deadline: Instant,
        cancel: &LoginCancel,
        result: &Result<(), LoginError>,
    ) -> bool {
        let mut lifecycle = self.lifecycle.lock();
        lifecycle.attempt = None;
        lifecycle.last_queue = None;
        let cancelled = cancel.is_cancelled();
        let expired = Instant::now() >= deadline;
        let owned = !self.stop.load(Ordering::Acquire)
            && lifecycle
                .mailbox
                .attempt_is_current(command, world_generation);
        let current = owned && !cancelled && !expired;
        if !current {
            let reason = if result.is_ok() && expired {
                AbortedAttempt::LateSuccess
            } else if expired {
                AbortedAttempt::Deadline
            } else {
                AbortedAttempt::Cancelled
            };
            lifecycle.slot_event(SessionEventOut::HandshakeAborted { reason });
        } else if result.is_ok() {
            let kind = if lifecycle.mailbox.reconnects() {
                HandshakeKind::Reconnect
            } else {
                HandshakeKind::Fresh
            };
            lifecycle.login_succeeded(command, kind);
        } else if let Err(error) = result {
            record_failed_attempt(&mut lifecycle, error);
        }
        current || (owned && result.is_err())
    }

    /// Classify and settle one client exit using the same K4 snapshot as
    /// concurrent Logout/Stop intent dispatch.
    pub(crate) fn observe_client_exit(
        &self,
        cause: SessionEndCause,
        resumable: bool,
        host: &str,
        port: u16,
        now: Instant,
    ) -> (
        bool,
        Option<LoginLatchReason>,
        Option<UnexpectedLogoutRecord>,
    ) {
        let mut lifecycle = self.lifecycle.lock();
        let stopping = self.stop.load(Ordering::Acquire);
        let snapshot = lifecycle.mailbox.snapshot();
        let latch = snapshot.latch().map(|reason| match reason {
            LoginLatch::OperatorLogout => LoginLatchReason::OperatorLogout,
            LoginLatch::PersistedLogout => LoginLatchReason::PersistedLogout,
            LoginLatch::RepeatGuard {
                count,
                window_seconds,
            } => LoginLatchReason::RepeatedUnexpectedLogouts {
                count,
                window_seconds,
            },
        });
        if !lifecycle.mailbox.session_online() {
            // An offline client cannot mint another session boundary, but a
            // later dirty transport observation invalidates clean-release
            // evidence retained from its last boundary.
            if !cause.is_clean() {
                lifecycle.clean_exit = None;
            }
            return (stopping, latch, None);
        }
        lifecycle.clean_exit = cause.is_clean().then(|| CleanExit {
            observed: now,
            not_before: now + host::login_queue::LOGIN_START_SPACING,
            host: host.to_owned(),
            port,
            uid: self.uid.load(Ordering::Relaxed),
            world_generation: snapshot.world_generation(),
        });
        let repeat = if !stopping && cause.counts_toward_repeat_guard() {
            lifecycle.record_unexpected_logout_at(now)
        } else {
            None
        };
        lifecycle.observe_exit(cause, resumable);
        (stopping, latch, repeat)
    }

    pub(crate) fn clean_release_admission_at(
        &self,
        host: &str,
        port: u16,
        now: Instant,
    ) -> Option<Instant> {
        let mut lifecycle = self.lifecycle.lock();
        let snapshot = lifecycle.mailbox.snapshot();
        let exit = lifecycle.clean_exit.as_mut()?;
        if !snapshot.login_wanted()
            || self.stop.load(Ordering::Acquire)
            || exit.host != host
            || exit.port != port
            || exit.uid != self.uid.load(Ordering::Relaxed)
            || exit.world_generation != snapshot.world_generation()
            || now.saturating_duration_since(exit.observed) >= CLEAN_RELEASE_BUDGET
        {
            lifecycle.clean_exit = None;
            return None;
        }
        Some(exit.not_before)
    }

    pub(crate) fn defer_clean_release_at(
        &self,
        error: &LoginError,
        command: IntentCommand,
        host: &str,
        port: u16,
        now: Instant,
    ) -> Option<Duration> {
        if error.code != 5 {
            return None;
        }
        self.clean_release_admission_at(host, port, now)?;
        let mut lifecycle = self.lifecycle.lock();
        if lifecycle.mailbox.snapshot().cancellation() != command.cancellation() {
            return None;
        }
        let exit = lifecycle.clean_exit.as_mut()?;
        let next = now + CLEAN_RELEASE_CADENCE;
        if next >= exit.observed + CLEAN_RELEASE_BUDGET {
            lifecycle.clean_exit = None;
            return None;
        }
        exit.not_before = next;
        Some(CLEAN_RELEASE_CADENCE)
    }

    /// The credential value and its invalidation share K4 with publication.
    /// A start cannot authorize old credentials against a newly saved value.
    pub(crate) fn sync_login_identity(&self, uid: i32, password: &str) {
        let cancel = {
            #[cfg(test)]
            let mut lifecycle = K4CancelGuard::new(
                self.lifecycle.lock(),
                self.assert_cancel_order.load(Ordering::Relaxed),
            );
            #[cfg(not(test))]
            let mut lifecycle = self.lifecycle.lock();
            let uid_changed = self.uid.swap(uid, Ordering::Relaxed) != uid;
            let password_changed = {
                let mut current = self.password.lock();
                if **current != *password {
                    *current = Arc::from(password);
                    true
                } else {
                    false
                }
            };
            if !uid_changed && !password_changed {
                return;
            }
            let receipt = lifecycle
                .mailbox
                .post(Intent::LoginIdentityChanged)
                .expect("slot identity change generation exhausted");
            if uid_changed {
                lifecycle.clean_exit = None;
            }
            lifecycle.last_queue = None;
            lifecycle.slot_event(SessionEventOut::IntentApplied {
                generation: receipt.generation(),
            });
            lifecycle.attempt.clone()
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        self.retry_wake.notify_all();
    }
}

/// Record a failed handshake's abort or refusal on the slot's event stream.
pub(crate) fn record_failed_attempt(lifecycle: &mut SlotLifecycle, error: &LoginError) {
    if let Some(transport) = error.transport.as_ref() {
        lifecycle.slot_event(SessionEventOut::HandshakeAborted {
            reason: AbortedAttempt::Transport(TransportFailure::classify(transport)),
        });
    } else if let Ok(code) = u8::try_from(error.code) {
        lifecycle.slot_event(SessionEventOut::HandshakeRefused {
            code,
            retry_after: error.retry_after,
        });
    }
}
