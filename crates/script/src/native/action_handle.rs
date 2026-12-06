//! Action handles, revokers and the native machine trait.

use super::*;

/// Non-Clone guard. Dropping it revokes host work before local cleanup.
#[must_use]
pub struct ActionHandle<M: NativeMachine> {
    pub(super) owner: Arc<owner::Owner>,
    pub(super) machine: RefCell<Option<M>>,
}

/// Revocation only: a Play-owned pair lease can fence queued work without
/// taking the actor's slot lock or accessing its machine.
#[derive(Clone)]
pub struct ActionRevoker(RevokerTarget);
#[derive(Clone)]
pub(super) enum RevokerTarget {
    Owner(Arc<owner::Owner>),
    Logical(Arc<parking_lot::Mutex<LogicalRevocation>>),
}
pub(super) struct LogicalRevocation {
    pub(super) run: RunKey,
    pub(super) revoked: bool,
    pub(super) current: Option<ActionRevoker>,
}

/// A lazily allocated revocation link for a logical action whose native owner
/// changes. Installing after a concurrent revoke fences the new owner too.
pub(crate) struct ActionLink(Arc<parking_lot::Mutex<LogicalRevocation>>);
impl ActionLink {
    pub(crate) fn new(current: ActionRevoker) -> Self {
        Self(Arc::new(parking_lot::Mutex::new(LogicalRevocation {
            run: current.run(),
            revoked: false,
            current: Some(current),
        })))
    }
    pub(crate) fn revoker(&self) -> ActionRevoker {
        ActionRevoker(RevokerTarget::Logical(Arc::clone(&self.0)))
    }
    pub(crate) fn revoked(&self) -> bool {
        self.0.lock().revoked
    }
    pub(crate) fn replace(&self, current: Option<ActionRevoker>) {
        let mut state = self.0.lock();
        if state.revoked {
            drop(state);
            if let Some(current) = current {
                current.revoke();
            }
        } else {
            state.current = current;
        }
    }
}
impl ActionRevoker {
    pub fn run(&self) -> RunKey {
        match &self.0 {
            RevokerTarget::Owner(owner) => owner.run,
            RevokerTarget::Logical(state) => state.lock().run,
        }
    }
    pub fn revoke(&self) {
        match &self.0 {
            RevokerTarget::Owner(owner) => owner.revoke(),
            RevokerTarget::Logical(state) => {
                let current = {
                    let mut state = state.lock();
                    state.revoked = true;
                    state.current.take()
                };
                if let Some(current) = current {
                    current.revoke();
                }
            }
        }
    }
}
impl<M: NativeMachine> ActionHandle<M> {
    pub fn revoker(&self) -> ActionRevoker {
        ActionRevoker(RevokerTarget::Owner(Arc::clone(&self.owner)))
    }
}

pub trait NativeMachine: Send + 'static {
    type Args: Send;
    type Output: Send;
    /// Set by a machine that keeps a request in flight across a guardian hold. The hold may lose
    /// or take over the request with no observable failure, so `NativeActions::poll` leaves the
    /// machine alone for one tick and calls `after_hold` on the next.
    const RESUMES_AFTER_HOLD: bool = false;
    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError>
    where
        Self: Sized;
    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>>;
    /// Called once on the first observed tick after a guardian hold's settle tick. Re-check the
    /// goal and re-issue at most once only if the request was lost. A machine that does not know
    /// its owner's goal returns `HoldResume::Returned`; `BudgetExhausted` retries next tick.
    fn after_hold(&mut self, _cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        Ok(HoldResume::Kept(
            "this machine keeps no request across a hold",
        ))
    }
    /// Cancel an unfinished machine; the owner must then not call `poll` or `after_hold`.
    fn cancel(&mut self) {}
    fn interrupt(&mut self) {}
    fn prayer_cleanup(&self) -> crate::combat::RaisedPrayers {
        crate::combat::RaisedPrayers::empty()
    }
}

