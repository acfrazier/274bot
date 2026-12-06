//! The partner barrier run: drives the pair port's command for this role and reports the role's
//! outcome.
use super::super::super::compile::{StepContext, StepOutcome, StepRun};
use super::super::super::pair::*;
use crate::native::{ActionError, NativeActions};
use api::selected::FactKey;
use std::sync::Arc;
use std::task::Poll;

pub(super) struct PartnerRun {
    pub(super) port: Arc<dyn QuestPairPort>,
    pub(super) token: PairToken,
    pub(super) phase: FactKey,
    pub(super) command: Option<u64>,
    pub(super) active: Option<Box<dyn StepRun>>,
    pub(super) reported: bool,
    pub(super) waiting: bool,
}
impl Drop for PartnerRun {
    fn drop(&mut self) {
        self.port.cancel(&self.token);
    }
}
impl StepRun for PartnerRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        match self.port.poll(&self.token, cx.tick.cx.run()) {
            Poll::Pending
            | Poll::Ready(Err(PairError::NotReady))
            | Poll::Ready(Ok(PairStep::Waiting { .. })) => {
                self.waiting = true;
                Poll::Pending
            }
            Poll::Ready(Err(error)) => {
                self.active = None;
                Poll::Ready(Err(error.action()))
            }
            Poll::Ready(Ok(PairStep::Done(receipt))) => self.finish_pair(cx, receipt),
            Poll::Ready(Ok(PairStep::Act(command))) => match self.begin_command(cx, command) {
                Some(ended) => ended,
                None => self.poll_active(cx),
            },
        }
    }
    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(active) = self.active.as_mut() {
            active.cancel(actions);
        }
        self.active = None;
        self.port.cancel(&self.token);
    }
    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        if self.waiting {
            Some(("Partner barrier", &self.phase.0))
        } else {
            self.active.as_ref().and_then(|run| run.waiting_for())
        }
    }
}

impl PartnerRun {
    /// The pair ended the phase: the receipt must be this phase's own, and the outcome is this
    /// role's side of it.
    fn finish_pair(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        receipt: PairReceipt,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if receipt.token != self.token || receipt.phase != self.phase {
            return Poll::Ready(Err(ActionError::Stale));
        }
        let side = usize::from(cx.tick.cx.run() == self.token.right);
        Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: receipt.evidence[side],
            receipt: None,
        }))
    }

    /// Starts this role's command for the first time. `Some` ends the poll; `None` polls the
    /// active role.
    fn begin_command(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        command: RoleCommand,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        self.waiting = false;
        if command.recipient != cx.tick.cx.run()
            || command.phase != self.phase
            || command.token != self.token
            || self.command.is_some_and(|id| id != command.command_id)
            || self.reported
        {
            return Some(Poll::Ready(Err(ActionError::Stale)));
        }
        if self.active.is_some() {
            return None;
        }
        match command.plan.begin(cx) {
            Ok(run) => {
                self.active = Some(run);
                self.command = Some(command.command_id);
                None
            }
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                Some(Poll::Pending)
            }
            Err(error) => {
                let detail = Arc::from(format!("partner role failed: {error:?}"));
                let _ = self.port.report(
                    &self.token,
                    RoleReceipt {
                        actor: cx.tick.cx.run(),
                        command_id: command.command_id,
                        outcome: Err(error),
                    },
                );
                Some(Poll::Ready(Err(ActionError::Blocked(detail))))
            }
        }
    }

    /// Polls the started role, and reports its outcome to the pair when it ends.
    fn poll_active(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match self
            .active
            .as_mut()
            .expect("partner command begins its active role before polling")
            .poll(cx)
        {
            Poll::Pending => Poll::Pending,
            Poll::Ready(outcome) => self.report_active(cx, outcome),
        }
    }

    /// The active role ended: its outcome goes to the pair, and a failed role fails the step.
    fn report_active(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        outcome: Result<StepOutcome, ActionError>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let detail = outcome
            .as_ref()
            .err()
            .map(|error| Arc::from(format!("partner role failed: {error:?}")));
        self.active = None;
        let result = self.port.report(
            &self.token,
            RoleReceipt {
                actor: cx.tick.cx.run(),
                command_id: self
                    .command
                    .expect("active partner role records its command id when begun"),
                outcome,
            },
        );
        self.reported = true;
        if let Some(detail) = detail {
            return Poll::Ready(Err(ActionError::Blocked(detail)));
        }
        match result {
            Ok(()) => {
                self.waiting = true;
                Poll::Pending
            }
            Err(error) => Poll::Ready(Err(error.action())),
        }
    }
}
