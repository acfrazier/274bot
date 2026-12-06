//! Shared family lists and the row constructor for the hook characterization table.

use super::*;

pub(super) const HUNT_FAMILIES: &[&str] = &[
    "hunt-fight",
    "hunt-hold",
    "hunt-retreat",
    "hunt-walkspot",
    "hunt-enter",
    "hunt-leave",
    "hunt-key",
    "hunt-cell",
    "hunt-bank",
    "hunt-wait-fed",
    "hunt-teleport-out",
    "hunt-acquire",
];

pub(super) const SUSTAIN_FAMILIES: &[&str] = &[
    "hunt-fight",
    "hunt-hold",
    "hunt-retreat",
    "hunt-walkspot",
    "hunt-enter",
    "hunt-leave",
    "hunt-key",
    "hunt-cell",
    "hunt-bank",
    "hunt-wait-fed",
    "hunt-teleport-out",
    "hunt-acquire",
    "walk-resilient",
    "reach-npc-dialog",
    "reach-loc-op",
    "walk-to",
    "return-to-anchor",
    "walk-hops",
];

pub(super) const SYNC_LOG_FAMILIES: &[&str] = &[
    "periodic_bank",
    "banking_open",
    "bank_access",
    "bank_npc_access",
    "bank_open_access",
    "bank_deposit",
    "dialog",
    "reach-npc-dialog",
    "reach-entity-op",
    "reach-loc-op",
    "walk-resilient",
    "walk-opening",
    "walk-to",
    "return-to-anchor",
    "walk-hops",
];

pub(super) const fn hook(
    families: &'static [&'static str],
    member: &'static str,
    call_site: &'static str,
    row: (HookPath, HookValue),
    frozen_path: FrozenPathStatus,
    evidence: &'static str,
) -> HookCharacterization {
    let (path, value) = row;
    let (promise, thrown) = match path {
        HookPath::Awaited => (
            PromiseBehavior::PolledSamePromise,
            ThrowBehavior::FamilyFailsWithThrownValue,
        ),
        HookPath::CallSync => (
            PromiseBehavior::OpaqueEmptyObject,
            ThrowBehavior::FamilyFailsWithThrownValue,
        ),
        HookPath::Ask => (
            PromiseBehavior::NotImplementedFailure,
            ThrowBehavior::AskFailsWithThrownValue,
        ),
    };
    HookCharacterization {
        families,
        member,
        call_site,
        path,
        value,
        promise,
        thrown,
        frozen_path,
        evidence,
    }
}

pub(super) const NO_DISCREPANCY: FrozenPathStatus = FrozenPathStatus::MatchesFrozenCallForm;
pub(super) const CLUE_PATH_NOT_APPROVED: FrozenPathStatus = FrozenPathStatus::ExistingDiscrepancy {
    q5_row: 14,
    proposed_path: HookPath::CallSync,
    proposal_approved: false,
};
pub(super) const HUNT_NOTIFICATION_PATH_NOT_APPROVED: FrozenPathStatus =
    FrozenPathStatus::ExistingDiscrepancy {
        q5_row: 21,
        proposed_path: HookPath::CallSync,
        proposal_approved: false,
    };
