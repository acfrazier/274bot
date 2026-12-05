//! The intent mailbox read side: the slot's level-triggered commands and acknowledgements.

use super::facts::Acknowledgement;

use super::intent::{IntentCommand, LoginIntent, LoginLatch};

use super::IntentMailbox;

impl IntentMailbox {
    /// Whether a live session owns its one boundary decision.
    pub const fn session_online(&self) -> bool {
        self.session_online
    }

    /// Whether the next handshake reconnects (opcode 18) rather than logging
    /// in fresh (16): true after a grant until an exit that did not keep the
    /// world. A clean logout always leads to a fresh login.
    pub const fn reconnects(&self) -> bool {
        self.reconnect
    }

    /// Whether the next handshake may apply the queued memory mode: a dirty
    /// reconnect preserves the server session's applied mode.
    pub const fn login_applies_memory(&self) -> bool {
        !self.reconnect || self.last_exit_clean
    }

    /// Consume the held-work reset an offline Logout owes, once.
    pub fn take_work_reset(&mut self) -> bool {
        std::mem::replace(&mut self.work_reset_pending, false)
    }

    /// The login command while on the title screen, if a login is wanted.
    pub fn login_command(&self, online: bool) -> Option<IntentCommand> {
        (!online && self.snapshot().login_wanted()).then_some(IntentCommand {
            generation: self.generation,
            cancellation: self.cancellation,
        })
    }

    /// The logout command while in game, if a clean logout is wanted; a closed
    /// lifetime still presses the clean logout its teardown wants.
    pub fn logout_command(&self, online: bool) -> Option<IntentCommand> {
        (online && self.logout.is_some()).then_some(IntentCommand {
            generation: self.generation,
            cancellation: self.cancellation,
        })
    }

    /// Whether an in-flight attempt read as `command` is still current: the
    /// lifetime is open, a login is still wanted, and neither the cancellation
    /// nor the world fence moved.
    pub fn attempt_is_current(&self, command: IntentCommand, world_generation: u64) -> bool {
        self.snapshot().login_wanted()
            && self.cancellation == command.cancellation
            && self.world_generation == world_generation
    }

    /// Acknowledge a login the slot completed under `command`: an older
    /// generation applies only while the current intent still asks for a login;
    /// the want survives only as the auto-login preference. A closed lifetime
    /// records nothing, and neither does an open turnover: a login completed
    /// before its session exits belongs to the session the turnover retires, so
    /// it cannot spend the login half owed after the exit.
    pub fn acknowledge_login(&mut self, command: IntentCommand) -> Acknowledgement {
        if self.closed || self.turnover {
            return Acknowledgement::Stale;
        }
        if self.generation != command.generation
            && (self.login == LoginIntent::Withdrawn
                || self.latch.is_some()
                || self.logout.is_some())
        {
            return Acknowledgement::Stale;
        }
        self.login = if self.auto_login && self.latch.is_none() {
            LoginIntent::Auto
        } else {
            LoginIntent::Withdrawn
        };
        Acknowledgement::Applied
    }

    /// Acknowledge a logout the slot pressed under `command`. It applies only to
    /// the clean-logout boundary still outstanding, and only if the command was
    /// read under it (an agreeing refresh keeps the boundary, so an older
    /// generation read under it still applies); it settles the boundary once. A
    /// command read before the boundary opened, or after its acknowledgement or
    /// the session's exit settled it, is stale and changes nothing, whatever its
    /// generation. A Logout installs the OperatorLogout latch; an open turnover
    /// keeps its login half owed for the exit instead.
    pub fn acknowledge_logout(&mut self, command: IntentCommand) -> Acknowledgement {
        match self.logout {
            Some(opened) if command.generation >= opened => {}
            _ => return Acknowledgement::Stale,
        }
        self.logout = None;
        if !self.turnover {
            self.latch = Some(LoginLatch::OperatorLogout);
            self.login = LoginIntent::Withdrawn;
        }
        Acknowledgement::Applied
    }

    /// Whether a dropped connection is relogged: a login is still wanted and no
    /// logout is pending.
    pub fn relogs_after_drop(&self) -> bool {
        self.logout.is_none() && self.snapshot().login_wanted()
    }

    /// Whether an exit keeps a running or paused run's session work for a later
    /// explicit Login: the script needs a session, no logout is pending, no
    /// turnover is open, and neither an operator nor a persisted logout latched
    /// the slot; the repeat guard keeps the work.
    pub fn keeps_run_work_after_exit(&self) -> bool {
        self.script_needs_session
            && self.logout.is_none()
            && !self.turnover
            && !matches!(
                self.latch,
                Some(LoginLatch::OperatorLogout | LoginLatch::PersistedLogout)
            )
    }
}
