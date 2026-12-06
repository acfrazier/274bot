use super::facts::{LoginHold, MailboxError, MailboxGeneration, PostReceipt};

use super::intent::{
    IntentGeneration, LoginIntent, LoginLatch, MemoryMode, ParkReason, WorldChoice,
};

use super::IntentMailbox;

/// A read-only view of the mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntentSnapshot {
    generation: IntentGeneration,
    cancellation: IntentGeneration,
    login: LoginIntent,
    logout_wanted: bool,
    turnover: bool,
    latch: Option<LoginLatch>,
    error_hold: Option<LoginHold>,
    auto_login: bool,
    script_needs_session: bool,
    world: WorldChoice,
    world_generation: u64,
    memory: Option<MemoryMode>,
    closed: bool,
}

impl IntentSnapshot {
    /// The generation of the last command.
    pub const fn generation(&self) -> IntentGeneration {
        self.generation
    }

    /// The cancellation fence.
    pub const fn cancellation(&self) -> IntentGeneration {
        self.cancellation
    }

    /// The login want by intent.
    pub const fn login(&self) -> LoginIntent {
        self.login
    }

    /// Whether a clean logout is wanted.
    pub const fn logout_wanted(&self) -> bool {
        self.logout_wanted
    }

    /// Whether a turnover is open on the live session: its logout half is still
    /// wanted or already pressed, and its login half follows the session's exit.
    pub const fn turnover_pending(&self) -> bool {
        self.turnover
    }

    /// Why automatic login is latched off, if it is.
    pub const fn latch(&self) -> Option<LoginLatch> {
        self.latch
    }

    /// Whether any error hold suppresses login.
    pub const fn error_hold(&self) -> bool {
        self.error_hold.is_some()
    }

    /// The typed error hold, if one is active.
    pub const fn login_hold(&self) -> Option<LoginHold> {
        self.error_hold
    }

    /// The saved auto-login preference.
    pub const fn auto_login(&self) -> bool {
        self.auto_login
    }

    /// Whether the script seat needs a session.
    pub const fn script_needs_session(&self) -> bool {
        self.script_needs_session
    }

    /// The next handshake's world choice.
    pub const fn world(&self) -> WorldChoice {
        self.world
    }

    /// The world fence: advanced by every world-preference change.
    pub const fn world_generation(&self) -> u64 {
        self.world_generation
    }

    /// The queued memory mode, if a surface seeded one.
    pub const fn memory(&self) -> Option<MemoryMode> {
        self.memory
    }

    /// Whether Remove or ProcessShutdown closed this slot lifetime.
    pub const fn closed(&self) -> bool {
        self.closed
    }

    /// The level-triggered login want: the lifetime is open, nothing latched it,
    /// and either a login intent or a script need that no error hold suppresses.
    pub const fn login_wanted(&self) -> bool {
        !self.closed
            && self.latch.is_none()
            && (!matches!(self.login, LoginIntent::Withdrawn)
                || (self.error_hold.is_none() && self.script_needs_session))
    }

    /// Why the slot parks instead of logging in, or `None` while a login is
    /// wanted.
    pub const fn park_reason(&self) -> Option<ParkReason> {
        match self.latch {
            Some(LoginLatch::OperatorLogout) => Some(ParkReason::OperatorLogout),
            Some(LoginLatch::PersistedLogout) => Some(ParkReason::PersistedLogout),
            Some(LoginLatch::RepeatGuard { .. }) => Some(ParkReason::RepeatGuard),
            None if matches!(self.error_hold, Some(LoginHold::WorldPreference)) => {
                Some(ParkReason::WorldError)
            }
            None if matches!(self.error_hold, Some(LoginHold::ServerRefusal(_))) => {
                Some(ParkReason::ServerRefusal)
            }
            None if self.login_wanted() => None,
            None => Some(ParkReason::NoIntent),
        }
    }
}

impl IntentMailbox {
    /// A mailbox for a spawned slot: `auto_login` is the saved preference and is
    /// also the spawn-time login want.
    pub const fn new(auto_login: bool, world: WorldChoice) -> Self {
        Self {
            generation: IntentGeneration(0),
            cancellation: IntentGeneration(0),
            login: if auto_login {
                LoginIntent::Auto
            } else {
                LoginIntent::Withdrawn
            },
            logout: None,
            turnover: false,
            latch: None,
            error_hold: None,
            auto_login,
            script_needs_session: false,
            world,
            world_generation: 0,
            memory: None,
            session_online: false,
            work_reset_pending: false,
            reconnect: false,
            last_exit_clean: true,
            closed: false,
        }
    }

    /// A read-only view.
    pub const fn snapshot(&self) -> IntentSnapshot {
        IntentSnapshot {
            generation: self.generation,
            cancellation: self.cancellation,
            login: self.login,
            logout_wanted: self.logout.is_some(),
            turnover: self.turnover,
            latch: self.latch,
            error_hold: self.error_hold,
            auto_login: self.auto_login,
            script_needs_session: self.script_needs_session,
            world: self.world,
            world_generation: self.world_generation,
            memory: self.memory,
            closed: self.closed,
        }
    }

    /// Advance the command generation and, if `cancels`, the cancellation
    /// fence: both are computed before either is stored, so a refusal
    /// leaves both as they were.
    pub(super) fn command(&mut self, cancels: bool) -> Result<(), MailboxError> {
        let generation = self.generation.next(MailboxGeneration::Command)?;
        let cancellation = if cancels {
            self.cancellation.next(MailboxGeneration::Cancellation)?
        } else {
            self.cancellation
        };
        self.generation = generation;
        self.cancellation = cancellation;
        Ok(())
    }

    /// Advance only the cancellation fence.
    pub(super) fn invalidate_attempt(&mut self) -> Result<(), MailboxError> {
        self.cancellation = self.cancellation.next(MailboxGeneration::Cancellation)?;
        Ok(())
    }

    pub(super) const fn next_world_generation(&self) -> Result<u64, MailboxError> {
        match self.world_generation.checked_add(1) {
            Some(next) => Ok(next),
            None => Err(MailboxError::Exhausted(MailboxGeneration::World)),
        }
    }

    /// Re-derive the auto-login want after a hold lifts.
    pub(super) fn rederive_auto_want(&mut self) {
        if self.auto_login
            && self.error_hold.is_none()
            && self.latch.is_none()
            && matches!(self.login, LoginIntent::Withdrawn)
        {
            self.login = LoginIntent::Auto;
        }
    }

    /// Arm one explicit login and lift every latch, hold and pending turnover half.
    pub(super) fn arm_login(&mut self) {
        self.error_hold = None;
        self.latch = None;
        self.login = LoginIntent::Once;
        self.logout = None;
        self.turnover = false;
    }

    /// Want a clean logout: an outstanding boundary keeps its identity (an
    /// agreeing refresh); otherwise the current command opens a new one.
    pub(super) fn want_logout(&mut self) {
        if self.logout.is_none() {
            self.logout = Some(self.generation);
        }
    }

    /// Begin a turnover: the logout half only while a session is online,
    /// then the login half; with no session it is the login alone. A logout
    /// boundary already outstanding is kept (an agreeing refresh).
    pub(super) fn begin_turnover(&mut self) {
        let outstanding = self.logout;
        self.arm_login();
        if self.session_online {
            self.logout = outstanding;
            self.want_logout();
            self.turnover = true;
        }
    }

    pub(super) const fn receipt(&self, before: IntentGeneration) -> PostReceipt {
        PostReceipt {
            generation: self.generation,
            invalidated_attempt: self.cancellation.0 != before.0,
        }
    }
}
