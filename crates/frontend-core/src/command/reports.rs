//! The command report vocabulary: how a member progresses ([`Stage`]), how it
//! settles ([`Completion`], [`CommandFailure`]), and the bounded report rows
//! ([`MemberReport`], [`CommandReport`]) the book keeps.

use api::identity::{RequestId, Scope, Settlement, SlotKey};
use api::lifecycle::{IntentCommand, IntentGeneration, IntentSnapshot};
use api::process_condition::{ConditionId, ProcessCapability, UnavailableTerminal};

use super::kinds::{OperatorCommand, Subject};

/// One login attempt a slot owner runs, keyed by the mailbox command it was
/// read as and the world fence it was read under. It stays current while the
/// mailbox still wants a login and neither fence moved; any other change
/// replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LoginAttempt {
    command: IntentCommand,
    world_generation: u64,
}

impl LoginAttempt {
    /// The attempt a slot owner read as `command` under `world_generation`.
    pub const fn new(command: IntentCommand, world_generation: u64) -> Self {
        Self {
            command,
            world_generation,
        }
    }

    /// The command the attempt was read as.
    pub const fn command(self) -> IntentCommand {
        self.command
    }

    /// The world fence the attempt was read under.
    pub const fn world_generation(self) -> u64 {
        self.world_generation
    }

    /// Whether the attempt is still the one the slot's mailbox asks for,
    /// judged by `snapshot`: the same test as `IntentMailbox::attempt_is_current`.
    pub fn is_current(self, snapshot: &IntentSnapshot) -> bool {
        snapshot.login_wanted()
            && snapshot.cancellation() == self.command.cancellation()
            && snapshot.world_generation() == self.world_generation
    }
}

/// How far a pending member's work has progressed toward the process
/// capabilities it needs. Only an owner moves it past [`Stage::Admitted`]: the
/// slot owner's resolution ([`CommandBook::address_resolved`]) or the
/// preparation owner's completion ([`CommandBook::prepared`]). The slot's
/// mailbox snapshot ([`CommandBook::observe_intent`]) revokes a stale resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Nothing the row needs is secured: it needs every capability of
    /// [`OperatorCommand::capabilities`].
    Admitted,
    /// A login-wanting member whose handshake address the slot owner
    /// resolved for this attempt, which is still current: it needs the
    /// transport (new connection, login) and the resolved address, no
    /// longer name resolution: an already-resolved handshake continues. Once the
    /// attempt is replaced the member is [`Stage::Admitted`] again.
    AddressResolved(LoginAttempt),
    /// A native settings member whose preparation job completed: the
    /// durable writer holds it, and it needs no process service any more.
    Prepared,
}

/// A successful terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Completion {
    /// The requested effect holds.
    Done,
    /// Nothing was done because the member did not need it or could not
    /// take part; not a failure.
    Skipped(SkipReason),
}

/// Why a member was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// No script on the member.
    NoScript,
    /// No running script to pause.
    NoRunningScript,
    /// A script is already starting or running.
    AlreadyActive,
    /// The script is already stopping.
    AlreadyStopping,
    /// Already logged in.
    AlreadyLoggedIn,
    /// A login is already in progress.
    AlreadyLoggingIn,
    /// Not logged in (also Copy current equipment without an in-game character).
    NotLoggedIn,
    /// Not loaded in the fleet.
    NotLoaded,
    /// Not ready.
    NotReady,
    /// The profile has no durable row or is unknown.
    ProfileUnavailable,
    /// The profile's first save is still being written.
    ProfileSaving,
    /// A running script blocks a plain assignment.
    ScriptActive,
    /// The member was excluded from a group walk.
    WalkExcluded,
    /// No loadout is selected to copy into or duplicate.
    NothingSelected,
    /// The profile form has unsaved edits or a save still being written; the
    /// Discard / Keep editing decision was staged instead.
    DecisionStaged,
    /// The bot is already on the requested world (Switch world).
    AlreadyOnWorld,
}

/// Why a member failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandFailure {
    /// A latched process condition refused the new command; it was never Pending.
    Refused {
        /// The latched condition.
        condition: ConditionId,
        /// The capability the command needed.
        capability: ProcessCapability,
    },
    /// The outage made an accepted pending command impossible: the one logical
    /// Failed/Unavailable terminal.
    Unavailable(UnavailableTerminal),
    /// Refused by the owner at dispatch.
    Rejected(Rejection),
    /// The owner reported a failure.
    Failed(FailureKind),
}

impl CommandFailure {
    /// The process condition this failure references, if any.
    pub const fn condition(&self) -> Option<ConditionId> {
        match self {
            Self::Refused { condition, .. } => Some(*condition),
            Self::Unavailable(terminal) => Some(terminal.condition()),
            Self::Rejected(_) | Self::Failed(_) => None,
        }
    }

    /// The restart-required operator text for a failure caused by a process condition.
    pub const fn operator_text(&self) -> Option<&'static str> {
        match self.condition() {
            Some(condition) => Some(condition.code().operator_text()),
            None => None,
        }
    }
}

/// A refusal by the owner before anything was accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rejection {
    /// No host session: the vault is locked or `Play` is gone.
    NoHost,
    /// The profile does not exist.
    UnknownProfile,
    /// The profile's first save is still being written.
    ProfileSaving,
    /// The script start was refused (`script::StartLoadError`).
    StartRefused,
    /// The front end that issued the command does not hold the model the
    /// row changes (for example the TUI and the panel's profile form):
    /// nothing was changed.
    NoModel,
    /// The row commits a staged input and nothing was staged (no
    /// passphrase, no destination, no selected card, no loadout draft).
    NotStaged,
    /// The vault could not be opened or created with the staged
    /// passphrase, or the vault file could not be reset.
    VaultRefused,
    /// The row's target state already holds or does not apply to this
    /// member (a mark on an unknown row, a walk with no map bound).
    NotApplicable,
    /// A saved-setting write was refused before the preference queue
    /// accepted it (the queue is full, hydration has not finished, or the
    /// value is invalid). Nothing was saved and nothing is pending: a write
    /// the queue accepted and that failed later is
    /// [`FailureKind::WriteFailed`].
    WriteRefused,
}

/// An owner-reported failure after acceptance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureKind {
    /// A terminal login/startup error.
    LoginFailed,
    /// The slot worker ended.
    WorkerEnded,
    /// The world preference was refused; the login is held until the
    /// operator changes something (`ParkReason::WorldError`).
    WorldRejected,
    /// The script failed to start.
    StartFailed,
    /// A durable write failed.
    WriteFailed,
    /// Saved but the live run rejected the settings.
    LiveRejected,
    /// A preparation, validation or route job failed.
    JobFailed,
    /// The slot's mailbox refused the row because a generation is
    /// exhausted (`MailboxError::Exhausted`): nothing was posted and the
    /// mailbox is unchanged.
    IntentExhausted,
}

/// What a pending member waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pending {
    /// Accepted; its owner has not settled it and, for a mailbox row,
    /// nothing is posted yet.
    Accepted,
    /// Posted to its admitted slot's mailbox; waits for `IntentApplied` of
    /// `generation` or later from that slot (or its owner's report).
    Posted {
        /// The slot whose mailbox received the post: always the member's
        /// admitted slot.
        slot: SlotKey,
        /// The receipt's generation.
        generation: IntentGeneration,
    },
}

/// A book operation that does not match the protocol. A refused operation
/// changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    /// Command identities are host-namespace ids.
    #[error("command identity {0:?} is not a host request id")]
    IsolateRequest(RequestId),
    /// The identity was already used.
    #[error("command identity {0:?} is already in use")]
    DuplicateRequest(RequestId),
    /// A command names at least one subject.
    #[error("command {0:?} has no members")]
    NoMembers(RequestId),
    /// No such command (or it was evicted after settling).
    #[error("unknown command {0:?}")]
    UnknownRequest(RequestId),
    /// The subject was named twice in one command.
    #[error("{subject:?} is already a member of command {request:?}")]
    DuplicateMember {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// The subject's kind is not the row's ([`OperatorCommand::subject`]),
    /// or an application member is not in [`Scope::Process`].
    #[error("{subject:?} in {scope:?} cannot be a member of command {request:?}")]
    WrongSubject {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
        /// The scope it was offered in.
        scope: Scope,
    },
    /// No such member of this command.
    #[error("{subject:?} is not a member of command {request:?}")]
    UnknownMember {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// The member already has its one terminal.
    #[error("{subject:?} of command {request:?} is already settled")]
    AlreadySettled {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// Only a mailbox row's member can record a post.
    #[error("command {0:?} posts no intent")]
    NoIntentRow(RequestId),
    /// The member's one post is already recorded; a second receipt is
    /// never accepted.
    #[error("{subject:?} of command {request:?} is already posted")]
    AlreadyPosted {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// Only a row with a preparation phase ([`OperatorCommand::prepares`])
    /// can report a completed preparation.
    #[error("command {0:?} has no preparation phase")]
    NoPreparation(RequestId),
    /// The member's preparation is already recorded; a second report is
    /// never accepted.
    #[error("{subject:?} of command {request:?} is already prepared")]
    AlreadyPrepared {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
    /// The post named a slot other than the member's admitted slot.
    #[error("{subject:?} of command {request:?} was not admitted on {slot:?}")]
    WrongSlot {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
        /// The slot the post named.
        slot: SlotKey,
    },
    /// Condition terminals come only from admission, the slot owner's
    /// `Unavailable` event and [`CommandBook::fail_unavailable`]; an owner
    /// report cannot carry one.
    #[error(
        "{subject:?} of command {request:?}: an owner report cannot carry a condition terminal"
    )]
    ConditionTerminal {
        /// The command.
        request: RequestId,
        /// The member.
        subject: Subject,
    },
}

#[derive(Debug)]
pub(super) enum MemberState {
    Pending(Pending),
    Settled(Settlement<Completion, CommandFailure>),
}

/// One targeted member of a command.
#[derive(Debug)]
pub struct MemberReport {
    pub(super) subject: Subject,
    pub(super) scope: Scope,
    pub(super) stage: Stage,
    pub(super) state: MemberState,
    pub(super) detail: Option<Box<str>>,
}

impl MemberReport {
    /// The member's subject.
    pub fn subject(&self) -> Subject {
        self.subject
    }

    /// The scope the member was admitted in and its terminal is reported in.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// How far its work has progressed ([`OperatorCommand::needs`]).
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// What the member waits for, while Pending.
    pub fn pending(&self) -> Option<Pending> {
        match self.state {
            MemberState::Pending(pending) => Some(pending),
            MemberState::Settled(_) => None,
        }
    }

    /// The member's one terminal, once settled.
    pub fn terminal(&self) -> Option<&Settlement<Completion, CommandFailure>> {
        match &self.state {
            MemberState::Pending(_) => None,
            MemberState::Settled(terminal) => Some(terminal),
        }
    }

    /// Presentation-only text a lower layer attached to the terminal (a
    /// server login message, a write error). Never drives behaviour.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub(super) fn on_slot(&self, slot: SlotKey) -> bool {
        self.scope.slot() == Some(slot)
    }
}

/// One command's report: Pending members, then one terminal each.
#[derive(Debug)]
pub struct CommandReport {
    pub(super) request: RequestId,
    pub(super) command: OperatorCommand,
    pub(super) members: Vec<MemberReport>,
}

impl CommandReport {
    /// The command identity.
    pub fn request(&self) -> RequestId {
        self.request
    }

    /// The command: the operation a report names.
    pub fn command(&self) -> OperatorCommand {
        self.command
    }

    /// Every member, in the order the command named them.
    pub fn members(&self) -> &[MemberReport] {
        &self.members
    }

    /// One member.
    pub fn member(&self, subject: Subject) -> Option<&MemberReport> {
        self.members.iter().find(|m| m.subject == subject)
    }

    /// Whether every member has its terminal. A command's members are all
    /// named when it opens, so a settled report never gains another.
    pub fn is_settled(&self) -> bool {
        self.members.iter().all(|m| m.pending().is_none())
    }

    pub(super) fn member_mut(
        &mut self,
        subject: Subject,
    ) -> Result<&mut MemberReport, CommandError> {
        let request = self.request;
        self.members
            .iter_mut()
            .find(|m| m.subject == subject)
            .ok_or(CommandError::UnknownMember { request, subject })
    }
}
