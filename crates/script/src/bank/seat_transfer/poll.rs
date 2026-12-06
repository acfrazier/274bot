//! The bank transfer machine: each tick resumes the phase the operation is in,
//! until it settles with a value or an error.

use super::deposit::{DepositLoop, DepositStep};
use super::support::{bank_open, bank_ready, lock_hooks, unavailable};
use super::{
    CallbackContinuation, CloseWait, NoteModeWait, Phase, ReadyWait, SendAfter, SnapshotWait,
    Transfer, TransferAnswer, TransferArgs, TransferValue, Turn, CALLBACK_ERROR,
};
use crate::bank::ops::{self, CloseScan, TRANSFER_OBSERVED_TICK_LIMIT};
use crate::interact::InteractReq;
use crate::native::{defer_budget, ActionContext, ActionError, NativeMachine};
use serde_json::json;
use std::task::Poll;

const DEPOSIT_VIEW_ERROR: &str = "bank deposit view did not post";

impl NativeMachine for Transfer {
    type Args = TransferArgs;
    type Output = TransferValue;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Ok(Self {
            args,
            phase: Phase::Start,
            callback: None,
            login_session: cx.run().session,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if cx.run().session != self.login_session && !matches!(&self.phase, Phase::Deposit(_)) {
            // A kept request resumes, but its old interface operation does not.
            // Deposit loops take their normal closed-bank exit below.
            return Poll::Ready(Ok(TransferValue::Bool(false)));
        }
        if let Some(settled) = self.resume_callback() {
            return settled;
        }
        loop {
            let phase = std::mem::replace(&mut self.phase, Phase::Start);
            match self.step(cx, phase) {
                Turn::Ready(result) => return Poll::Ready(result),
                Turn::Pending => return Poll::Pending,
                Turn::Again => {}
            }
        }
    }
}

impl Transfer {
    /// Consumes a finished callback answer. `None` means the answer applied and
    /// the phase may run; `Some` settles the poll (still pending, or failed).
    fn resume_callback(&mut self) -> Option<Poll<Result<TransferValue, ActionError>>> {
        let continuation = self.callback?;
        let answer = lock_hooks(&self.args.hooks).answer.take();
        let Some(answer) = answer else {
            return Some(Poll::Pending);
        };
        self.callback = None;
        let value = match answer {
            TransferAnswer::Failed => {
                return Some(Poll::Ready(Err(unavailable(CALLBACK_ERROR))));
            }
            TransferAnswer::Value(value) => value,
        };
        self.apply_callback(value, continuation)
            .err()
            .map(|error| Poll::Ready(Err(error)))
    }

    fn step(&mut self, cx: &mut ActionContext<'_>, phase: Phase) -> Turn {
        match phase {
            Phase::Start => self.step_start(cx),
            Phase::Emit { request, after } => self.step_emit(cx, request, after),
            Phase::AwaitDepositLabel { request_id } => {
                self.step_await_deposit_label(cx, request_id)
            }
            Phase::AwaitWithdrawLabel {
                request_id,
                generation,
            } => self.step_await_withdraw_label(cx, request_id, generation),
            Phase::Deposit(deposit) => self.step_deposit(cx, deposit),
            Phase::CloseAwait(wait) => self.step_close_await(cx, wait),
            Phase::NoteModeAwait(wait) => self.step_note_mode_await(cx, wait),
            Phase::WaitReady(wait) => self.step_wait_ready(cx, wait),
            Phase::WaitSnapshotAfter(wait) => self.step_wait_snapshot_after(cx, wait),
            other => self.step_withdraw(cx, other),
        }
    }

    fn step_start(&mut self, cx: &mut ActionContext<'_>) -> Turn {
        match self.prepare_start(cx) {
            Ok(Some(value)) => Turn::Ready(Ok(value)),
            Ok(None) => Turn::Again,
            Err(error) => Turn::Ready(Err(error)),
        }
    }

    fn step_emit(
        &mut self,
        cx: &mut ActionContext<'_>,
        request: InteractReq,
        after: SendAfter,
    ) -> Turn {
        if cx.interaction_event_spent() {
            self.phase = Phase::Emit { request, after };
            return Turn::Pending;
        }
        let after = match after {
            SendAfter::Delta { goal, baseline } => {
                let snapshot = cx.snapshot();
                let baseline = snapshot.inventory().map_or(baseline, |observed| {
                    ops::count_id(observed.value, goal.lands_as_id)
                });
                SendAfter::Delta { goal, baseline }
            }
            after => after,
        };
        let request_id = match defer_budget(cx.emit(request.clone())) {
            Poll::Pending => {
                self.phase = Phase::Emit { request, after };
                return Turn::Pending;
            }
            Poll::Ready(Err(error)) => return Turn::Ready(Err(error)),
            Poll::Ready(Ok(request_id)) => request_id,
        };
        self.phase = after.into_phase(request_id, cx.evidence().tick, cx.active_now());
        Turn::Pending
    }

    fn step_await_deposit_label(&mut self, cx: &ActionContext<'_>, request_id: u64) -> Turn {
        if cx.interaction_receipt(request_id).is_some() {
            return Turn::Ready(Ok(TransferValue::Bool(true)));
        }
        self.phase = Phase::AwaitDepositLabel { request_id };
        Turn::Pending
    }

    fn step_await_withdraw_label(
        &mut self,
        cx: &ActionContext<'_>,
        request_id: u64,
        generation: u64,
    ) -> Turn {
        let Some(receipt) = cx.interaction_receipt(request_id) else {
            self.phase = Phase::AwaitWithdrawLabel {
                request_id,
                generation,
            };
            return Turn::Pending;
        };
        let same_session = self.same_bank_session(cx, generation);
        Turn::Ready(Ok(TransferValue::Bool(receipt.accepted && same_session)))
    }

    fn step_deposit(&mut self, cx: &mut ActionContext<'_>, mut deposit: DepositLoop) -> Turn {
        let login_matches = cx.run().session == self.login_session;
        match deposit.step(cx, login_matches) {
            DepositStep::Continue => {
                self.phase = Phase::Deposit(deposit);
                Turn::Again
            }
            DepositStep::Wait => {
                self.phase = Phase::Deposit(deposit);
                Turn::Pending
            }
            DepositStep::Done => Turn::Ready(Ok(TransferValue::Void)),
            DepositStep::Fail => Turn::Ready(Err(unavailable(DEPOSIT_VIEW_ERROR))),
            DepositStep::Call {
                hook,
                args,
                continuation,
            } => {
                self.phase = Phase::Deposit(deposit);
                match self.post_callback(hook, args, continuation) {
                    Ok(()) => Turn::Pending,
                    Err(error) => Turn::Ready(Err(error)),
                }
            }
            DepositStep::Send {
                request,
                id,
                before,
                generation,
            } => {
                self.phase = Phase::Emit {
                    request,
                    after: SendAfter::Deposit {
                        loop_state: deposit,
                        id,
                        before,
                        generation,
                    },
                };
                Turn::Again
            }
        }
    }

    fn step_close_await(&mut self, cx: &mut ActionContext<'_>, wait: CloseWait) -> Turn {
        let Some(receipt) = cx.interaction_receipt(wait.request_id) else {
            self.phase = Phase::CloseAwait(wait);
            return Turn::Pending;
        };
        if !receipt.accepted {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        let snapshot = cx.snapshot();
        let session = snapshot.bank_session();
        let open = session.is_some_and(|session| session.value.open);
        let side = session.map_or(-1, |session| session.value.side);
        let generation = session.map_or(0, |session| session.value.generation);
        let timeout_reached = match wait.timeout {
            Some(timeout) => cx.active_now().saturating_sub(wait.started_at) >= timeout,
            None => {
                open && cx.evidence().tick.saturating_sub(wait.started_tick)
                    >= TRANSFER_OBSERVED_TICK_LIMIT
            }
        };
        match ops::close_progress(
            ops::CloseFlags {
                open,
                same_login: cx.run().session == self.login_session,
                deadline_reached: timeout_reached,
            },
            side,
            generation,
            wait.baseline,
        ) {
            CloseScan::Complete | CloseScan::AlreadyShut => {
                Turn::Ready(Ok(TransferValue::Bool(true)))
            }
            CloseScan::SessionReplaced | CloseScan::TimedOut => {
                Turn::Ready(Ok(TransferValue::Bool(false)))
            }
            CloseScan::SideHeld | CloseScan::Waiting => {
                self.phase = Phase::CloseAwait(wait);
                Turn::Pending
            }
        }
    }

    fn step_note_mode_await(&mut self, cx: &mut ActionContext<'_>, wait: NoteModeWait) -> Turn {
        let Some(receipt) = cx.interaction_receipt(wait.request_id) else {
            self.phase = Phase::NoteModeAwait(wait);
            return Turn::Pending;
        };
        if !receipt.accepted {
            return Turn::Ready(Ok(TransferValue::Void));
        }
        if cx.evidence().tick > wait.from_tick {
            return Turn::Ready(Ok(TransferValue::NoteMode {
                generation: wait.generation,
                intent: wait.intent,
            }));
        }
        self.phase = Phase::NoteModeAwait(wait);
        Turn::Pending
    }

    fn step_wait_ready(&mut self, cx: &mut ActionContext<'_>, wait: ReadyWait) -> Turn {
        let snapshot = cx.snapshot();
        if bank_ready(snapshot) {
            return Turn::Ready(Ok(TransferValue::Bool(true)));
        }
        if !bank_open(snapshot) {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        if cx.active_now() < wait.deadline {
            self.phase = Phase::WaitReady(wait);
            return Turn::Pending;
        }
        if wait.log_present && !wait.log_called {
            self.phase = Phase::WaitReady(ReadyWait {
                log_called: true,
                ..wait
            });
            return match self.post_callback(
                "log",
                vec![json!("bank: opened but the item list never arrived")],
                CallbackContinuation::WaitReadyLog,
            ) {
                Ok(()) => Turn::Pending,
                Err(error) => Turn::Ready(Err(error)),
            };
        }
        Turn::Ready(Ok(TransferValue::Bool(false)))
    }

    fn step_wait_snapshot_after(&mut self, cx: &mut ActionContext<'_>, wait: SnapshotWait) -> Turn {
        let snapshot = cx.snapshot();
        if !bank_open(snapshot) {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        if snapshot.bank().is_some()
            && snapshot
                .bank_snapshot_generation()
                .is_some_and(|generation| (generation as f64) > wait.baseline)
        {
            return Turn::Ready(Ok(TransferValue::Bool(true)));
        }
        if cx.active_now() >= wait.deadline {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        self.phase = Phase::WaitSnapshotAfter(wait);
        Turn::Pending
    }
}
