//! Seat authority vocabulary and the §28.2 dispatch eligibility table.
//!
//! Split from `script_contract` so the authority enums, the captured push-time
//! lease, and the frozen dispatch result stay together.

use crate::identity::RequestId;
use crate::script_contract::{ContractError, MAX_LINEAGE_DEPTH};

/// Session authorities with a characterized foreground predicate (§27 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFamily {
    /// Hunt does not exclude other requests' gameplay.
    Hunt,
    /// Gather owns the gameplay foreground.
    Gather,
    /// Combat owns the gameplay foreground.
    Combat,
    /// A quest-progress read owns the gameplay foreground.
    Progress,
    /// Quester's session classification; its family activation characterizes foreground.
    Quester,
    /// DeathRecovery's session classification; its family activation characterizes foreground.
    DeathRecovery,
}
impl SessionFamily {
    /// Current foreground predicate. `None` is an uncharacterized family,
    /// never permission to infer a new filter (§25 R5-8.5, §27 §6).
    pub const fn foreground(self) -> Option<bool> {
        match self {
            Self::Hunt => Some(false),
            Self::Gather | Self::Combat | Self::Progress => Some(true),
            Self::Quester | Self::DeathRecovery => None,
        }
    }
}

/// Requests have a class; one-shot actions are never requests (§25 R5-1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestClass {
    /// A foreground-capable session authority container.
    Session(SessionFamily),
    /// One awaited operation that can compose under a hook.
    Capability,
}
/// How a child acquired its current parent (§28.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildOrigin {
    /// Created in the parent's hook or its continuation.
    Started,
    /// Adopted after a non-root ancestor completed normally.
    Adopted,
}
/// Lineage carrier interpretation, independent of its script-engine representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lineage {
    /// A structurally guarded non-hook entry.
    Root,
    /// The innermost hook or one of its asynchronous continuations.
    Token(RequestId),
    /// An unrelated replacement of the continuation mapping.
    Foreign,
}
impl Lineage {
    /// Resolve Foreign against the synchronous guard, without erasing its
    /// diagnostic classification. Log that classification once per run.
    pub const fn parent(self, innermost_hook: Option<RequestId>) -> Option<RequestId> {
        match self {
            Self::Root => None,
            Self::Token(id) => Some(id),
            Self::Foreign => innermost_hook,
        }
    }
}
/// Lookup classification for an unpinned handle (§28.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityStatus {
    /// Successfully admitted, or an active in-isolate row.
    Live,
    /// Unacknowledged or credit-deferred start, not live authority.
    Pending,
    /// Exact revocation proof.
    Revoked,
    /// Ordinary completion proof. A new push becomes root.
    Completed,
    /// Below history/generation floor. Never infer root or revocation.
    Expired,
}
/// Separate authority boundary bit. ManualWalk retains Done(false).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityBoundary {
    /// Ordinary completion does not revoke an accepted lease.
    Preserved,
    /// Owner or ancestor revoked, including ManualWalk's authority-only bit.
    Revoked,
}
/// Whether a pending-owned emission acquired successful admission (§28.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionWitness {
    /// Drop if dispatched before successful admission. Never replay.
    Pending,
    /// Owner admitted before dispatch.
    Admitted,
}
/// Immutable push-time authority. Custody retains this value through dispatch;
/// neither terminal retirement nor history-floor movement reconstructs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapturedAuthority {
    owner: RequestId,
    ancestors: [Option<RequestId>; MAX_LINEAGE_DEPTH],
    session: Option<RequestId>,
}
impl CapturedAuthority {
    /// Capture an owner and nearest-first seat ancestry. A mirror/pending owner
    /// is not a seat depth node, so four seat ancestors fit (§28.2).
    pub fn new(
        owner: RequestId,
        ancestors: &[RequestId],
        session: Option<RequestId>,
    ) -> Result<Self, ContractError> {
        if ancestors.len() > MAX_LINEAGE_DEPTH {
            return Err(ContractError::LineageDepth);
        }
        if ancestors.contains(&owner)
            || ancestors
                .iter()
                .enumerate()
                .any(|(i, id)| ancestors[..i].contains(id))
        {
            return Err(ContractError::CyclicLineage);
        }
        if session.is_some_and(|id| id != owner && !ancestors.contains(&id)) {
            return Err(ContractError::SessionOutsideLineage);
        }
        let mut captured = [None; MAX_LINEAGE_DEPTH];
        for (destination, id) in captured.iter_mut().zip(ancestors) {
            *destination = Some(*id);
        }
        Ok(Self {
            owner,
            ancestors: captured,
            session,
        })
    }
    /// The owner at push, even after ordinary completion.
    pub const fn owner(&self) -> RequestId {
        self.owner
    }
    /// Captured nearest-first ancestors, without allocation.
    pub fn ancestors(&self) -> impl Iterator<Item = RequestId> + '_ {
        self.ancestors.iter().flatten().copied()
    }
    /// Push-time Session identity, not dispatch-time reconstruction.
    pub const fn session(&self) -> Option<RequestId> {
        self.session
    }
}
/// Lookup proof at a gameplay gate, separate from a pinned lease's boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmissionProof {
    /// Valid root lookup or an exact accepted/pending row lease.
    Proven,
    /// An unpinned lookup below the history/generation floor.
    ExpiredLookup,
    /// Nonzero external authority with no live, retained, or pinned proof.
    InvalidExternal,
}
/// Host actions are outside seat lineage and encoder custody (§27 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmissionClass {
    /// Ordinary game action.
    Gameplay,
    /// AbortWalk, GatherStop or CombatStop; never foreground-filtered.
    Release,
    /// Non-game lifecycle row; not foreground-filtered but encoder-capped.
    Lifecycle,
    /// Guardian or another host actor, dispatched immediately in host order.
    Host,
}
/// Frozen dispatch-table result, not a slot dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchDisposition {
    /// Deliver once in the owning order.
    Dispatch,
    /// Drop and increment the typed dropped-row counter.
    Drop,
    /// Preserve reserved release/control custody while the guardian holds.
    Retain,
    /// Invalid external authority: drop and report the protocol defect.
    ProtocolDefect,
}
/// The facts one row's dispatch is decided from: its emission class, the
/// session it captured, the foreground session, its admission witness and
/// proof, its authority boundary, and whether a guardian holds dispatch.
pub struct DispatchFacts {
    /// The emission class of the row.
    pub class: EmissionClass,
    /// The session the row captured its authority under, if any.
    pub captured_session: Option<RequestId>,
    /// The session that is in the foreground now, if any.
    pub foreground: Option<RequestId>,
    /// The admission witness the row carries.
    pub witness: AdmissionWitness,
    /// The emission proof the row carries.
    pub proof: EmissionProof,
    /// The authority boundary the row was captured at.
    pub boundary: AuthorityBoundary,
    /// Whether a guardian holds dispatch.
    pub guardian_held: bool,
}

/// Evaluate the §28.2 eligibility table on already captured, proven authority.
/// The caller separately checks its F0 `Fence<ExecutionId>` and session gate.
/// Stop/reset/held-tick whole-queue discard precedes this per-row table.
///
/// Gameplay `EmissionProof::InvalidExternal` is a protocol defect in both
/// hold and live columns of the §28.2 matrix. Classify it before the guardian
/// hold branch so a hold cannot hide the defect. The defective row is still
/// dropped and never replayed.
///
/// `Lifecycle` → `Retain` during a hold is a F0 choice. SG keeps releases and
/// controls and does not specify lifecycle rows (`28-seat-sg.md` §28.2).
pub const fn dispatch_disposition(facts: DispatchFacts) -> DispatchDisposition {
    let DispatchFacts {
        class,
        captured_session,
        foreground,
        witness,
        proof,
        boundary,
        guardian_held,
    } = facts;
    if matches!(class, EmissionClass::Host) {
        return DispatchDisposition::Dispatch;
    }
    if matches!(class, EmissionClass::Gameplay) && matches!(proof, EmissionProof::InvalidExternal) {
        return DispatchDisposition::ProtocolDefect;
    }
    if guardian_held {
        return held_disposition(class);
    }
    if !matches!(class, EmissionClass::Gameplay) {
        return DispatchDisposition::Dispatch;
    }
    if matches!(proof, EmissionProof::ExpiredLookup)
        || matches!(boundary, AuthorityBoundary::Revoked)
        || matches!(witness, AdmissionWitness::Pending)
    {
        return DispatchDisposition::Drop;
    }
    match foreground {
        None => DispatchDisposition::Dispatch,
        Some(current) => match captured_session {
            Some(captured) if captured.get() == current.get() => DispatchDisposition::Dispatch,
            _ => DispatchDisposition::Drop,
        },
    }
}

/// A held guardian keeps reserved release/control custody and drops gameplay.
const fn held_disposition(class: EmissionClass) -> DispatchDisposition {
    if matches!(class, EmissionClass::Gameplay) {
        DispatchDisposition::Drop
    } else {
        DispatchDisposition::Retain
    }
}
