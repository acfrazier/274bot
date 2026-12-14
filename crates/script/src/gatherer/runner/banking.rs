use super::*;
use crate::acquire::run::AcquireRun;
use crate::gatherer::oneop::{OneOp, OneOpArgs};
use crate::native::{ActionError, NativeTick};
use std::sync::Arc;

impl Gatherer {
    pub(super) fn acquire_failure(
        &mut self,
        mut run: AcquireRun,
        error: ActionError,
        tick: &mut NativeTick<'_>,
    ) {
        let stage = run.progress().2;
        run.cancel(tick.actions);
        let cx = &tick.cx;
        if let Some((request, block)) = run.into_blocked() {
            self.park_supply(request, block, cx.evidence().tick);
            return;
        }
        if matches!(
            error,
            ActionError::Busy
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::Unavailable(_)
        ) && self.retry_transient_action(stage, &error)
        {
            return;
        }
        if matches!(error, ActionError::BankDeposit(_)) {
            self.deposit_failure(error);
            return;
        }
        if let Some((code, detail)) = tagged_failure(&error) {
            self.fail(code, Arc::from(detail));
            return;
        }
        if let ActionError::Blocked(message) = &error {
            if matches!(stage, "Select" | "Access") {
                self.fail("bank-unavailable", Arc::clone(message));
                return;
            }
        }
        match stage_code(stage) {
            Some(code) => self.fail(code, format!("{code}: {error:?}")),
            None => self.action_failure(error),
        }
    }

    pub(super) fn begin_stray_modal(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let Some(args) = OneOpArgs::stray_modal(tick.cx.snapshot()) else {
            return false;
        };
        match tick.actions.begin::<OneOp>(args, &mut tick.cx) {
            Ok(handle) => self.active = Active::Tend(handle),
            Err(error) => self.action_failure(error),
        }
        true
    }

    pub(super) fn active_transfer_in_flight(&self) -> bool {
        match &self.active {
            Active::Acquire(run) => run.transfer_in_flight(),
            _ => false,
        }
    }

    pub(super) fn interrupt_active_transfer(&mut self, tick: &mut NativeTick<'_>) {
        if self.survival_interrupting || !self.active_transfer_in_flight() {
            return;
        }
        match &mut self.active {
            Active::Acquire(run) => run.interrupt_transfer(tick.actions),
            _ => return,
        }
        self.survival_interrupting = true;
    }
}

/// The bank-trip codes a failure message names as its prefix, with the
/// detail that follows them.
fn tagged_failure(error: &ActionError) -> Option<(&'static str, &str)> {
    let ActionError::Failed(message) = error else {
        return None;
    };
    for code in [
        "tool-missing",
        "tool-unusable",
        "bank-unavailable",
        "bank-close-failed",
    ] {
        if message
            .strip_prefix(code)
            .is_some_and(|tail| tail.starts_with(':'))
        {
            let detail = if code.starts_with("tool-") {
                message
                    .split_once(": ")
                    .map_or(message.as_ref(), |(_, detail)| detail)
            } else {
                message.as_ref()
            };
            return Some((code, detail));
        }
    }
    None
}

/// The failure code a bank stage reports, or None for a stage with no code.
fn stage_code(stage: &str) -> Option<&'static str> {
    Some(match stage {
        "Select" | "Access" | "Open" => "bank-unavailable",
        "Deposit" => "bank-deposit-failed",
        "Withdraw" => "bank-withdraw-failed",
        "Close" => "bank-close-failed",
        _ => return None,
    })
}
