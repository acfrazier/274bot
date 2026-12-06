//! The climb click: one `Climb` interaction on the hand hold under the player,
//! sent by the step's climb machine and settled on the host's receipt.
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, InteractionDispatch, NativeMachine};
use super::failed;
use std::task::Poll;

pub(super) struct ClimbClickArgs {
    pub(super) x: i32,
    pub(super) z: i32,
    pub(super) level: i32,
    pub(super) id: i32,
}

/// One `Climb` click on the hand hold under the player, sent once and
/// settled on the host's receipt. A step cannot queue an interaction itself:
/// only a machine that owns the action can.
pub(super) struct ClimbClick {
    args: ClimbClickArgs,
    request: Option<u64>,
}

impl NativeMachine for ClimbClick {
    type Args = ClimbClickArgs;
    type Output = ();

    fn begin(args: ClimbClickArgs, _cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Ok(Self {
            args,
            request: None,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<(), ActionError>> {
        let Some(request) = self.request else {
            let ClimbClickArgs { x, z, level, id } = self.args;
            let request = InteractReq::Loc {
                x,
                z,
                level,
                action: "Climb".into(),
                id: Some(id),
            };
            return match crate::native::defer_budget(cx.emit(request)) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
                Poll::Ready(Ok(id)) => {
                    self.request = Some(id);
                    Poll::Pending
                }
            };
        };
        match cx.interaction_dispatch(request) {
            InteractionDispatch::Queued => Poll::Pending,
            InteractionDispatch::Unsent => Poll::Ready(Err(failed(
                "Underground Pass grid: the host dropped the climb click before it was sent",
            ))),
            InteractionDispatch::Settled(receipt) if !receipt.accepted => Poll::Ready(Err(failed(
                "Underground Pass grid: the host refused the climb click",
            ))),
            InteractionDispatch::Settled(_) => Poll::Ready(Ok(())),
        }
    }

    fn cancel(&mut self) {}
}
