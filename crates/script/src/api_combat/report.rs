//! How a combat session ended: the public end codes and the abort reason words.

use super::*;

/// How the Combat machine reported a settled fight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportEnd {
    Killed,
    TargetGone,
    NoTarget,
    Budget,
    Died,
    Aborted,
}

impl ReportEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Killed => "killed",
            Self::TargetGone => "target-gone",
            Self::NoTarget => "no-target",
            Self::Budget => "budget",
            Self::Died => "died",
            Self::Aborted => "aborted",
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Killed => 1,
            Self::TargetGone => 2,
            Self::NoTarget => 3,
            Self::Budget => 4,
            Self::Died => 5,
            Self::Aborted => 6,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::Killed,
            2 => Self::TargetGone,
            3 => Self::NoTarget,
            4 => Self::Budget,
            5 => Self::Died,
            6 => Self::Aborted,
            _ => return None,
        })
    }
}

pub(super) fn abort_reason(reason: AbortReason) -> &'static str {
    match reason {
        AbortReason::Unprotected(unprotected) => unprotected_reason(unprotected),
        AbortReason::PrepFailed(item) => prep_failed_reason(item),
        AbortReason::PrepReadiness(readiness) => prep_readiness_reason(readiness),
        AbortReason::PvpRefused(refusal) => refusal.code(),
        AbortReason::Unattackable => "unattackable",
        AbortReason::SafespotBroken => "safespot-broken",
        AbortReason::Retreated => "retreated",
        AbortReason::RetreatFailed => "retreat-failed",
        AbortReason::Unresponsive => "unresponsive",
        AbortReason::SingleWayBlocked => "single-way-blocked",
    }
}

/// The words for a fight the unprotected-state guard ended.
fn unprotected_reason(unprotected: Unprotected) -> &'static str {
    match unprotected {
        Unprotected::NoFood => "no-food",
        Unprotected::Dragonfire => "dragonfire",
        Unprotected::NoAmmo => "no-ammo",
        Unprotected::NoRunes => "no-runes",
    }
}

/// The words for a fight whose prepared item failed to equip.
fn prep_failed_reason(item: PrepItem) -> &'static str {
    match item {
        PrepItem::Weapon => "prep-failed:weapon",
        PrepItem::Shield => "prep-failed:shield",
        PrepItem::Ammo => "prep-failed:ammo",
        PrepItem::Staff => "prep-failed:staff",
        PrepItem::Arm => "prep-failed:arm",
    }
}

/// The words for a fight whose preparation was not ready.
fn prep_readiness_reason(readiness: PrepReadiness) -> &'static str {
    match readiness {
        PrepReadiness::CombatRootMissing => "prep-readiness:combat-root-missing",
        PrepReadiness::CombatRootWrong => "prep-readiness:combat-root-wrong",
        PrepReadiness::StyleEchoMissing => "prep-readiness:style-echo-missing",
    }
}
