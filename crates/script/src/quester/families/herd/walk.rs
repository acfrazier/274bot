//! Stand walks and the run-mode toggle of a herd step.
use super::*;
use crate::interact::InteractReq;
use crate::native::{ActionContext, NativeMachine};
use std::task::Poll;

pub(super) struct StandArgs {
    pub(super) from: WorldTile,
    pub(super) target: WorldTile,
    pub(super) steps: u64,
}

/// A fenced scene click, not a world-navigation request. Keep its owner until
/// the host accepts it and the player's network coordinate reaches the stand.
pub(super) struct StandWalk {
    request: u64,
    pub(super) target: WorldTile,
    submitted: u64,
    deadline: u64,
    dispatch_seen: bool,
}

impl NativeMachine for StandWalk {
    type Args = StandArgs;
    type Output = ();

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let submitted = cx.evidence().tick;
        let budget = args.steps.saturating_add(WALK_OVERHEAD_TICKS);
        let request = cx.emit(InteractReq::WalkTo {
            x: args.target.x,
            z: args.target.z,
            level: args.target.level,
        })?;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-stand-submit tick={submitted} request={request} from={:?} target={:?} steps={} budget_ticks={budget}",
            args.from,
            args.target,
            args.steps,
        );
        Ok(Self {
            request,
            target: args.target,
            submitted,
            deadline: submitted.saturating_add(budget),
            dispatch_seen: false,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<(), ActionError>> {
        let now = cx.evidence().tick;
        if let Some(receipt) = cx.interaction_receipt(self.request) {
            if !self.dispatch_seen {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-stand-dispatch tick={} request={} submitted={} latency_ticks={} accepted={}",
                    receipt.evidence.tick,
                    self.request,
                    self.submitted,
                    receipt.evidence.tick.saturating_sub(self.submitted),
                    receipt.accepted,
                );
                self.dispatch_seen = true;
            }
            if !receipt.accepted {
                return Poll::Ready(Err(ActionError::Failed(
                    "herd direct stand click was rejected".into(),
                )));
            }
            if cx
                .snapshot()
                .local_player()
                .is_some_and(|player| player.value.player.network == self.target)
            {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-stand-arrive tick={now} request={} elapsed_ticks={} budget_ticks={}",
                    self.request,
                    now.saturating_sub(self.submitted),
                    self.deadline.saturating_sub(self.submitted),
                );
                return Poll::Ready(Ok(()));
            }
        }
        if now >= self.deadline {
            return Poll::Ready(Err(ActionError::Failed(
                "herd direct stand walk exceeded its path-length tick budget".into(),
            )));
        }
        Poll::Pending
    }
}

pub(super) struct RunMode {
    request: u64,
    on: bool,
    submitted: u64,
}

impl NativeMachine for RunMode {
    type Args = bool;
    type Output = bool;

    fn begin(on: bool, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let request = cx.emit(InteractReq::SetRun { on })?;
        let submitted = cx.evidence().tick;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-run-submit tick={submitted} request={request} on={on} energy={:?}",
            cx.snapshot().run_energy().map(|energy| energy.value),
        );
        Ok(Self {
            request,
            on,
            submitted,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        if let Some(receipt) = cx.interaction_receipt(self.request) {
            if !receipt.accepted {
                return Poll::Ready(Err(ActionError::Failed(
                    "herd run control dispatch rejected".into(),
                )));
            }
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-run-dispatch tick={} request={} on={} latency_ticks={} energy={:?}",
                cx.evidence().tick,
                self.request,
                self.on,
                receipt.evidence.tick.saturating_sub(self.submitted),
                cx.snapshot().run_energy().map(|energy| energy.value),
            );
            return Poll::Ready(Ok(self.on));
        }
        if cx.evidence().tick.saturating_sub(self.submitted) >= WALK_OVERHEAD_TICKS {
            return Poll::Ready(Err(ActionError::Failed(
                "herd run control exceeded its dispatch tick budget".into(),
            )));
        }
        Poll::Pending
    }
}
