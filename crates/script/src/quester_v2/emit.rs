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
pub(super) struct PendingEmit {
    handle: Option<ActionHandle<EmitOp>>,
    swallow_receipt: bool,
}

impl PendingEmit {
    pub(super) const fn new() -> Self {
        Self {
            handle: None,
            swallow_receipt: false,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.handle.is_some()
    }

    pub(super) fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Option<bool> {
        let handle = self.handle.as_ref()?;
        match actions.poll(handle, cx) {
            Poll::Pending => None,
            Poll::Ready(Ok(accepted)) => {
                self.handle = None;
                if std::mem::take(&mut self.swallow_receipt) {
                    None
                } else {
                    Some(accepted)
                }
            }
            Poll::Ready(Err(_)) => {
                self.handle = None;
                if std::mem::take(&mut self.swallow_receipt) {
                    None
                } else {
                    Some(false)
                }
            }
        }
    }

    pub(super) fn send(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        req: InteractReq,
    ) -> bool {
        self.send_inner(actions, cx, req, false)
    }

    pub(super) fn send_swallowed(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        req: InteractReq,
    ) -> bool {
        self.send_inner(actions, cx, req, true)
    }

    fn send_inner(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        req: InteractReq,
        swallow_receipt: bool,
    ) -> bool {
        if self.handle.is_some() {
            return false;
        }
        match actions.begin::<EmitOp>(req, cx) {
            Ok(handle) => {
                self.handle = Some(handle);
                self.swallow_receipt = swallow_receipt;
                true
            }
            Err(_) => false,
        }
    }
}
