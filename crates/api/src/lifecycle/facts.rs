//! Lifecycle facts and mailbox outcomes: what the owner observes and what a post did.

use super::intent::{IntentCommand, IntentGeneration};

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
    pub(super) session: SessionEffect,
    pub(super) run: RunEffect,
    pub(super) attempt: AttemptCancellation,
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

/// What a posted row did, for the poster's acknowledgement bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PostReceipt {
    pub(super) generation: IntentGeneration,
    pub(super) invalidated_attempt: bool,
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
