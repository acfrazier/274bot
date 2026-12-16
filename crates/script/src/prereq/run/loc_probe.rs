//! Minimal single-loc probe wrapper used by `prereq::run::probe`.

use crate::native::{ActionContext, ActionError, ActionRevoker, InteractionReceipt, NativeActions};
use crate::prereq::reach::PrereqReach;
use crate::reach::{ApproachMode, Reach, ReachArgs, ReachKind};
use api::prereq_steps::CrossingId;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

pub(super) struct LocProbe {
    loc_id: i32,
    anchor: WorldTile,
    target_tile: WorldTile,
    op: Arc<str>,
    reach: Option<PrereqReach>,
}

impl LocProbe {
    pub(super) fn new(crossing: &CrossingId, loc_tile: WorldTile, op: Arc<str>) -> Self {
        Self {
            loc_id: crossing.loc_id,
            anchor: crossing.at,
            target_tile: loc_tile,
            op,
            reach: None,
        }
    }

    pub(super) fn poll_click(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<(), ActionError>> {
        if self.reach.is_none() {
            let args = ReachArgs {
                kind: ReachKind::Loc {
                    id: Some(self.loc_id),
                    name: None,
                },
                op: Arc::clone(&self.op),
                anchor: Some(self.anchor),
                radius: 1,
                wait_if_missing: false,
                target_tile: Some(self.target_tile),
                reachable_only: true,
                approach: ApproachMode::Never,
            };
            self.reach = Some(std::task::ready!(crate::native::defer_budget(
                PrereqReach::begin_unresolved(args, actions, cx),
            ))?);
        }
        let handle = self.reach.as_mut().expect("probe has a reach owner");
        if handle.inspect(Reach::request_id).unwrap_or(0) != 0 {
            return Poll::Ready(Ok(()));
        }
        match handle.poll(actions, cx, None) {
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Err(ActionError::Failed(
                "prerequisite op ended before a click".into(),
            ))),
            Poll::Pending => {
                if handle.inspect(Reach::request_id).unwrap_or(0) == 0 {
                    Poll::Pending
                } else {
                    Poll::Ready(Ok(()))
                }
            }
        }
    }

    pub(super) fn send_receipt(
        &self,
        cx: &mut ActionContext<'_>,
    ) -> Option<(u64, Option<InteractionReceipt>)> {
        self.reach.as_ref()?.inspect_in(cx, |reach, cx| {
            let id = reach.request_id();
            (id, cx.interaction_receipt(id).copied())
        })
    }

    pub(super) fn revoker(&self) -> Option<ActionRevoker> {
        self.reach.as_ref()?.current_revoker()
    }
}
