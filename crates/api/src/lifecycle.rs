//! Operator intent and session-boundary vocabulary for one slot lifetime.
//!
//! [`IntentMailbox`] reduces operator intent by generation; [`SessionEventOut`]
//! is the single session boundary consumers read. The mailbox holds no clock,
//! lock or attempt token: its owner supplies the repeat-guard history, the
//! clean-release evidence and the process-condition ledger.

use std::time::Duration;

use crate::identity::{Deadline, Fence, SessionKey, SlotKey};
use crate::process_condition::{ConditionId, ProcessCapability};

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
        }
    }
}

/// A lifecycle fact the owner reduces alongside intents: not posted by an
/// operator, observed from the transport, client or guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LifecycleFact {
    /// The handshake succeeded and a session is live: the attempt that completed
    /// is settled, so its command stamp is no longer current.
    LoginSucceeded,
    /// The session ended. `clean` is true only for a server logout; `resumable`
    /// is whether the client kept its world, which selects reconnect (opcode 18)
    /// over a fresh login (16). Operator Login intent never turns a dirty
    /// reconnect into a clean login. The exit settles the session's outstanding
    /// clean-logout boundary, so a later logout acknowledgement is stale; an
    /// open turnover's login half is armed now.
    SessionExited {
        /// The exit was a server logout (operator logout, world change or
        /// idle), never a drop.
        clean: bool,
        /// The client kept its world, so the next handshake may reconnect.
        resumable: bool,
    },
    /// The repeat guard tripped: `count` unexpected exits within the window
    /// (production policy: 3 within 600 s). It parks automatic retries with an
    /// explicit reason and retains recoverable run work; an explicit Login may
    /// resume it.
    RepeatGuardTripped {
        /// Unexpected exits counted in the window.
        count: u8,
        /// The window, in seconds.
        window_seconds: u64,
    },
    /// A world-preference error withdrew the login, including a script's session
    /// need. The slot parks until the operator arms a login or changes auto-login
    /// or the world. A pending turnover ends with it.
    WorldPreferenceFailed,

    /// A current game-server refusal that must stop automatic login.
    /// The command and world fences prevent an older socket result from
    /// replacing newer world or credential authority. An agreeing
    /// [`Intent::Login`] posted during settlement does not move those fences,
    /// so the refusal still stops automatic attempts; an explicit
    /// [`Intent::Login`] or [`Intent::SwitchWorld`] posted after settlement
    /// clears the hold and arms one new attempt.
    ServerLoginRefused {
        /// The authorization used by the completed handshake.
        command: IntentCommand,
        /// The selected-world generation used by the completed handshake.
        world_generation: u64,
        /// The typed server refusal.
        refusal: LoginRefusal,
    },
}

/// A terminal game-server login refusal for the supported 274 and 289
/// response tables. The 377 response table is not inferred from these values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoginRefusal {
    /// Code 3: unchanged credentials cannot authenticate this account.
    InvalidCredentials,
    /// Code 4: the account is banned. The reply does not give an expiry.
    AccountBanned,
    /// Code 6: revision, cache checksums, or RSA marker did not match.
    RevisionCacheOrRsaMismatch,
    /// Code 11: possible IP ban or rejected player-save state.
    IpBanOrSaveRefusal,
    /// Code 12: the selected world requires membership.
    MembersWorldRequired,
    /// Code 13: the world could not load or admit the player save.
    PlayerSaveRejected,
    /// Code 17: the player is in a members-only area on a free world.
    MembersAreaOnFreeWorld,
    /// A 274 or 289 server sent a refusal that has no known policy.
    Unsupported { code: u8 },
}

impl LoginRefusal {
    /// The server response byte.
    pub const fn code(self) -> u8 {
        match self {
            Self::InvalidCredentials => 3,
            Self::AccountBanned => 4,
            Self::RevisionCacheOrRsaMismatch => 6,
            Self::IpBanOrSaveRefusal => 11,
            Self::MembersWorldRequired => 12,
            Self::PlayerSaveRejected => 13,
            Self::MembersAreaOnFreeWorld => 17,
            Self::Unsupported { code } => code,
        }
    }

    /// The host explanation. It does not reuse the Java title-screen text.
    pub const fn explanation(self) -> &'static str {
        match self {
            Self::InvalidCredentials => "The username or password was rejected.",
            Self::AccountBanned => "The account is banned. The reply does not give an expiry.",
            Self::RevisionCacheOrRsaMismatch => {
                "The server rejected the revision, cache checksums, or RSA key."
            }
            Self::IpBanOrSaveRefusal => {
                "The server rejected the session. It may be an IP ban or a player-save refusal."
            }
            Self::MembersWorldRequired => "The selected world requires membership.",
            Self::PlayerSaveRejected => "The world could not load or admit the player save.",
            Self::MembersAreaOnFreeWorld => "The player is in a members-only area on a free world.",
            Self::Unsupported { .. } => "The server sent an unsupported login refusal.",
        }
    }
}

/// Why automatic and script-triggered login is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoginHold {
    /// The slot could not apply its selected world preference.
    WorldPreference,
    /// The server returned a terminal refusal for this worker's engine.
    ServerRefusal(LoginRefusal),
}

impl LifecycleFact {
    /// Every fact row (with representative values), for exhaustive checks.
    pub const ALL: [LifecycleFact; 6] = [
        LifecycleFact::LoginSucceeded,
        LifecycleFact::SessionExited {
            clean: true,
            resumable: false,
        },
        LifecycleFact::SessionExited {
            clean: false,
            resumable: true,
        },
        LifecycleFact::RepeatGuardTripped {
            count: 3,
            window_seconds: 600,
        },
        LifecycleFact::WorldPreferenceFailed,
        LifecycleFact::ServerLoginRefused {
            command: IntentCommand {
                generation: IntentGeneration(0),
                cancellation: IntentGeneration(0),
            },
            world_generation: 0,
            refusal: LoginRefusal::AccountBanned,
        },
    ];

    /// The meaning of this row.
    pub const fn meaning(self) -> RowMeaning {
        match self {
            LifecycleFact::LoginSucceeded => RowMeaning {
                session: SessionEffect::None,
                run: RunEffect::RevalidateUnderNewSession,
                attempt: AttemptCancellation::Settled,
            },
            LifecycleFact::SessionExited { clean: true, .. } => RowMeaning {
                session: SessionEffect::None,
                run: RunEffect::HoldWork,
                attempt: AttemptCancellation::Never,
            },
            LifecycleFact::SessionExited { clean: false, .. } => RowMeaning {
                session: SessionEffect::ReconnectIfWanted,
                run: RunEffect::HoldWork,
                attempt: AttemptCancellation::Never,
            },
            LifecycleFact::RepeatGuardTripped { .. } => RowMeaning {
                session: SessionEffect::LatchOnly,
                run: RunEffect::HoldWork,
                attempt: AttemptCancellation::Always,
            },
            LifecycleFact::WorldPreferenceFailed => RowMeaning {
                session: SessionEffect::WithdrawLogin,
                run: RunEffect::HoldWork,
                attempt: AttemptCancellation::Always,
            },
            LifecycleFact::ServerLoginRefused { .. } => RowMeaning {
                session: SessionEffect::WithdrawLogin,
                run: RunEffect::HoldWork,
                attempt: AttemptCancellation::Always,
            },
        }
    }
}

/// What a row does to the session and the login policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionEffect {
    /// Arm one login regardless of auto-login; lift the latch and every hold.
    ArmLogin,
    /// Change policy or need for later exits; a healthy session stays up.
    PolicyOnly,
    /// Cancel a queued or handshaking attempt or send a clean logout; latch
    /// automatic and script-triggered login off until an explicit rearm.
    CleanLogoutAndLatch,
    /// Latch login off without requesting a logout.
    LatchOnly,
    /// Withdraw the login want; the saved policy stays.
    WithdrawLogin,
    /// Clean turnover then login; not Logout's park latch.
    Turnover,
    /// Next handshake selection only; an online bot is never disconnected.
    NextHandshakeOnly,
    /// Cancel the old attempt or cleanly exit, then log in to the requested
    /// world; a failure holds with a typed reason.
    SwitchWorld,
    /// Reconnect (opcode 18) or fresh login chosen from the exit facts, only
    /// while a login is still wanted and nothing latched the slot.
    ReconnectIfWanted,
    /// No session or policy change.
    None,
    /// Stop producers; cancel login, transport and jobs; close the lifetime.
    Teardown,
}

/// What a row does to the run and its action authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunEffect {
    /// Resume held surviving work; invent no new Start.
    ResumeHeld,
    /// No run or effect change.
    None,
    /// Clear session work and effect authority, including pending action and
    /// callback requests; keep run, execution and progress identity. Running
    /// stays Running plus [`SessionHeld`], Paused stays Paused plus
    /// [`SessionHeld`]; clocks and effects stay held until the next Ready.
    HoldWork,
    /// Revoke execution authority, cancel and settle callbacks and native
    /// requests, then bounded stop and disposal; no later game action from
    /// this execution.
    Terminate,
    /// Stop and recreate the execution with a new generation; keep the run
    /// and progress identity; reset held action authority.
    RecreateExecution,
    /// Retain run intent; invalidate every old-session target, route and
    /// channel delivery; resume only under the permitted world identity.
    RevalidateUnderNewSession,
    /// Start a run.
    Start,
    /// Operator pause: hold clocks, keep identity.
    Pause,
    /// Operator resume.
    Resume,
}

/// What a row does to an in-flight login attempt. Every variant but `Never`
/// moves the cancellation fence, so the attempt's later outcome is stale
/// ([`IntentMailbox::attempt_is_current`]); the poster of a session-ending row
/// fires the attempt itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttemptCancellation {
    /// Always cancels.
    Always,
    /// Never cancels; a later world fence may still make the attempt's
    /// outcome stale.
    Never,
    /// Cancels only an attempt the auto-login preference derived.
    IfAutoDerived,
    /// Cancels only when the script's session need was on: the end of the
    /// need invalidates the attempt it may have derived.
    IfScriptNeedEnds,
    /// The attempt completed under this row: nothing is fired, but its
    /// command stamp is retired.
    Settled,
}

/// The meaning of one matrix row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowMeaning {
    session: SessionEffect,
    run: RunEffect,
    attempt: AttemptCancellation,
}

impl RowMeaning {
    /// Session and login-policy column.
    pub const fn session(self) -> SessionEffect {
        self.session
    }

    /// Run and action column.
    pub const fn run(self) -> RunEffect {
        self.run
    }

    /// In-flight attempt column.
    pub const fn attempt(self) -> AttemptCancellation {
        self.attempt
    }
}

/// Which mailbox generation refused to advance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MailboxGeneration {
    /// The command generation, advanced by every command.
    Command,
    /// The cancellation fence, advanced by attempt-invalidating rows.
    Cancellation,
    /// The world fence, advanced by every world change.
    World,
}

/// Why the mailbox refused a row or fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MailboxError {
    /// Remove or ProcessShutdown closed this slot lifetime; nothing re-arms
    /// it, and a replacement needs a new slot and a new mailbox.
    #[error("slot lifetime closed: a removed or shut-down slot cannot be re-armed")]
    Closed,
    /// A generation has no unused value left; the row was not applied and
    /// nothing changed.
    #[error("mailbox {0:?} generation exhausted: refusing to reuse a generation")]
    Exhausted(MailboxGeneration),
}

/// A mailbox generation, advanced by every command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct IntentGeneration(u64);

impl IntentGeneration {
    /// The raw generation.
    pub const fn get(self) -> u64 {
        self.0
    }

    const fn next(self, which: MailboxGeneration) -> Result<Self, MailboxError> {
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
    generation: IntentGeneration,
    cancellation: IntentGeneration,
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

/// What a posted row did, for the poster's acknowledgement bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PostReceipt {
    generation: IntentGeneration,
    invalidated_attempt: bool,
}

impl PostReceipt {
    /// The generation after the post; [`SessionEventOut::IntentApplied`]
    /// acknowledges it.
    pub const fn generation(self) -> IntentGeneration {
        self.generation
    }

    /// Whether the row advanced the cancellation fence, so an attempt read
    /// before it is no longer current. For an attempt-cancelling intent the
    /// poster fires the attempt it holds; for [`LifecycleFact::LoginSucceeded`]
    /// the attempt completed and is merely retired.
    pub const fn invalidated_attempt(self) -> bool {
        self.invalidated_attempt
    }
}

/// Whether an acknowledgement applied or was stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Acknowledgement {
    /// The command's outcome was recorded.
    Applied,
    /// A newer command changed the intent, or the lifetime is closed;
    /// nothing was recorded.
    Stale,
}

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

/// The generation-stamped operator-intent mailbox: one per slot lifetime,
/// written by control threads and read by the slot, a pure reducer with the
/// row semantics of [`Intent::meaning`]. It holds no lock of another owner,
/// no attempt token and no clock; the owner that posts an attempt-cancelling
/// row fires the attempt it holds, and the owner's clock counts the repeat
/// guard. A refused row or fact changes nothing.
#[derive(Debug)]
pub struct IntentMailbox {
    generation: IntentGeneration,
    cancellation: IntentGeneration,
    login: LoginIntent,
    /// The outstanding clean-logout boundary, if a logout is wanted: the
    /// generation of the command that opened it. An agreeing refresh keeps
    /// it; its matching acknowledgement or the session's exit settles it
    /// once, and an acknowledgement read under an older or an already
    /// settled boundary is stale.
    logout: Option<IntentGeneration>,
    /// A turnover (Relog now, Switch world) is open on the live session: its
    /// logout half is wanted or pressed, and its login half is owed once the
    /// session exits. A stronger row supersedes it.
    turnover: bool,
    latch: Option<LoginLatch>,
    error_hold: Option<LoginHold>,
    auto_login: bool,
    script_needs_session: bool,
    world: WorldChoice,
    world_generation: u64,
    memory: Option<MemoryMode>,
    session_online: bool,
    work_reset_pending: bool,
    reconnect: bool,
    last_exit_clean: bool,
    closed: bool,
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
    fn command(&mut self, cancels: bool) -> Result<(), MailboxError> {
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
    fn invalidate_attempt(&mut self) -> Result<(), MailboxError> {
        self.cancellation = self.cancellation.next(MailboxGeneration::Cancellation)?;
        Ok(())
    }

    const fn next_world_generation(&self) -> Result<u64, MailboxError> {
        match self.world_generation.checked_add(1) {
            Some(next) => Ok(next),
            None => Err(MailboxError::Exhausted(MailboxGeneration::World)),
        }
    }

    /// Re-derive the auto-login want after a hold lifts.
    fn rederive_auto_want(&mut self) {
        if self.auto_login
            && self.error_hold.is_none()
            && self.latch.is_none()
            && matches!(self.login, LoginIntent::Withdrawn)
        {
            self.login = LoginIntent::Auto;
        }
    }

    /// Arm one explicit login and lift every latch, hold and pending turnover half.
    fn arm_login(&mut self) {
        self.error_hold = None;
        self.latch = None;
        self.login = LoginIntent::Once;
        self.logout = None;
        self.turnover = false;
    }

    /// Want a clean logout: an outstanding boundary keeps its identity (an
    /// agreeing refresh); otherwise the current command opens a new one.
    fn want_logout(&mut self) {
        if self.logout.is_none() {
            self.logout = Some(self.generation);
        }
    }

    /// Begin a turnover: the logout half only while a session is online,
    /// then the login half; with no session it is the login alone. A logout
    /// boundary already outstanding is kept (an agreeing refresh).
    fn begin_turnover(&mut self) {
        let outstanding = self.logout;
        self.arm_login();
        if self.session_online {
            self.logout = outstanding;
            self.want_logout();
            self.turnover = true;
        }
    }

    const fn receipt(&self, before: IntentGeneration) -> PostReceipt {
        PostReceipt {
            generation: self.generation,
            invalidated_attempt: self.cancellation.0 != before.0,
        }
    }

    /// Post one row. Session-side script rows (`StartScript`, `PauseScript`,
    /// `ResumeScript`, `StopScript`, `WatchdogRestart`) change no login
    /// intent: they are routed to the run owner and only acknowledged here.
    /// Once the lifetime is closed only another Remove or ProcessShutdown is
    /// accepted (and changes nothing); every other row is refused.
    pub fn post(&mut self, intent: Intent) -> Result<PostReceipt, MailboxError> {
        let before = self.cancellation;
        if self.closed {
            return match intent {
                Intent::RemoveSlot | Intent::ProcessShutdown => Ok(self.receipt(before)),
                _ => Err(MailboxError::Closed),
            };
        }
        match intent {
            Intent::Login => {
                self.command(false)?;
                self.arm_login();
            }
            Intent::AutoLogin(enabled) => {
                let withdraws = !enabled && self.login == LoginIntent::Auto;
                self.command(withdraws)?;
                self.auto_login = enabled;
                if matches!(self.error_hold, Some(LoginHold::WorldPreference)) {
                    self.error_hold = None;
                }
                if enabled {
                    self.rederive_auto_want();
                } else if withdraws {
                    self.login = LoginIntent::Withdrawn;
                }
            }
            Intent::Logout => {
                self.command(true)?;
                self.latch = Some(LoginLatch::OperatorLogout);
                self.want_logout();
                self.turnover = false;
                self.login = LoginIntent::Withdrawn;
                // A connected exit reads OperatorLogout from the latch; only
                // an already-offline command owes a held-work reset, and an
                // older unconsumed reset is kept.
                if !self.session_online {
                    self.work_reset_pending = true;
                }
            }
            Intent::HoldLoggedOut => {
                self.command(true)?;
                self.latch = Some(LoginLatch::PersistedLogout);
                self.login = LoginIntent::Withdrawn;
                self.logout = None;
                self.turnover = false;
            }
            Intent::WithdrawLogin => {
                self.command(true)?;
                self.login = LoginIntent::Withdrawn;
                self.turnover = false;
            }
            Intent::RelogNow => {
                self.command(false)?;
                self.begin_turnover();
            }
            Intent::WorldPreference(world) => {
                if self.world != world {
                    let world_generation = self.next_world_generation()?;
                    if matches!(self.error_hold, Some(LoginHold::WorldPreference)) {
                        self.command(false)?;
                    }
                    self.world = world;
                    self.world_generation = world_generation;
                    if matches!(self.error_hold, Some(LoginHold::WorldPreference)) {
                        self.error_hold = None;
                        self.rederive_auto_want();
                    }
                }
            }
            Intent::SwitchWorld(world) => {
                let world_generation = self.next_world_generation()?;
                self.command(true)?;
                self.world = WorldChoice::World(world);
                self.world_generation = world_generation;
                self.begin_turnover();
            }
            Intent::MemoryMode(mode) => {
                self.memory = Some(mode);
            }
            Intent::ScriptNeedsSession(needs) => {
                if needs != self.script_needs_session {
                    if !needs {
                        self.invalidate_attempt()?;
                    }
                    self.script_needs_session = needs;
                }
            }
            Intent::LoginIdentityChanged => {
                self.command(true)?;
            }
            Intent::StartScript
            | Intent::PauseScript
            | Intent::ResumeScript
            | Intent::StopScript
            | Intent::WatchdogRestart => {
                self.command(false)?;
            }
            Intent::RemoveSlot | Intent::ProcessShutdown => {
                self.command(true)?;
                self.closed = true;
                self.login = LoginIntent::Withdrawn;
                self.script_needs_session = false;
                self.turnover = false;
                // A connected slot gets the clean logout first; the owner
                // bounds that window and stops after the exit or its deadline.
                if self.session_online {
                    self.want_logout();
                } else {
                    self.logout = None;
                }
            }
        }
        Ok(self.receipt(before))
    }

    /// Reduce a lifecycle fact. Session facts are recorded for a closed
    /// lifetime too (its teardown reads them); guard and world facts no
    /// longer change a closed lifetime.
    pub fn observe(&mut self, fact: LifecycleFact) -> Result<PostReceipt, MailboxError> {
        let before = self.cancellation;
        match fact {
            LifecycleFact::LoginSucceeded => {
                self.invalidate_attempt()?;
                self.session_online = true;
                self.reconnect = true;
            }
            LifecycleFact::SessionExited { clean, resumable } => {
                let was_online = std::mem::replace(&mut self.session_online, false);
                self.last_exit_clean = clean;
                self.reconnect = resumable;
                if was_online {
                    // The session is gone: its clean-logout boundary is
                    // settled, so a later acknowledgement of it is stale.
                    self.logout = None;
                }
                if std::mem::replace(&mut self.turnover, false) {
                    // The turnover's session is done; its login half is
                    // owed now.
                    self.login = LoginIntent::Once;
                }
            }
            LifecycleFact::RepeatGuardTripped {
                count,
                window_seconds,
            } => {
                if !self.closed && self.latch.is_none() && self.logout.is_none() && !self.turnover {
                    self.command(true)?;
                    self.latch = Some(LoginLatch::RepeatGuard {
                        count,
                        window_seconds,
                    });
                    self.login = LoginIntent::Withdrawn;
                }
            }
            LifecycleFact::WorldPreferenceFailed => {
                if !self.closed {
                    self.command(true)?;
                    self.login = LoginIntent::Withdrawn;
                    self.error_hold = Some(LoginHold::WorldPreference);
                    self.turnover = false;
                }
            }
            LifecycleFact::ServerLoginRefused {
                command,
                world_generation,
                refusal,
            } => {
                if !self.closed && self.attempt_is_current(command, world_generation) {
                    self.command(true)?;
                    self.login = LoginIntent::Withdrawn;
                    self.error_hold = Some(LoginHold::ServerRefusal(refusal));
                    self.turnover = false;
                }
            }
        }
        Ok(self.receipt(before))
    }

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

/// The handshake a login attempt sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandshakeKind {
    /// A fresh login (opcode 16).
    Fresh,
    /// A reconnect into a kept world (opcode 18).
    Reconnect,
}

/// Why a queued slot is not granted yet; the numbers are current pacing policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueBlocker {
    /// Another bot's handshake has not returned: one handshake in flight at a time.
    Handshake,
    /// The minimum gap after a prior login start (2 server ticks, 1200 ms from
    /// the attempt's connect) or this slot's own clean-release wait (5 s probe
    /// cadence inside a 30 s budget after its own clean logout).
    Spacing {
        /// When the gap ends.
        until: Deadline,
    },
    /// The address reached the server's attempt limit (29 attempts per 60 s idle
    /// window).
    AddressBudget {
        /// Attempts counted against the limit.
        attempts: u32,
        /// When the budget frees, if known.
        until: Option<Deadline>,
    },
    /// This device id reached the server's per-device limit (4 grants, then the
    /// remaining 15 s TTL).
    DeviceBudget {
        /// When the budget frees, if known.
        until: Option<Deadline>,
    },
    /// A previous attempt's socket is not yet acknowledged closed; no grant
    /// until it is (one handshake at a time).
    Retiring,
    /// The server refused login response 16 ("too many login attempts"). The
    /// shared hold ends at this instant, not at an address or device TTL.
    ServerHold {
        /// When the server-imposed hold ends.
        until: Deadline,
    },
}

/// The failed step of the current `Client::login` transport. The client reports
/// a structured stage and I/O kind; its human-readable detail stays in the
/// existing login error/status, not in an event discriminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransportFailure {
    /// Connection setup, including DNS, TCP, TLS and WebSocket upgrade on the
    /// current transport.
    Connect,
    /// A handshake read failed.
    Read,
    /// A handshake write failed.
    Write,
    /// The peer closed a handshake read, including a partial seed.
    Closed,
}

impl TransportFailure {
    /// Classify the structured error returned by the current client. A
    /// connect-stage TLS error is Connect: the client stringifies TLS setup before
    /// producing the error.
    pub const fn classify(error: &client::client::LoginTransportError) -> Self {
        use client::client::LoginStage;
        match error.stage {
            LoginStage::Connect => Self::Connect,
            LoginStage::SendHello | LoginStage::SendLogin => Self::Write,
            LoginStage::ReadHello
            | LoginStage::ReadSeed
            | LoginStage::ReadResponse
            | LoginStage::ReadTransferDelay
            | LoginStage::ReadAccept => {
                if matches!(error.kind, std::io::ErrorKind::UnexpectedEof) {
                    Self::Closed
                } else {
                    Self::Read
                }
            }
        }
    }
}

/// Why an attempt ended without a server handshake outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AbortedAttempt {
    /// The server answered after the lease ended; the slot rejected it.
    LateSuccess,
    /// An attempt-cancelling row fired.
    Cancelled,
    /// The absolute deadline passed.
    Deadline,
    /// Name resolution failed or timed out.
    Resolve,
    /// A real transport failure during the current client's handshake.
    Transport(TransportFailure),
}

/// Why a session ended: the client's exit reason, plus the two ends the owner
/// produces itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionEndCause {
    /// The server logged the client out: operator logout, world change or
    /// idle. The only clean end.
    ServerLogout,
    /// The read side reached end of stream.
    ReadEof,
    /// A read error.
    ReadError,
    /// A write error.
    WriteError,
    /// The WebSocket peer closed.
    WebSocketClose,
    /// A TLS error.
    TlsError,
    /// The dead-server deadline passed with no traffic.
    DeadServerDeadline,
    /// An unknown opcode or a decode error.
    ProtocolError,
    /// The connection was lost.
    ConnectionLost,
    /// The slot was removed or the process shut down.
    Removed,
    /// The process service the session depended on became unavailable: its
    /// network and session effect authority is invalidated and the condition is
    /// projected instead of Ready or recovery. Not clean, not resumable, never
    /// counted by the repeat guard: the retry is refused at admission until the
    /// process restarts, while the login intent is preserved.
    ServiceUnavailable {
        /// The latched condition.
        condition: ConditionId,
    },
}

impl SessionEndCause {
    /// Classify the client's exit reason: clean iff `ServerLogout`.
    pub fn classify(reason: &client::client::client::SessionExitReason) -> Self {
        use client::client::client::SessionExitReason as Exit;
        match reason {
            Exit::ServerLogout { .. } => Self::ServerLogout,
            Exit::ReadEof => Self::ReadEof,
            Exit::ReadError { .. } => Self::ReadError,
            Exit::WriteError { .. } => Self::WriteError,
            Exit::WebSocketClose { .. } => Self::WebSocketClose,
            Exit::TlsError { .. } => Self::TlsError,
            Exit::DeadServerDeadline { .. } => Self::DeadServerDeadline,
            Exit::ProtocolError { .. } => Self::ProtocolError,
            Exit::ConnectionLost => Self::ConnectionLost,
        }
    }

    /// Whether this end is clean: a server logout or the owner's own
    /// removal. Every other end is unexpected.
    pub const fn is_clean(self) -> bool {
        matches!(self, Self::ServerLogout | Self::Removed)
    }

    /// Whether the owner's repeat guard counts this end: every unexpected
    /// transport end does; a removal or a process-service outage never does.
    pub const fn counts_toward_repeat_guard(self) -> bool {
        !matches!(
            self,
            Self::ServerLogout | Self::Removed | Self::ServiceUnavailable { .. }
        )
    }
}

/// Why the slot holds its script while the session is otherwise usable. Holds
/// are a set: each reason is held once and released by its own
/// [`SessionEventOut::Released`], so a guardian hold outlives every other release
/// and no readiness event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoldReason {
    /// The welcome modal is up.
    WelcomeModal,
    /// The random-event guardian acts; it freezes the seat whatever owns the
    /// foreground.
    Guardian,
    /// A session boundary is being applied.
    SessionBoundary,
}

impl HoldReason {
    /// Every reason, for exhaustive checks.
    pub const ALL: [HoldReason; 3] = [
        HoldReason::WelcomeModal,
        HoldReason::Guardian,
        HoldReason::SessionBoundary,
    ];

    const fn bit(self) -> u8 {
        match self {
            Self::WelcomeModal => 1,
            Self::Guardian => 2,
            Self::SessionBoundary => 4,
        }
    }
}

/// The one session boundary event every consumer reads. Carried as
/// [`crate::identity::Event`] with a slot scope, or a session scope for
/// `SceneReady`, `SessionEnded`, `Held` and `Released`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEventOut {
    /// Assets and cache prepared; the slot may queue.
    Prepared,
    /// The slot holds a FIFO place.
    Queued {
        /// 1-based place.
        place: u16,
        /// Queue length.
        total: u16,
        /// Why not granted yet, if blocked.
        blocker: Option<QueueBlocker>,
    },
    /// A handshake attempt started.
    AttemptStarted {
        /// Fresh login or reconnect.
        kind: HandshakeKind,
        /// The world selected, if pinned.
        world: Option<u16>,
    },
    /// The server accepted the handshake.
    HandshakeOk {
        /// Fresh login or reconnect.
        kind: HandshakeKind,
    },
    /// The server refused the handshake.
    HandshakeRefused {
        /// The login response code.
        code: u8,
        /// The retry the policy selected, if any.
        retry_after: Option<Duration>,
    },
    /// The attempt ended without a handshake outcome.
    HandshakeAborted {
        /// Why.
        reason: AbortedAttempt,
    },
    /// The slot's next step needs a capability the process lost: no attempt is
    /// started, and none is retried, before the process restarts; the login
    /// intent is preserved. Slot-scoped.
    Unavailable {
        /// The capability the step needed.
        capability: ProcessCapability,
        /// The latched condition that refused it.
        condition: ConditionId,
    },
    /// The scene is built and the local player seen: the one event that lets
    /// scripts tick. Session-scoped; idempotent for the current session and
    /// stale for any other.
    SceneReady,
    /// The session ended. Session-scoped.
    SessionEnded {
        /// Why.
        cause: SessionEndCause,
        /// The client kept its world, so the next handshake may reconnect.
        resumable: bool,
    },
    /// The script is held while the session stays up. Session-scoped.
    Held {
        /// Why.
        why: HoldReason,
    },
    /// A hold lifted: only the hold of the same reason. Session-scoped.
    Released {
        /// Which hold.
        why: HoldReason,
    },
    /// The owner applied the mailbox generation; the frontend settles its
    /// pending operation on this acknowledgement.
    IntentApplied {
        /// The acknowledged generation.
        generation: IntentGeneration,
    },
}

/// Why the session gate refused to begin a session or observe an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SessionGateError {
    /// The session belongs to another slot.
    #[error("session {offered:?} belongs to another slot; this gate serves {expected:?}")]
    WrongSlot {
        /// The slot this gate serves.
        expected: SlotKey,
        /// The session offered.
        offered: SessionKey,
    },
    /// The session's epoch is not newer than the newest one begun: an ended
    /// or superseded session never begins again.
    #[error("session {offered:?} is not newer than {latest:?}; an ended or superseded epoch cannot begin again")]
    ObsoleteEpoch {
        /// The newest session begun.
        latest: SessionKey,
        /// The session offered.
        offered: SessionKey,
    },
    /// The event is stamped with a session that is not the current one
    /// (ended, superseded, never begun or still to begin); it changed
    /// nothing.
    #[error("event stamped {stamped:?} is stale; the current session is {current:?}")]
    StaleSession {
        /// The current session, if one is begun and not ended.
        current: Option<SessionKey>,
        /// The session the event carried.
        stamped: SessionKey,
    },
}

/// Derives "the script may tick" from session events: only between
/// `SceneReady` and `SessionEnded` of the session the owner authorized with
/// [`begin`](Self::begin), and only while no hold is set. The owner's
/// authorization is the fence ([`crate::identity::Fence`] over
/// [`SessionKey`]); no arriving event changes which session is current, and
/// an event stamped with any other session is stale and changes nothing.
#[derive(Debug)]
pub struct SessionGate {
    slot: SlotKey,
    /// The newest session ever begun: an ended or superseded epoch never
    /// begins again.
    latest: Option<SessionKey>,
    current: Fence<SessionKey>,
    ready: bool,
    holds: u8,
}

impl SessionGate {
    /// A gate for `slot` with no session begun.
    pub const fn new(slot: SlotKey) -> Self {
        Self {
            slot,
            latest: None,
            current: Fence::new(),
            ready: false,
            holds: 0,
        }
    }

    /// The slot this gate serves.
    pub const fn slot(&self) -> SlotKey {
        self.slot
    }

    /// Authorize `session` as the current one: the owner calls this at the
    /// session boundary that minted the key ([`SessionKey::next`]). Refused
    /// for another slot or an epoch not newer than the newest begun. A
    /// session still current is superseded (its late events become stale);
    /// readiness and holds start over.
    pub fn begin(&mut self, session: SessionKey) -> Result<(), SessionGateError> {
        if session.slot() != self.slot {
            return Err(SessionGateError::WrongSlot {
                expected: self.slot,
                offered: session,
            });
        }
        if let Some(latest) = self.latest {
            if session.epoch() <= latest.epoch() {
                return Err(SessionGateError::ObsoleteEpoch {
                    latest,
                    offered: session,
                });
            }
        }
        self.latest = Some(session);
        self.current.arm(session);
        self.ready = false;
        self.holds = 0;
        Ok(())
    }

    /// Reduce one event stamped with `session`. Only the current session's
    /// events apply: `SceneReady` makes it ready (again, without touching
    /// holds); `SessionEnded` ends it for good; `Held`/`Released` set and
    /// clear the hold of their reason; every other event changes nothing.
    pub fn observe(
        &mut self,
        session: SessionKey,
        event: &SessionEventOut,
    ) -> Result<(), SessionGateError> {
        self.current
            .admit(session)
            .map_err(|rejected| SessionGateError::StaleSession {
                current: rejected.current(),
                stamped: session,
            })?;
        match event {
            SessionEventOut::SceneReady => self.ready = true,
            SessionEventOut::SessionEnded { .. } => {
                self.current.revoke();
                self.ready = false;
                self.holds = 0;
            }
            SessionEventOut::Held { why } => self.holds |= why.bit(),
            SessionEventOut::Released { why } => self.holds &= !why.bit(),
            SessionEventOut::Prepared
            | SessionEventOut::Queued { .. }
            | SessionEventOut::AttemptStarted { .. }
            | SessionEventOut::HandshakeOk { .. }
            | SessionEventOut::HandshakeRefused { .. }
            | SessionEventOut::HandshakeAborted { .. }
            | SessionEventOut::Unavailable { .. }
            | SessionEventOut::IntentApplied { .. } => {}
        }
        Ok(())
    }

    /// The session the owner authorized and has not ended, ready or not.
    pub const fn current(&self) -> Option<SessionKey> {
        self.current.current()
    }

    /// The session scripts may tick in, if any.
    pub const fn ready(&self) -> Option<SessionKey> {
        if self.ready && self.holds == 0 {
            self.current.current()
        } else {
            None
        }
    }

    /// The session scripts may tick in once the hold of `why` is set aside:
    /// the ready session with every other hold released. The Guardian's own
    /// Fight child acts under its hold, never under another reason's.
    pub const fn ready_ignoring(&self, why: HoldReason) -> Option<SessionKey> {
        if self.ready && self.holds & !why.bit() == 0 {
            self.current.current()
        } else {
            None
        }
    }

    /// Whether the current session is held for any reason.
    pub const fn held(&self) -> bool {
        self.current.current().is_some() && self.holds != 0
    }

    /// Whether the current session is held for `why`.
    pub const fn held_by(&self, why: HoldReason) -> bool {
        self.current.current().is_some() && self.holds & why.bit() != 0
    }
}

/// The run's phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunPhase {
    /// No run.
    Idle,
    /// Preparation or Load setup.
    Starting,
    /// Ticking when the session gate allows.
    Running,
    /// Operator pause.
    Paused,
    /// Bounded stop and disposal.
    Stopping,
    /// A failed run retained for its diagnostic.
    Error,
}

/// The session hold on a run: distinct from operator pause. Running stays
/// Running plus `SessionHeld`, Paused stays Paused plus `SessionHeld`; both
/// clocks and effects stay held until the next Ready. Only Stop ends the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionHeld {
    since: Option<SessionKey>,
}

impl SessionHeld {
    /// A hold since the end of `since`, if the session is known.
    pub const fn new(since: Option<SessionKey>) -> Self {
        Self { since }
    }

    /// The session whose end holds the run, if it is known.
    pub const fn since(self) -> Option<SessionKey> {
        self.since
    }
}
