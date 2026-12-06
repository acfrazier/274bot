//! Settlement of the active bank operation: each poll turns the outcome of
//! the operation the run is waiting on into the run's next phase or a failure.

use super::*;

impl AcquireRun {
    /// Poll the active operation and settle what it reports. The run has no
    /// active operation once the settlement leaves none pending.
    pub(super) fn poll_active(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Poll<Result<(), ActionError>> {
        match std::mem::take(&mut self.active) {
            Active::None => {}
            Active::Select(select) => self.poll_select(select, tick)?,
            Active::SelectOther(select) => self.poll_select_other(select, tick)?,
            Active::Walk(walk) => self.poll_walk(walk, tick)?,
            Active::Open(handle) => self.poll_open(handle, tick)?,
            Active::Deposit(handle) => self.poll_deposit(handle, tick)?,
            Active::Machine(handle) => self.poll_machine(handle, tick)?,
            Active::Close(handle) => self.poll_close(handle, tick)?,
            Active::Wear(handle) => self.poll_wear(handle, tick)?,
        }
        if matches!(self.active, Active::None) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn poll_select(
        &mut self,
        mut select: PrereqSelect,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let no_candidate = select
            .inspect_in(&mut tick.cx, |select, cx| select.no_candidate(cx))
            .unwrap_or(false);
        match select.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => self.active = Active::Select(select),
            Poll::Ready(Err(ActionError::Failed(detail))) if no_candidate => {
                // Only the typed NoCandidate receipt keeps Acquire's
                // stable terminal contract; unrelated failures propagate.
                return Err(self.no_bank_candidate(Some(detail)));
            }
            Poll::Ready(Err(error)) => return Err(self.attach_last_access_reason(error)),
            Poll::Ready(Ok(selected)) => self.settle_pick(selected)?,
        }
        Ok(())
    }

    fn poll_select_other(
        &mut self,
        mut select: PrereqSelectOther,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match select.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => self.active = Active::SelectOther(select),
            Poll::Ready(Err(ActionError::Failed(_))) => self.no_alternate_bank(),
            Poll::Ready(Err(error)) => return Err(self.attach_last_access_reason(error)),
            Poll::Ready(Ok(selected)) => self.settle_pick(selected)?,
        }
        Ok(())
    }

    fn poll_walk(
        &mut self,
        mut walk: PrereqWalk,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match walk.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => self.active = Active::Walk(walk),
            Poll::Ready(Err(error)) => return Err(self.attach_last_access_reason(error)),
            Poll::Ready(Ok(receipt)) => {
                if let Some(state) = self.access_recovery.as_mut() {
                    if receipt.end != WalkEnd::Arrived {
                        state.last_reason = Some(receipt.failure_detail_or_fallback());
                    }
                }
                let retry = self
                    .walk_retry
                    .as_mut()
                    .expect("walk registered at submission");
                match retry.observe(receipt, WalkRecoveryFrame::new(&tick.cx), false) {
                    None => {}
                    Some(Err(error)) => return Err(error.into_action_error()),
                    Some(Ok(_)) => {
                        self.finish_walk_arrival();
                        self.phase = Phase::Open;
                    }
                }
            }
        }
        Ok(())
    }

    fn poll_open(
        &mut self,
        handle: ActionHandle<bank::Open>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Open(handle),
            Poll::Ready(Ok(())) => self.phase = Phase::Deposit,
            Poll::Ready(Err(ActionError::Failed(message)))
                if matches!(self.request.stage, BankStage::Planned)
                    && matches!(
                        message.as_ref(),
                        "bank did not open" | "bank item table unavailable"
                    ) =>
            {
                if let Some(state) = self.access_recovery.as_mut() {
                    state.last_reason = Some(message);
                }
                self.phase = Phase::Open
            }
            Poll::Ready(Err(error)) => return Err(error),
        }
        Ok(())
    }

    fn poll_deposit(
        &mut self,
        handle: ActionHandle<bank::Deposit>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Deposit(handle),
            Poll::Ready(_) if self.interrupted => {}
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Ready(Ok(deposited)) => {
                self.deposited = self.deposited.saturating_add(deposited);
                self.deposit_done = true;
                self.phase = self.after_deposit();
            }
        }
        Ok(())
    }

    fn poll_machine(
        &mut self,
        handle: ActionHandle<BankMachine>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Machine(handle),
            Poll::Ready(_) if self.interrupted => {}
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Ready(Ok(receipt)) => {
                self.complete &= receipt.complete;
                self.deposited = self.deposited.saturating_add(receipt.deposited);
                if self.phase == Phase::Deposit {
                    self.deposit_done = true;
                    self.phase = self.after_deposit();
                } else {
                    if let Some(action) = self.action() {
                        self.withdrew_any |= withdrawn_count(&action, &tick.cx.snapshot().stock())
                            > self.withdrawal_before;
                        if !matches!(action, BankAction::Close) {
                            self.last_bank = Some(receipt);
                        }
                    }
                    self.index += 1;
                }
            }
        }
        Ok(())
    }

    fn poll_close(
        &mut self,
        handle: ActionHandle<bank::Close>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Close(handle),
            Poll::Ready(Ok(())) => self.phase = Phase::Shop,
            Poll::Ready(Err(ActionError::Failed(message)))
                if message.as_ref() == "bank did not close" =>
            {
                if !bank_open(&tick.cx) {
                    return Err(ActionError::Failed(Arc::from(format!(
                        "bank-close-failed: {message}"
                    ))));
                }
                self.phase = Phase::Close;
            }
            Poll::Ready(Err(error)) => return Err(error),
        }
        Ok(())
    }

    fn poll_wear(
        &mut self,
        handle: ActionHandle<OneOp>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Wear(handle),
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Ready(Ok(false)) => {
                return Err(ActionError::Failed(Arc::from(
                    "the selected item was not equipped",
                )))
            }
            Poll::Ready(Ok(true)) => self.wear_index += 1,
        }
        Ok(())
    }
}
