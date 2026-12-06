//! Test seams on the slot arm: drive a slot to a state without a live client.

use super::*;
use api::lifecycle::{HandshakeKind, LifecycleFact, SessionEndCause};
impl SlotArm {
    /// Configure the next login's public world, as the slot does before its
    /// handshake.
    pub fn configure_world_for_test(&self, world: u16) {
        self.note_configured_world(world);
    }

    /// The current session's scene is built, as the slot's frame reports.
    pub fn scene_ready_for_test(&self) {
        self.update_session_readiness(SessionObservation {
            ready: true,
            ..SessionObservation::default()
        });
    }

    pub fn complete_login_for_test(&self) {
        if self.session_key().is_some() {
            self.observe_session_exit(SessionEndCause::ServerLogout, false);
        }
        let command = self.login_command(false).expect("test login wanted");
        let mut lifecycle = self.lifecycle.lock();
        let kind = if lifecycle.mailbox.reconnects() {
            HandshakeKind::Reconnect
        } else {
            HandshakeKind::Fresh
        };
        lifecycle.login_succeeded(command, kind);
    }

    /// The session drops and the repeat guard latches automatic logins off,
    /// as the slot reports after repeated unexpected logouts: no command is
    /// posted.
    pub fn exit_and_trip_repeat_guard_for_test(&self) {
        self.observe_session_exit(SessionEndCause::ConnectionLost, false);
        self.lifecycle
            .lock()
            .mailbox
            .observe(LifecycleFact::RepeatGuardTripped {
                count: UNEXPECTED_LOGOUT_THRESHOLD as u8,
                window_seconds: UNEXPECTED_LOGOUT_WINDOW.as_secs(),
            })
            .expect("test repeat-guard generation exhausted");
    }
}
