//! Standalone `UseOnAction` native machine shared by `acquire_dag_steps`.

use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, HoldResume, InteractionDispatch, NativeMachine};
use std::sync::Arc;
use std::task::Poll;

/// One use-on request from send to the host's answer.
pub(crate) struct UseOnAction {
    request: u64,
}

/// What became of one use-on request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UseOnDispatch {
    /// The host sent it and the server accepted it.
    Accepted { chat_since: i32 },
    /// The host dropped it unsent.
    Unsent,
}

impl NativeMachine for UseOnAction {
    type Args = InteractReq;
    type Output = UseOnDispatch;
    const RESUMES_AFTER_HOLD: bool = true;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Ok(Self {
            request: cx.emit(request)?,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<UseOnDispatch, ActionError>> {
        match cx.interaction_dispatch(self.request) {
            InteractionDispatch::Settled(receipt) if receipt.accepted => {
                Poll::Ready(Ok(UseOnDispatch::Accepted {
                    chat_since: receipt.chat_since,
                }))
            }
            InteractionDispatch::Settled(_) => Poll::Ready(Err(ActionError::Failed(Arc::from(
                "use_on dispatch rejected",
            )))),
            InteractionDispatch::Queued => Poll::Pending,
            InteractionDispatch::Unsent => Poll::Ready(Ok(UseOnDispatch::Unsent)),
        }
    }

    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        Ok(match cx.interaction_dispatch(self.request) {
            InteractionDispatch::Unsent => HoldResume::Returned("use-on request"),
            InteractionDispatch::Queued => {
                HoldResume::Kept("the host still holds the use-on request")
            }
            InteractionDispatch::Settled(_) => {
                HoldResume::Kept("the host settled the use-on request")
            }
        })
    }

    fn cancel(&mut self) {}
}
