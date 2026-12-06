//! Walk-approach recovery: the episode that retries one approach walk and the settle rules that
//! judge each of its receipts.

use super::reach;
use crate::native::{
    ActionError, WalkAttempt, WalkEnd, WalkReceipt, WalkRecovery, WalkRecoveryFailure,
    WalkRecoveryFrame,
};
use crate::quester::compile::StepContext;
use crate::quester::prereq::walk::PrereqWalk;
use crate::reach_rules::{self, Target};
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// How a Quester walk owner's recovery ended. A failed approach parks its step until the owner
/// retries, with the host's own detail, and a typed refusal keeps its reason in that detail.
/// Manual input, quest-evidence and prerequisite gates, and server relocations keep their own
/// errors for the runner and the prerequisite owner.
pub(crate) fn walk_failure(failure: WalkRecoveryFailure) -> ActionError {
    match failure.into_action_error() {
        ActionError::WalkRefused(denial) => ActionError::Blocked(Arc::from(denial.to_string())),
        ActionError::Prerequisite(refusal) => ActionError::Blocked(Arc::from(refusal.to_string())),
        error => error,
    }
}

/// The attempt `recovery` permits now: the first for a new episode, then one fresh plan on a later
/// observed tick. `Pending` while the episode waits for that tick and while the slot is paused or
/// held; waiting spends nothing.
pub(crate) fn walk_attempt(
    recovery: &mut WalkRecovery,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<WalkAttempt, ActionError>> {
    recovery
        .next(WalkRecoveryFrame::new(cx))
        .map_err(walk_failure)
}

/// How many times a step's recovery may restart for another approach: the one plan and two replans
/// of the shared walk policy (`native::QUEST_WALK_MAX_ATTEMPTS`), counted in approaches.
pub(super) const APPROACH_RETARGETS: u8 = crate::native::QUEST_WALK_MAX_ATTEMPTS - 1;

/// What makes one approach a different target from another: where it goes, how its arrival is
/// judged, and whether it has a wall tile to probe. The evidence and the options a request carries
/// do not.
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

/// A Quester approach owner's walk recovery: the [`WalkRecovery`] episode of the approach the
/// owner is making now.
///
/// The episode's allowance belongs to its approach. A fresh plan is a second try at the same
/// target, and a `NoPath` or a risk refusal withholds it until the player has moved or the risk
/// has changed. A step that chooses another approach while its episode recovers (the loc that
/// appears after the anchor walk failed, the next loc of its kind) is not retrying the old target:
/// its request is the first of a new episode, with the wall tile of its own as the one alternative.
/// Each such restart spends one of [`APPROACH_RETARGETS`]; a step that keeps choosing new approaches
/// then ends with the last failure.
#[derive(Default)]
pub(crate) struct ApproachRecovery {
    pub(super) episode: WalkRecovery,
    pub(super) aim: Option<Aim>,
    pub(super) retargets: u8,
}

impl ApproachRecovery {
    /// The recovery of an approach whose first request, to `request`'s target, is about to be sent
    /// by its owner (which then registers it with [`Self::submitted`]).
    pub(super) fn toward(request: &crate::native::WalkRequest) -> Self {
        Self {
            aim: Some(Aim::new(request, None)),
            ..Self::default()
        }
    }

    /// The approach is over or abandoned: the next one begins a new episode with the full
    /// allowance.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The most recent real failure of the approach, even across re-issues.
    pub(crate) fn last_receipt(&self) -> Option<&WalkReceipt> {
        self.episode.last_receipt()
    }

    /// Register a request that was sent as `attempt`; only the owner that sent it calls this.
    pub(super) fn submitted(
        &mut self,
        attempt: WalkAttempt,
        cx: &crate::native::ActionContext<'_>,
    ) {
        self.episode
            .submitted(attempt, WalkRecoveryFrame::new(cx), None);
    }

    /// The attempt the episode permits for the approach to `request` now, and the wall tile to send
    /// it to when that attempt is the wall probe. `wall` is this approach's own wall tile, if it
    /// has one.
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
                // A new episode: its one alternative is this approach's own wall tile, if it has one.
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
                // No route failure entitles the approach to the probe, or the wall is no longer its
                // own: no other target remains, so the episode ends with its last failure.
                (WalkAttempt::Alternative(_), _) => self.episode.alternatives_exhausted(),
                _ => return Poll::Ready(Ok((attempt, None))),
            }
        }
    }

    /// Note the approach the owner asks for now. Another one than the episode recovers from is
    /// a new episode while the restarts last; afterwards the old episode's rules decide.
    pub(super) fn retarget(&mut self, aim: Aim) {
        let changed = self.aim.replace(aim).is_some_and(|before| before != aim);
        if changed && self.episode.recovering() && self.retargets < APPROACH_RETARGETS {
            self.retargets += 1;
            self.episode.reset();
        }
    }
}

/// Begin one approach walk as the next attempt of `recovery`'s episode: the first request of an
/// approach, or the one fresh plan that follows its failure on a later observed tick. Only a
/// request that was sent spends the allowance: a begin that finds the tick's event spent tries the
/// same attempt again on the next tick.
pub(crate) fn begin_approach_walk(
    recovery: &mut ApproachRecovery,
    request: crate::native::WalkRequest,
    cx: &mut StepContext<'_, '_>,
) -> Poll<Result<PrereqWalk, ActionError>> {
    begin_wall_approach_walk(recovery, request, None, cx)
}

/// [`begin_approach_walk`] for a wall approach, with the wall's own tile as the episode's one
/// ranked alternative. A straight wall whose facing-tile route found no path is entitled to one
/// probe from the wall tile (`reach_rules::loc_wall_fallback_tile`): `NoPath`, and a search that
/// ended incomplete, keep that meaning (`reach_rules::loc_wall_route_failed`); no other failure
/// sends the probe.
pub(crate) fn begin_wall_approach_walk(
    recovery: &mut ApproachRecovery,
    request: crate::native::WalkRequest,
    wall: Option<WorldTile>,
    cx: &mut StepContext<'_, '_>,
) -> Poll<Result<PrereqWalk, ActionError>> {
    let (attempt, probe) = std::task::ready!(recovery.next(&request, wall, &cx.tick.cx))?;
    let request = match probe {
        Some(tile) => reach_rules::loc_wall_fallback_request(tile, cx.required_after),
        None => request,
    };
    let handle = std::task::ready!(crate::native::defer_budget(PrereqWalk::begin(
        request,
        cx.tick.actions,
        &mut cx.tick.cx,
    )))?;
    recovery.submitted(attempt, &cx.tick.cx);
    Poll::Ready(Ok(handle))
}

/// Judge a terminal receipt of a walk by its episode. `Pending`: the episode recovers and sends its
/// next attempt on a later observed tick. `Ready(Ok)`: the arrival's evidence, with the episode
/// over. `Ready(Err)`: the Quester's terminal.
pub(crate) fn settle_walk(
    recovery: &mut WalkRecovery,
    receipt: WalkReceipt,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<api::quest_progress::EvidenceStamp, ActionError>> {
    // The goal belonged to the old position: the runner reselects the step from the new one
    // (`Quester::step_relocated`), which a fresh plan to the old goal would bypass.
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

/// [`settle_walk`] for an approach owner. `Pending`: the episode recovers and sends its next
/// attempt, through [`begin_approach_walk`], on a later observed tick. `Ready(Ok)`: the approach is
/// over, and so it is when the server moved the player: the owner's next approach is a new one.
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

/// [`settle_approach_walk`] for a wall approach with `wall` as its probe tile.
pub(crate) fn settle_wall_approach_walk(
    recovery: &mut ApproachRecovery,
    mut receipt: WalkReceipt,
    wall: Option<WorldTile>,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<api::quest_progress::EvidenceStamp, ActionError>> {
    // An incomplete search entitles the approach to the same probe as no path
    // (`reach_rules::loc_wall_route_failed`), so the episode sees one kind of route failure.
    if wall.is_some()
        && receipt.end == WalkEnd::Refused
        && reach_rules::loc_wall_route_failed(&receipt)
    {
        receipt.end = WalkEnd::NoPath;
    }
    settle_approach_walk(recovery, receipt, cx)
}

pub(super) fn loc_needs_approach(
    cx: &crate::native::ActionContext<'_>,
    loc: &api::snapshot::LocView,
    locally_reachable: bool,
    settle: Duration,
) -> bool {
    let target = Target::loc(loc);
    if target.operable(cx.snapshot()) {
        return false;
    }
    if !locally_reachable {
        return true;
    }
    // Preserve the native client's short-approach policy: one 600 ms tile per
    // tick plus dispatch, leaving at least half of the settlement window.
    let Some(max_steps) = u32::try_from((settle / 2).as_millis() / 600)
        .unwrap_or(u32::MAX)
        .checked_sub(1)
        .map(|steps| steps.min(reach::RETARGET_STEPS))
    else {
        return true;
    };
    !target.client_approach_ready(cx.snapshot(), max_steps)
}
