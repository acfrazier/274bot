//! NativeMachine wrapper for single interactions in Quester v2.
//!
//! `ActionContext::emit` requires an active `NativeMachine` owner and keeps
//! custody alive until `host-play` dispatches the interaction and returns its
//! `interaction_receipt` (or a short tick bound elapses).

use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, NativeMachine};
use std::task::Poll;

const EMIT_TIMEOUT_TICKS: u64 = 4;

pub(super) struct EmitOp {
    request_id: u64,
    deadline: u64,
}

impl NativeMachine for EmitOp {
    type Args = InteractReq;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let request_id = cx.emit(args)?;
        Ok(Self {
            request_id,
            deadline: cx.evidence().tick.saturating_add(EMIT_TIMEOUT_TICKS),
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if let Some(receipt) = cx.interaction_receipt(self.request_id) {
            return Poll::Ready(Ok(receipt.accepted));
        }
        if cx.evidence().tick >= self.deadline {
            return Poll::Ready(Ok(false));
        }
        Poll::Pending
    }

    fn cancel(&mut self) {}
}

#[derive(Default)]
pub(super) struct PendingEmit(Option<ActionHandle<EmitOp>>);

impl PendingEmit {
    pub(super) const fn new() -> Self {
        Self(None)
    }

    pub(super) fn busy(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Option<bool> {
        let handle = self.0.as_ref()?;
        match actions.poll(handle, cx) {
            Poll::Pending => None,
            Poll::Ready(Ok(accepted)) => {
                self.0 = None;
                Some(accepted)
            }
            Poll::Ready(Err(_)) => {
                self.0 = None;
                Some(false)
            }
        }
    }

    pub(super) fn send(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        req: InteractReq,
    ) -> bool {
        if self.0.is_some() {
            return false;
        }
        match actions.begin::<EmitOp>(req, cx) {
            Ok(handle) => {
                self.0 = Some(handle);
                true
            }
            Err(_) => false,
        }
    }
}
