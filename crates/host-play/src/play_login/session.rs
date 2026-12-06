//! Session scene and hold events: the owner stamps each readiness, hold and
//! boundary as its own session event, and the logout/relog decisions read them.

use std::sync::atomic::Ordering;

use api::identity::{Event, SessionKey, SlotKey};
use api::lifecycle::{
    HoldReason, Intent, IntentCommand, LifecycleFact, LoginIntent, LoginRefusal, ParkReason,
    SessionEndCause, SessionEventOut, SessionGate,
};

#[cfg(test)]
use super::lifecycle::K4CancelGuard;
use super::*;
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
use api::lifecycle::LoginLatch;
/// One scene observation and the holds that apply to the session.
#[derive(Clone, Copy, Default)]
pub(crate) struct SessionObservation {
    pub(crate) ready: bool,
    pub(crate) welcome_hold: bool,
    pub(crate) guardian_hold: bool,
    pub(crate) boundary_hold: bool,
}

impl SlotArm {
    /// The owner-authorized session; absent once it ends.
    pub fn session_key(&self) -> Option<SessionKey> {
        self.lifecycle.lock().session.current()
    }

    /// The current session once its scene is ready, with the public world
    /// it logged in to (`None` on a local server): read under one lock, so
    /// the key, the readiness and the world describe the same session. A
    /// session that has not reached its scene yet, or none, is `None`.
    pub fn ready_session(&self) -> Option<(SessionKey, Option<u16>)> {
        let lifecycle = self.lifecycle.lock();
        let key = lifecycle.session.current()?;
        lifecycle
            .scene_ready
            .then_some((key, lifecycle.session_world))
    }

    /// Record the public world the slot's client is configured for; the
    /// next session to log in is bound to it.
    pub(crate) fn note_configured_world(&self, world: u16) {
        self.lifecycle.lock().configured_world = Some(world);
    }

    /// The slot identity minted when this arm was created; every lifecycle
    /// event of this arm is scoped to it.
    pub fn slot(&self) -> SlotKey {
        self.lifecycle.lock().session.slot()
    }

    /// Borrow the actual session gate while its owner lock remains held.
    pub(crate) fn session_gate(&self) -> parking_lot::MappedMutexGuard<'_, SessionGate> {
        parking_lot::MutexGuard::map(self.lifecycle.lock(), |lifecycle| &mut lifecycle.session)
    }

    /// The most recently published event, including a newer session's exit.
    /// Consumers requiring ordered boundaries and overflow accounting use
    /// `take_lifecycle_event`.
    pub fn latest_lifecycle_event(&self) -> Option<Event<SessionEventOut>> {
        self.lifecycle.lock().latest_event.clone()
    }

    /// Consume the oldest retained boundary before the latest replaceable
    /// status event. The second value counts boundaries dropped since the
    /// previous read. At most `SESSION_BOUNDARY_LIMIT` boundaries and one
    /// status are stored; callers must inspect the count even when no event
    /// is returned. `latest_lifecycle_event` is only a replaceable view.
    pub fn take_lifecycle_event(&self) -> (Option<Event<SessionEventOut>>, u64) {
        let mut lifecycle = self.lifecycle.lock();
        let missed = std::mem::take(&mut lifecycle.missed_session_ends);
        if let Some(event) = lifecycle.pending_session_ends.pop_front() {
            if lifecycle.latest_event.as_ref() == Some(&event) {
                lifecycle.latest_event = None;
            }
            return (Some(event), missed);
        }
        (lifecycle.latest_event.take(), missed)
    }

    pub(crate) fn prepared(&self) {
        let mut lifecycle = self.lifecycle.lock();
        lifecycle.last_queue = None;
        lifecycle.slot_event(SessionEventOut::Prepared);
    }

    pub(crate) fn publish_queued(&self, event: SessionEventOut) {
        debug_assert!(matches!(event, SessionEventOut::Queued { .. }));
        let mut lifecycle = self.lifecycle.lock();
        if lifecycle.last_queue != Some(event) {
            lifecycle.last_queue = Some(event);
            lifecycle.slot_event(event);
        }
    }

    /// Publish a scene observation and each hold as an independently
    /// stamped session event. A stale session can never authorize a tick.
    pub(crate) fn update_session_readiness(&self, observed: SessionObservation) -> bool {
        let SessionObservation {
            ready,
            welcome_hold,
            guardian_hold,
            boundary_hold,
        } = observed;
        let mut lifecycle = self.lifecycle.lock();
        if lifecycle.session.current().is_none() {
            return false;
        }
        if ready && !lifecycle.scene_ready {
            lifecycle.session_event(SessionEventOut::SceneReady);
            lifecycle.scene_ready = true;
        }
        for (why, held) in [
            (HoldReason::WelcomeModal, welcome_hold),
            (HoldReason::Guardian, guardian_hold),
            (HoldReason::SessionBoundary, boundary_hold),
        ] {
            if lifecycle.session.held_by(why) != held {
                lifecycle.session_event(if held {
                    SessionEventOut::Held { why }
                } else {
                    SessionEventOut::Released { why }
                });
            }
        }
        ready && lifecycle.session.ready().is_some()
    }

    /// Whether the session is ready for the Guardian's own Fight child: ready
    /// with the Guardian's hold set aside, and no other reason held. The
    /// child acts under the Guardian's hold and under nothing else's.
    pub(crate) fn guardian_child_ready(&self, ready: bool) -> bool {
        ready
            && self
                .lifecycle
                .lock()
                .session
                .ready_ignoring(HoldReason::Guardian)
                .is_some()
    }

    /// Why the current session is held, for the live seat cells.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn session_hold_reasons(&self) -> Vec<HoldReason> {
        let lifecycle = self.lifecycle.lock();
        HoldReason::ALL
            .into_iter()
            .filter(|why| lifecycle.session.held_by(*why))
            .collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn observe_session_exit(&self, cause: SessionEndCause, resumable: bool) {
        self.lifecycle.lock().observe_exit(cause, resumable);
    }

    pub(crate) fn take_session_boundary(&self) -> bool {
        let mut lifecycle = self.lifecycle.lock();
        if let Some(allowed) = lifecycle.boundary_work_allowed.take() {
            return allowed && lifecycle.mailbox.snapshot().script_needs_session();
        }
        let keep_work = lifecycle.mailbox.keeps_run_work_after_exit();
        if lifecycle.mailbox.session_online() {
            lifecycle.session_event(SessionEventOut::SessionEnded {
                cause: if self.stop.load(Ordering::Acquire) {
                    SessionEndCause::Removed
                } else {
                    SessionEndCause::ConnectionLost
                },
                resumable: false,
            });
            lifecycle.scene_ready = false;
            lifecycle
                .mailbox
                .observe(LifecycleFact::SessionExited {
                    clean: false,
                    resumable: false,
                })
                .expect("slot fallback exit generation exhausted");
        }
        keep_work
    }

    pub(crate) fn session_boundary_pending(&self) -> bool {
        let lifecycle = self.lifecycle.lock();
        lifecycle.boundary_work_allowed.is_some() || lifecycle.mailbox.session_online()
    }

    pub(crate) fn relog_park_reason(&self) -> RelogParkReason {
        let park_reason = self.lifecycle.lock().mailbox.snapshot().park_reason();
        match park_reason {
            Some(ParkReason::OperatorLogout) => RelogParkReason::OperatorLogout,
            Some(ParkReason::PersistedLogout) => RelogParkReason::PersistedLogout,
            Some(ParkReason::RepeatGuard) => RelogParkReason::RepeatGuard,
            Some(ParkReason::WorldError) => RelogParkReason::WorldError,
            Some(ParkReason::ServerRefusal) => RelogParkReason::ServerRefusal,
            Some(ParkReason::NoIntent) | None => RelogParkReason::NoIntent,
        }
    }

    pub(crate) fn hold_login_on_error(&self) {
        let cancel = {
            #[cfg(test)]
            let mut lifecycle = K4CancelGuard::new(
                self.lifecycle.lock(),
                self.assert_cancel_order.load(Ordering::Relaxed),
            );
            #[cfg(not(test))]
            let mut lifecycle = self.lifecycle.lock();
            let receipt = lifecycle
                .mailbox
                .observe(LifecycleFact::WorldPreferenceFailed)
                .expect("slot world-failure generation exhausted");
            lifecycle.clean_exit = None;
            receipt
                .invalidated_attempt()
                .then(|| lifecycle.attempt.clone())
                .flatten()
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        self.retry_wake.notify_all();
    }

    /// Hold automatic login only if this completed attempt still owns both
    /// its command and selected-world generations.
    pub(crate) fn hold_login_on_server_refusal(
        &self,
        command: IntentCommand,
        world_generation: u64,
        refusal: LoginRefusal,
    ) -> bool {
        let (applied, cancel) = {
            #[cfg(test)]
            let mut lifecycle = K4CancelGuard::new(
                self.lifecycle.lock(),
                self.assert_cancel_order.load(Ordering::Relaxed),
            );
            #[cfg(not(test))]
            let mut lifecycle = self.lifecycle.lock();
            let receipt = lifecycle
                .mailbox
                .observe(LifecycleFact::ServerLoginRefused {
                    command,
                    world_generation,
                    refusal,
                })
                .expect("server-refusal generation exhausted");
            if receipt.invalidated_attempt() {
                lifecycle.clean_exit = None;
                lifecycle.last_queue = None;
            }
            let cancel = receipt
                .invalidated_attempt()
                .then(|| lifecycle.attempt.clone())
                .flatten();
            (receipt.invalidated_attempt(), cancel)
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        if applied {
            self.retry_wake.notify_all();
        }
        applied
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_login_on_error_for_test(&self) {
        self.hold_login_on_error();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_login_on_server_refusal_for_test(&self, refusal: LoginRefusal) -> bool {
        let Some((command, world_generation)) = capture_login_authorization(self, false) else {
            return false;
        };
        self.hold_login_on_server_refusal(command, world_generation, refusal)
    }

    pub(crate) fn set_script_active(&self, active: bool) {
        if self
            .lifecycle
            .lock()
            .mailbox
            .snapshot()
            .script_needs_session()
            != active
        {
            self.post_intent(Intent::ScriptNeedsSession(active));
        }
    }

    pub(crate) fn relogs_after_drop(&self) -> bool {
        self.lifecycle.lock().mailbox.relogs_after_drop()
    }

    pub(crate) fn keeps_script_work_after_exit(&self) -> bool {
        self.lifecycle.lock().mailbox.keeps_run_work_after_exit()
    }

    pub(crate) fn relog_decision_context(&self) -> (bool, bool, bool) {
        let snapshot = self.lifecycle.lock().mailbox.snapshot();
        (
            snapshot.script_needs_session(),
            snapshot.error_hold(),
            snapshot.login() == LoginIntent::Auto,
        )
    }

    pub(crate) fn login_command(&self, ingame: bool) -> Option<IntentCommand> {
        self.lifecycle
            .lock()
            .mailbox
            .login_command(ingame)
            .filter(|_| !self.stop.load(Ordering::Acquire))
    }

    pub(crate) fn logout_command(&self, ingame: bool) -> Option<IntentCommand> {
        self.lifecycle.lock().mailbox.logout_command(ingame)
    }

    pub(crate) fn acknowledge_logout(&self, command: IntentCommand) {
        let mut lifecycle = self.lifecycle.lock();
        let _ack = lifecycle.mailbox.acknowledge_logout(command);
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if _ack == api::lifecycle::Acknowledgement::Applied {
            lifecycle.file_logout_sent = lifecycle
                .session
                .current()
                .map(|key| (command.generation(), key));
            lifecycle.file_logout_clean = false;
        }
    }

    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(crate) fn confirms_file_logout(
        &self,
        intent: api::lifecycle::IntentGeneration,
        session: SessionKey,
    ) -> bool {
        let lifecycle = self.lifecycle.lock();
        lifecycle.file_logout_sent == Some((intent, session))
            && lifecycle.last_session == Some(session)
            && lifecycle.file_logout_clean
            && !lifecycle.mailbox.session_online()
            && lifecycle.mailbox.snapshot().latch() == Some(LoginLatch::OperatorLogout)
    }

    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(crate) fn confirms_file_relog(
        &self,
        intent: api::lifecycle::IntentGeneration,
        session: SessionKey,
    ) -> bool {
        let lifecycle = self.lifecycle.lock();
        lifecycle.file_logout_sent == Some((intent, session))
            && lifecycle.file_logout_clean
            && session
                .next()
                .is_ok_and(|next| lifecycle.session.current() == Some(next))
    }
}
