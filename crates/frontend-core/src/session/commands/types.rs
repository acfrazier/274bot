//! Value types of the command seam: targets, submit errors and results,
//! staged edits, and the reusable member-name pool.

use super::*;

/// Which members a command is for.
#[derive(Debug, Clone, Copy)]
pub enum Targets<'a> {
    /// The application's shared state (an application row).
    Application,
    /// One profile, by name.
    Profile(&'a str),
    /// These profiles, by name, as one command.
    Profiles(&'a [String]),
    /// The selected member.
    Selected,
    /// The row's "all": Load all loads every profile not yet a member, Log
    /// in all every fleet member, Log out all every member and every other
    /// running slot, Stop all every member.
    Everyone,
    /// The profiles the front end's lent fleet marks name
    /// ([`crate::MarkedSelection`]), by name; a mark whose profile is gone
    /// names no member.
    Marked,
    /// The waiting fleet plan's frozen targets
    /// ([`crate::OperatorSession::fleet_plan`]), with its card. The command
    /// must be the plan's [`crate::FleetPlan::command`]; submitting it
    /// takes the plan.
    Plan,
}

/// Why [`OperatorSession::submit`] opened no command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SubmitError {
    /// The command book refused the command (no members, wrong subject).
    #[error(transparent)]
    Command(#[from] CommandError),
    /// The process work service, which mints command identities, could not
    /// start.
    #[error(transparent)]
    WorkService(#[from] WorkStartError),
    /// Host request identities are exhausted.
    #[error("host request identities are exhausted")]
    IdentityExhausted,
    /// [`Targets::Selected`] with nothing selected, or a target that names
    /// no member for this row.
    #[error("{0:?} names no member")]
    NoTarget(OperatorCommand),
    /// The targets do not fit the row's subject kind.
    #[error("{0:?} cannot take these targets")]
    WrongTargets(OperatorCommand),
    /// [`OperatorSession::submit_detached`] was asked for a row that spawns
    /// or removes a slot.
    #[error("{0:?} needs the surface's slot devices")]
    NeedsSurface(OperatorCommand),
}

/// What a row's dispatch did with one member: the member's terminal, or
/// who settles it later. Every arm of the dispatch returns one; nothing
/// settles a member by default.
#[derive(Clone, Debug)]
pub(crate) enum Applied {
    /// The effect holds.
    Done,
    /// Nothing was done, for this typed reason.
    Skipped(SkipReason),
    /// The owner refused it at dispatch.
    Rejected(Rejection, Option<String>),
    /// The owner failed it.
    Failed(FailureKind, Option<String>),
    /// The operation book reports the outcome of `0`.
    Operation(OperationId),
    /// The model that took the row settles it from its own result (it
    /// keeps the request id; [`OperatorSession::settle_later`]).
    Later,
    /// A latched process condition already refused the member at
    /// admission: it is settled and is not dispatched.
    NotAdmitted,
}

/// What [`OperatorSession::submit`] did.
#[derive(Debug)]
pub struct Submitted {
    pub(super) request: RequestId,
    pub(super) operation: Option<OperationId>,
    pub(super) removal: Option<Removal>,
    pub(super) added: usize,
    pub(super) bulk: Option<crate::bulk::BulkReport>,
    pub(super) marked: Option<crate::marked::MarkedCommandReport>,
}

impl Submitted {
    /// The command identity: its report is [`OperatorSession::commands`]`.report(request)`.
    pub fn request(&self) -> RequestId {
        self.request
    }

    /// The operation the surfaces show for this command, when the row
    /// reports through the operation book.
    pub fn operation(&self) -> Option<OperationId> {
        self.operation
    }

    /// The removal's selection effect (Remove only).
    pub fn removal(&self) -> Option<&Removal> {
        self.removal.as_ref()
    }

    /// How many members a Load newly added to the fleet.
    pub fn added(&self) -> usize {
        self.added
    }

    /// The per-row report of a bulk or marked command (Start all, the
    /// Fleet window's marked actions), for the front end's report line.
    pub fn bulk(&self) -> Option<&crate::bulk::BulkReport> {
        self.bulk.as_ref()
    }

    /// Take the bulk report.
    pub fn take_bulk(&mut self) -> Option<crate::bulk::BulkReport> {
        self.bulk.take()
    }

    pub(crate) fn set_bulk(&mut self, bulk: crate::bulk::BulkReport) {
        self.bulk = Some(bulk);
    }
    /// The exact marked command's per-profile admission report.
    pub fn marked(&self) -> Option<&crate::marked::MarkedCommandReport> {
        self.marked.as_ref()
    }

    /// Take the marked command's per-profile admission report.
    pub fn take_marked(&mut self) -> Option<crate::marked::MarkedCommandReport> {
        self.marked.take()
    }

    pub(crate) fn set_marked(&mut self, marked: crate::marked::MarkedCommandReport) {
        self.marked = Some(marked);
    }
}

/// A profile form's Save, staged for [`OperatorCommand::SaveProfile`] /
/// [`OperatorCommand::CreateProfile`] (`ProfileEditor::save`).
pub(crate) struct StagedProfileWrite {
    pub(super) profile: vault::Profile,
    pub(super) rename_from: Option<String>,
    pub(super) creating: bool,
    pub(super) mirror: crate::session::ArmMirror,
    pub(super) label: &'static str,
}

impl StagedProfileWrite {
    pub(crate) fn new(
        profile: vault::Profile,
        rename_from: Option<String>,
        creating: bool,
        mirror: crate::session::ArmMirror,
        label: &'static str,
    ) -> Self {
        Self {
            profile,
            rename_from,
            creating,
            mirror,
            label,
        }
    }
}

/// A guardian edit staged for [`OperatorCommand::SetGuardian`]: the
/// random-event fields, or one hostile random's response.
#[derive(Debug, PartialEq, Eq)]
pub struct GuardianEdit(pub(super) GuardianEditKind);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum GuardianEditKind {
    Fields {
        random_events: bool,
        lamp_skill: String,
        lamp_auto: bool,
    },
    Policy {
        event: String,
        policy: crate::profile_draft::GuardianPolicy,
    },
}

impl GuardianEdit {
    /// Incoming random events, the lamp skill and lamp auto-use.
    pub fn fields(random_events: bool, lamp_skill: &str, lamp_auto: bool) -> Self {
        Self(GuardianEditKind::Fields {
            random_events,
            lamp_skill: lamp_skill.to_string(),
            lamp_auto,
        })
    }

    /// One hostile random's response (`event` a [`crate::GUARDIAN_EVENTS`]
    /// key).
    pub fn policy(event: &str, policy: crate::profile_draft::GuardianPolicy) -> Self {
        Self(GuardianEditKind::Policy {
            event: event.to_string(),
            policy,
        })
    }
}

/// A survival edit staged for [`OperatorCommand::SetSurvival`]: the
/// profile's Cure poison setting.
#[derive(Debug, PartialEq, Eq)]
pub struct SurvivalEdit {
    pub(super) cure_poison: crate::profile_draft::CurePoison,
}

impl SurvivalEdit {
    /// The Cure poison setting the write stores.
    pub fn cure_poison(policy: crate::profile_draft::CurePoison) -> Self {
        Self {
            cure_poison: policy,
        }
    }
}

/// A member settled by its operation outcome.
pub(super) struct OwnedMember {
    pub(super) request: RequestId,
    pub(super) command: OperatorCommand,
    pub(super) subject: Subject,
    pub(super) name: String,
    pub(super) op: OperationId,
}

/// One mailbox post made while a command dispatched.
pub(super) struct Post {
    pub(super) name: String,
    pub(super) slot: SlotKey,
    pub(super) receipt: Option<PostReceipt>,
}

/// Reusable member-name storage: a name list is emptied into the pool and
/// refilled from it, so the per-submit target and admitted-member lists keep
/// their `String` buffers and allocate nothing once warmed up.
#[derive(Default)]
pub(in crate::session) struct NamePool {
    /// Emptied name buffers, ready for the next [`Self::push`].
    pub(super) strings: Vec<String>,
    /// Emptied lists, ready for the next [`Self::take_list`].
    pub(super) lists: Vec<Vec<String>>,
}

impl NamePool {
    /// Empty `list`, keeping its name buffers for later pushes.
    pub(super) fn clear(&mut self, list: &mut Vec<String>) {
        self.strings.append(list);
    }

    /// Append a copy of `name` to `list` in a reused buffer.
    pub(super) fn push(&mut self, list: &mut Vec<String>, name: &str) {
        let mut slot = self.strings.pop().unwrap_or_default();
        slot.clear();
        slot.push_str(name);
        list.push(slot);
    }

    /// An empty list with retained capacity (or a new one while cold).
    pub(super) fn take_list(&mut self) -> Vec<String> {
        self.lists.pop().unwrap_or_default()
    }

    /// Take `list` back, keeping its name buffers and its own capacity.
    pub(super) fn recycle(&mut self, mut list: Vec<String>) {
        self.strings.append(&mut list);
        self.lists.push(list);
    }
}
