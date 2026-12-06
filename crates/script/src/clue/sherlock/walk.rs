//! The Sherlock clue walk: one walk to a clue's target with its own trip budget
//! and recovery.

use super::*;
use crate::native::{ledger::AfterHold, WalkAttempt, WalkRecoveryFrame};
use api::snapshot::WorldTile;

/// The historical ten active minutes, in 600 ms game ticks. This only bounds
/// fresh-plan admission; each Walk owns its independent progress deadline.
pub(super) const CLUE_WALK_TRIP_TICKS: u64 = 1_000;

pub(super) struct ClueWalk {
    pub(super) target: (WorldTile, u16, Option<i32>),
    pub(super) handle: Option<ActionHandle<Walk>>,
    pub(super) recovery: WalkRecovery,
    pub(super) deadline: u64,
}

impl ClueWalk {
    pub(super) fn suspend(&mut self) {
        self.handle = None;
        self.recovery.suspend_follow();
    }

    pub(super) fn poll(&mut self, tick: &mut NativeTick<'_>) -> Poll<Result<(), ScriptFailure>> {
        let expired = tick.cx.eligible_ticks() >= self.deadline;
        if self.handle.is_some() {
            return self.poll_in_flight(tick, expired);
        }

        if tick.cx.after_hold() == AfterHold::Settling || !tick.cx.may_begin_this_tick() {
            return Poll::Pending;
        }
        let attempt = std::task::ready!(self.recovery.next(WalkRecoveryFrame::new(&tick.cx)))
            .map_err(clue_walk_recovery_failure)?;
        if expired && attempt == WalkAttempt::Fresh {
            return self.finish();
        }
        self.begin_trip(tick, attempt)
    }

    /// The walk in flight: its receipt either ends the trip or leaves it to
    /// carry on.
    fn poll_in_flight(
        &mut self,
        tick: &mut NativeTick<'_>,
        expired: bool,
    ) -> Poll<Result<(), ScriptFailure>> {
        let Some(handle) = self.handle.as_ref() else {
            return Poll::Pending;
        };
        let result = std::task::ready!(tick.actions.poll(handle, &mut tick.cx));
        self.handle = None;
        let receipt = match result {
            Ok(receipt) => receipt,
            Err(ActionError::Stale | ActionError::Cancelled) => return Poll::Ready(Ok(())),
            Err(error) => return Poll::Ready(Err(clue_walk_action_failure(error))),
        };
        if let Some(end) = self
            .recovery
            .observe(receipt, WalkRecoveryFrame::new(&tick.cx), false)
        {
            return Poll::Ready(end.map(|_| ()).map_err(clue_walk_recovery_failure));
        }
        // Fail on this receipt if the trip cannot start another plan.
        // Otherwise the core waits for the next eligible tick.
        if expired {
            self.finish()
        } else {
            Poll::Pending
        }
    }

    /// Starts the next walk of the trip, or holds while the actions are busy.
    fn begin_trip(
        &mut self,
        tick: &mut NativeTick<'_>,
        attempt: WalkAttempt,
    ) -> Poll<Result<(), ScriptFailure>> {
        let (target, radius, loc_id) = self.target;
        let request = crate::quester::families::reach::walk_request(
            target,
            radius,
            loc_id,
            tick.cx.evidence(),
        );
        match tick.actions.begin::<Walk>(request, &mut tick.cx) {
            Ok(handle) => {
                self.recovery
                    .submitted(attempt, WalkRecoveryFrame::new(&tick.cx), None);
                self.handle = Some(handle);
                Poll::Pending
            }
            Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => {
                Poll::Pending
            }
            Err(ActionError::Stale | ActionError::Cancelled) => Poll::Ready(Ok(())),
            Err(error) => Poll::Ready(Err(clue_walk_action_failure(error))),
        }
    }

    pub(super) fn finish(&mut self) -> Poll<Result<(), ScriptFailure>> {
        self.recovery
            .finish()
            .map(|end| end.map(drop).map_err(clue_walk_recovery_failure))
    }
}
pub(super) fn clue_walk_target(step: &Value) -> Option<(WorldTile, u16, Option<i32>)> {
    if step.get("kind").and_then(Value::as_str) != Some("walk-near") {
        return None;
    }
    let radius = u16::try_from(i32::try_from(step.get("radius")?.as_i64()?).ok()?).ok()?;
    let loc_id = match step.get("loc_id") {
        Some(value) => Some(i32::try_from(value.as_i64()?).ok()?),
        None => None,
    };
    Some((
        WorldTile {
            x: i32::try_from(step.get("x")?.as_i64()?).ok()?,
            z: i32::try_from(step.get("z")?.as_i64()?).ok()?,
            level: i32::try_from(step.get("level")?.as_i64()?).ok()?,
        },
        radius,
        loc_id,
    ))
}
