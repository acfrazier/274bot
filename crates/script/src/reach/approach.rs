//! Walk-approach recovery: the episode that retries one approach walk and the settle rules that
//! judge each of its receipts.

use crate::native::{
    ActionError, WalkAttempt, WalkEnd, WalkReceipt, WalkRecovery, WalkRecoveryFailure,
    WalkRecoveryFrame,
};
use crate::reach_rules;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

const APPROACH_RETARGETS: u8 = crate::native::QUEST_WALK_MAX_ATTEMPTS - 1;

/// How a walk owner's recovery ended.
pub(crate) fn walk_failure(failure: WalkRecoveryFailure) -> ActionError {
    match failure.into_action_error() {
        ActionError::WalkRefused(denial) => ActionError::Blocked(Arc::from(denial.to_string())),
        ActionError::Prerequisite(refusal) => ActionError::Blocked(Arc::from(refusal.to_string())),
        error => error,
    }
}

/// The attempt `recovery` permits now.
pub(crate) fn walk_attempt(
    recovery: &mut WalkRecovery,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<WalkAttempt, ActionError>> {
    recovery
        .next(WalkRecoveryFrame::new(cx))
        .map_err(walk_failure)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Aim {
    pub(super) target: WorldTile,
    pub(super) radius: u16,
    pub(super) loc_id: Option<i32>,
    pub(super) arrival: nav_planner::contract::ArrivalKind,
    pub(super) wall: bool,
}

impl Aim {
    pub(super) fn new(request: &crate::native::WalkRequest, wall: Option<WorldTile>) -> Self {
        Self {
            target: request.target,
            radius: request.radius,
            loc_id: request.loc_id,
            arrival: request.arrival,
            wall: wall.is_some(),
        }
    }
}

/// An approach owner's walk recovery episode.
#[derive(Default)]
pub(crate) struct ApproachRecovery {
    pub(super) episode: WalkRecovery,
    pub(super) aim: Option<Aim>,
    pub(super) retargets: u8,
}

impl ApproachRecovery {
    /// Clear the episode.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The most recent real failure of the approach.
    pub(crate) fn last_receipt(&self) -> Option<&WalkReceipt> {
        self.episode.last_receipt()
    }

    /// Register a request sent as `attempt`.
    pub(super) fn submitted(
        &mut self,
        attempt: WalkAttempt,
        cx: &crate::native::ActionContext<'_>,
    ) {
        self.episode
            .submitted(attempt, WalkRecoveryFrame::new(cx), None);
    }

    /// The attempt the episode permits for the approach to `request` now.
    pub(super) fn next(
        &mut self,
        request: &crate::native::WalkRequest,
        wall: Option<WorldTile>,
        cx: &crate::native::ActionContext<'_>,
    ) -> Poll<Result<(WalkAttempt, Option<WorldTile>), ActionError>> {
        self.retarget(Aim::new(request, wall));
        loop {
            let attempt = std::task::ready!(walk_attempt(&mut self.episode, cx))?;
            match (attempt, wall) {
                (WalkAttempt::Initial, _) => {
                    self.episode = WalkRecovery::new(usize::from(wall.is_some()));
                    return Poll::Ready(Ok((attempt, None)));
                }
                (WalkAttempt::Alternative(_), Some(tile))
                    if self
                        .episode
                        .last_receipt()
                        .is_some_and(reach_rules::loc_wall_route_failed) =>
                {
                    return Poll::Ready(Ok((attempt, Some(tile))));
                }
                (WalkAttempt::Alternative(_), _) => self.episode.alternatives_exhausted(),
                _ => return Poll::Ready(Ok((attempt, None))),
            }
        }
    }

    pub(super) fn retarget(&mut self, aim: Aim) {
        let changed = self.aim.replace(aim).is_some_and(|before| before != aim);
        if changed && self.episode.recovering() && self.retargets < APPROACH_RETARGETS {
            self.retargets += 1;
            self.episode.reset();
        }
    }
}

/// Judge a terminal receipt of a walk by its episode.
pub(crate) fn settle_walk(
    recovery: &mut WalkRecovery,
    receipt: WalkReceipt,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<api::quest_progress::EvidenceStamp, ActionError>> {
    if matches!(receipt.end, WalkEnd::Relocated(_)) {
        recovery.reset();
        return Poll::Ready(receipt.into_arrival());
    }
    match recovery.observe(receipt, WalkRecoveryFrame::new(cx), false) {
        None => {
            if let Some(failed) = recovery.last_receipt() {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "walk-approach-retry tick={} end={:?} detail={:?}",
                    cx.evidence().tick,
                    failed.end,
                    failed.failure_detail(),
                );
            }
            Poll::Pending
        }
        Some(Ok(arrived)) => {
            recovery.reset();
            Poll::Ready(Ok(arrived.evidence))
        }
        Some(Err(failure)) => Poll::Ready(Err(walk_failure(failure))),
    }
}

/// [`settle_walk`] for an approach owner.
pub(crate) fn settle_approach_walk(
    recovery: &mut ApproachRecovery,
    receipt: WalkReceipt,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<api::quest_progress::EvidenceStamp, ActionError>> {
    let settled = settle_walk(&mut recovery.episode, receipt, cx);
    if matches!(settled, Poll::Ready(Ok(_) | Err(ActionError::Relocated(_)))) {
        recovery.reset();
    }
    settled
}
