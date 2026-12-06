//! Operator intent vocabulary: the posted rows, login wants and mailbox generations.

use super::facts::{
    AttemptCancellation, MailboxError, MailboxGeneration, RowMeaning, RunEffect, SessionEffect,
};

/// Client memory mode queued for the next fresh handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryMode {
    /// High-detail client.
    High,
    /// Low-memory client.
    Low,
}

/// Which world the next handshake selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldChoice {
    /// Automatic fallback through the public world round.
    Automatic,
    /// A specific public world.
    World(u16),
}

/// An operator- or script-originated row of the intent matrix: what may be
/// posted to the [`IntentMailbox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Intent {
    /// Explicit operator "Log in": arms one login even if auto-login is off,
    /// lifts every latch and hold and supersedes a pending turnover.
    Login,
    /// The persistent auto-login preference.
    AutoLogin(bool),
    /// Clean operator Logout: cancels a queued or handshaking attempt or sends
    /// the clean game logout, latches automatic and script-triggered login off
    /// until an explicit rearm, and outranks a pending turnover.
    Logout,
    /// A persisted logged-out hold restored at spawn: latched like a Logout
    /// without requesting one from the title screen.
    HoldLoggedOut,
    /// Withdraw the active login intent without changing the saved policy. A
    /// pending turnover's login half is withdrawn with it.
    WithdrawLogin,
    /// Relog now: explicit clean session turnover followed by a login, not
    /// Logout's park latch. While online, the logout half goes out now; the
    /// login half is armed as a newer command once the slot is parked after the
    /// exit. With no live session it is a plain login. The turnover stays open
    /// until the session exits: that exit is deliberate (no repeat-guard strike,
    /// no kept session work), and a logout acknowledgement settles its logout
    /// half only once.
    RelogNow,
    /// World preference save: changes the next handshake's selection and never
    /// disconnects an online bot.
    WorldPreference(WorldChoice),
    /// Explicit switch world: cancel the old attempt or cleanly exit the online
    /// session, then log in to the requested world. Callers sequence it as
    /// Logout, world save, then Login.
    SwitchWorld(u16),
    /// Memory mode for the next fresh handshake; a dirty reconnect keeps the
    /// server session's applied mode.
    MemoryMode(MemoryMode),
    /// The script seat's level-triggered session need: a running or paused run
    /// wants a login whatever the auto-login preference says. Ending the need
    /// (`false` after `true`) also invalidates the in-flight attempt's outcome.
    ScriptNeedsSession(bool),
    /// The login identity (profile uid) changed under a running slot: the next
    /// handshake uses it and nothing in flight is current any more.
    LoginIdentityChanged,
    /// Operator Start of a script.
    StartScript,
    /// Operator Pause: the run keeps its identity and holds its clocks.
    PauseScript,
    /// Operator Resume of an operator pause.
    ResumeScript,
    /// Operator Stop: ends the run; it does not imply an account logout.
    StopScript,
    /// The watchdog's restart request: stop and recreate the execution,
    /// keep the operator run and progress identity.
    WatchdogRestart,
    /// Remove the slot: closes this mailbox's slot lifetime for good. A connected
    /// slot first gets the clean logout. A replacement is a new slot lifetime
    /// with a new mailbox.
    RemoveSlot,
    /// Process shutdown: closes the lifetime like [`Intent::RemoveSlot`].
    ProcessShutdown,
}

impl Intent {
    /// Every row, for exhaustive checks.
    pub const ALL: [Intent; 20] = [
        Intent::Login,
        Intent::AutoLogin(true),
        Intent::AutoLogin(false),
        Intent::Logout,
        Intent::HoldLoggedOut,
        Intent::WithdrawLogin,
        Intent::RelogNow,
        Intent::WorldPreference(WorldChoice::Automatic),
        Intent::SwitchWorld(1),
        Intent::MemoryMode(MemoryMode::Low),
        Intent::ScriptNeedsSession(true),
        Intent::ScriptNeedsSession(false),
        Intent::LoginIdentityChanged,
        Intent::StartScript,
        Intent::PauseScript,
        Intent::ResumeScript,
        Intent::StopScript,
        Intent::WatchdogRestart,
        Intent::RemoveSlot,
        Intent::ProcessShutdown,
    ];
    /// The session, run and attempt effects of this row.
    pub const fn meaning(self) -> RowMeaning {
        match self {
            Intent::Login
            | Intent::AutoLogin(_)
            | Intent::Logout
            | Intent::HoldLoggedOut
            | Intent::WithdrawLogin
            | Intent::RelogNow => login_row_meaning(self),
            Intent::WorldPreference(_)
            | Intent::SwitchWorld(_)
            | Intent::MemoryMode(_)
            | Intent::ScriptNeedsSession(_)
            | Intent::LoginIdentityChanged => handshake_row_meaning(self),
            Intent::StartScript
            | Intent::PauseScript
            | Intent::ResumeScript
            | Intent::StopScript
            | Intent::WatchdogRestart
            | Intent::RemoveSlot
            | Intent::ProcessShutdown => script_row_meaning(self),
        }
    }
}

const fn login_row_meaning(intent: Intent) -> RowMeaning {
    match intent {
        Intent::Login => RowMeaning {
            session: SessionEffect::ArmLogin,
            run: RunEffect::ResumeHeld,
            attempt: AttemptCancellation::Never,
        },
        Intent::AutoLogin(true) => RowMeaning {
            session: SessionEffect::PolicyOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::Never,
        },
        Intent::AutoLogin(false) => RowMeaning {
            session: SessionEffect::PolicyOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::IfAutoDerived,
        },
        Intent::Logout => RowMeaning {
            session: SessionEffect::CleanLogoutAndLatch,
            run: RunEffect::HoldWork,
            attempt: AttemptCancellation::Always,
        },
        Intent::HoldLoggedOut => RowMeaning {
            session: SessionEffect::LatchOnly,
            run: RunEffect::HoldWork,
            attempt: AttemptCancellation::Always,
        },
        Intent::WithdrawLogin => RowMeaning {
            session: SessionEffect::WithdrawLogin,
            run: RunEffect::None,
            attempt: AttemptCancellation::Always,
        },
        Intent::RelogNow => RowMeaning {
            session: SessionEffect::Turnover,
            run: RunEffect::RevalidateUnderNewSession,
            attempt: AttemptCancellation::Never,
        },
        _ => RowMeaning {
            session: SessionEffect::PolicyOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::Never,
        },
    }
}

const fn handshake_row_meaning(intent: Intent) -> RowMeaning {
    match intent {
        Intent::WorldPreference(_) => RowMeaning {
            session: SessionEffect::NextHandshakeOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::Never,
        },
        Intent::SwitchWorld(_) => RowMeaning {
            session: SessionEffect::SwitchWorld,
            run: RunEffect::RevalidateUnderNewSession,
            attempt: AttemptCancellation::Always,
        },
        Intent::MemoryMode(_) => RowMeaning {
            session: SessionEffect::NextHandshakeOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::Never,
        },
        Intent::ScriptNeedsSession(true) => RowMeaning {
            session: SessionEffect::PolicyOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::Never,
        },
        Intent::ScriptNeedsSession(false) => RowMeaning {
            session: SessionEffect::PolicyOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::IfScriptNeedEnds,
        },
        Intent::LoginIdentityChanged => RowMeaning {
            session: SessionEffect::NextHandshakeOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::Always,
        },
        _ => RowMeaning {
            session: SessionEffect::PolicyOnly,
            run: RunEffect::None,
            attempt: AttemptCancellation::Never,
        },
    }
}

const fn script_row_meaning(intent: Intent) -> RowMeaning {
    match intent {
        Intent::StartScript => RowMeaning {
            session: SessionEffect::None,
            run: RunEffect::Start,
            attempt: AttemptCancellation::Never,
        },
        Intent::PauseScript => RowMeaning {
            session: SessionEffect::None,
            run: RunEffect::Pause,
            attempt: AttemptCancellation::Never,
        },
        Intent::ResumeScript => RowMeaning {
            session: SessionEffect::None,
            run: RunEffect::Resume,
            attempt: AttemptCancellation::Never,
        },
        Intent::StopScript => RowMeaning {
            session: SessionEffect::None,
            run: RunEffect::Terminate,
            attempt: AttemptCancellation::Never,
        },
        Intent::WatchdogRestart => RowMeaning {
            session: SessionEffect::None,
            run: RunEffect::RecreateExecution,
            attempt: AttemptCancellation::Never,
        },
        Intent::RemoveSlot | Intent::ProcessShutdown => RowMeaning {
            session: SessionEffect::Teardown,
            run: RunEffect::Terminate,
            attempt: AttemptCancellation::Always,
        },
        _ => RowMeaning {
            session: SessionEffect::None,
            run: RunEffect::None,
            attempt: AttemptCancellation::Never,
        },
    }
}

/// The current login want.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoginIntent {
    /// No login wanted by intent (a script need may still want one).
    Withdrawn,
    /// One explicit operator login.
    Once,
    /// A login derived from the auto-login preference.
    Auto,
}

/// Why automatic and script-triggered login is latched off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoginLatch {
    /// A clean operator Logout.
    OperatorLogout,
    /// A persisted logged-out hold.
    PersistedLogout,
    /// The repeat guard.
    RepeatGuard {
        /// Unexpected exits counted in the window.
        count: u8,
        /// The window, in seconds.
        window_seconds: u64,
    },
}

/// A mailbox generation, advanced by every command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct IntentGeneration(pub(super) u64);

impl IntentGeneration {
    /// The raw generation.
    pub const fn get(self) -> u64 {
        self.0
    }

    pub(super) const fn next(self, which: MailboxGeneration) -> Result<Self, MailboxError> {
        match self.0.checked_add(1) {
            Some(next) => Ok(Self(next)),
            None => Err(MailboxError::Exhausted(which)),
        }
    }
}

/// A level-triggered one-shot command read from the mailbox, carrying the
/// generation and cancellation fence it was read under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IntentCommand {
    pub(super) generation: IntentGeneration,
    pub(super) cancellation: IntentGeneration,
}

impl IntentCommand {
    /// The generation the command was read at.
    pub const fn generation(self) -> IntentGeneration {
        self.generation
    }

    /// The cancellation fence the command was read under.
    pub const fn cancellation(self) -> IntentGeneration {
        self.cancellation
    }
}

/// Why a slot sits on the title screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParkReason {
    /// Nothing wants a login.
    NoIntent,
    /// A clean operator Logout latched login off.
    OperatorLogout,
    /// A persisted logged-out hold.
    PersistedLogout,
    /// The repeat guard parked automatic retries.
    RepeatGuard,
    /// A world-preference error holds the login.
    WorldError,
    /// A terminal server refusal holds automatic and script-triggered login.
    ServerRefusal,
}
