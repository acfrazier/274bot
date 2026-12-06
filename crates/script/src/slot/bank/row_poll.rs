//! Polling a bank row's transaction step by step.

use super::*;
use crate::bank::ops::{self, NoteIntent};
use crate::bank::request::{
    BankSeatArgs, BankSeatOperation, BANK_NEAREST_HOOK_AFTER_DEPOSIT, HOOK_LOG,
};
use crate::bank::seat_open::{Opening, OpeningArgs, OpeningValue};
use crate::bank::seat_sort::{Sort, SortArgs};
use crate::bank::seat_transfer::{Transfer, TransferAnswer, TransferCall, TransferValue};
use crate::local_state::SlotState;
use crate::native::request::NativeKind;
use crate::native::NativeMachine;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions};
use crate::native_bank::bank_value;
use crate::quester::prereq::reach::PrereqOpening;
use crate::quester::prereq::walk::PrereqWalk;
use serde_json::{json, Value};
use std::task::Poll;
use std::time::Duration;

impl BankRow {
    pub(super) fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        env: &mut BankPollEnv<'_>,
    ) -> Poll<Result<Value, ActionError>> {
        // A same-frame continuation can change policy but never replenishes
        // the slot's action or transition budget.
        loop {
            let job = std::mem::replace(&mut self.job, Job::Finished);
            let step = self.poll_job(job, actions, cx, env);
            match step {
                PollStep::Continue => continue,
                PollStep::Pending => return Poll::Pending,
                PollStep::Ready(result) => return Poll::Ready(result),
            }
        }
    }

    fn poll_job(
        &mut self,
        job: Job,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        env: &mut BankPollEnv<'_>,
    ) -> PollStep {
        match job {
            Job::Start(request) => self.poll_start(request, actions, cx, env),
            Job::StartOpening(args) => self.poll_start_opening(args, actions, cx),
            Job::ResumeOpening { kind, handle, args } => {
                self.poll_resume_opening(kind, handle, args, actions, cx)
            }
            Job::ResumePrereqOpening { kind, action } => {
                self.poll_resume_prereq_opening(kind, action, actions, cx)
            }
            Job::ResumeTransfer { kind, handle } => {
                self.poll_resume_transfer(kind, handle, actions, cx)
            }
            Job::ResumeSort { kind, handle } => self.poll_resume_sort(kind, handle, actions, cx),
            other => self.poll_flow_job(other, actions, cx, env),
        }
    }

    /// The jobs that advance a running opening, transfer, deposit or return.
    fn poll_flow_job(
        &mut self,
        job: Job,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        env: &mut BankPollEnv<'_>,
    ) -> PollStep {
        match job {
            Job::Opening { handle, args } => self.poll_opening(handle, args, actions, cx),
            Job::PrereqOpening(action) => {
                self.poll_prereq_opening(action, actions, cx, env.slot_state)
            }
            Job::Transfer(handle) => self.poll_transfer(handle, actions, cx, env),
            Job::Wait(wait) => self.poll_wait(wait, cx, env),
            Job::AfterDeposit { asked } => self.poll_after_deposit(asked, cx),
            Job::Settle { due } => self.poll_settle(due, cx),
            Job::Return { deadline } => self.poll_return(deadline, actions, cx),
            other => self.poll_tail_job(other, actions, cx, env),
        }
    }

    /// The remaining jobs: a walk home, observation waits, a sort, a log and
    /// a settled value.
    fn poll_tail_job(
        &mut self,
        job: Job,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        env: &mut BankPollEnv<'_>,
    ) -> PollStep {
        match job {
            Job::ReturnWalk { walk, deadline } => {
                self.poll_return_walk(walk, deadline, actions, cx, env.slot_state)
            }
            Job::Pace { accepted } => poll_pace_job(&mut self.job, accepted, cx),
            Job::Backpack(wait) => poll_backpack_job(&mut self.job, wait, cx),
            Job::Sort(handle) => self.poll_sort(handle, actions, cx),
            Job::Log {
                message,
                asked,
                then,
            } => self.poll_log(message, asked, then),
            Job::Settled(value) => PollStep::Ready(Ok(value)),
            // `Finished` is the job slot a completed poll leaves behind.
            _ => PollStep::Ready(Err(ActionError::Stale)),
        }
    }

    fn poll_resume_opening(
        &mut self,
        kind: NativeKind,
        mut handle: ActionHandle<Opening>,
        args: OpeningArgs,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> PollStep {
        match actions.resume_kept(kind, &mut handle, cx) {
            Ok(()) => {
                self.job = Job::Opening { handle, args };
                PollStep::Continue
            }
            Err(error) if is_transient_resume(&error) => {
                self.job = Job::ResumeOpening { kind, handle, args };
                PollStep::Pending
            }
            Err(error) => PollStep::Ready(Err(error)),
        }
    }

    fn poll_resume_prereq_opening(
        &mut self,
        kind: NativeKind,
        mut action: PrereqOpening,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> PollStep {
        match action.resume_after_session(actions, kind, cx) {
            Ok(()) => {
                self.job = Job::PrereqOpening(action);
                PollStep::Continue
            }
            Err(error) if is_transient_resume(&error) => {
                self.job = Job::ResumePrereqOpening { kind, action };
                PollStep::Pending
            }
            Err(error) => PollStep::Ready(Err(error)),
        }
    }

    fn poll_resume_transfer(
        &mut self,
        kind: NativeKind,
        mut handle: ActionHandle<Transfer>,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> PollStep {
        match actions.resume_kept(kind, &mut handle, cx) {
            Ok(()) => {
                self.job = Job::Transfer(handle);
                PollStep::Continue
            }
            Err(error) if is_transient_resume(&error) => {
                self.job = Job::ResumeTransfer { kind, handle };
                PollStep::Pending
            }
            Err(error) => PollStep::Ready(Err(error)),
        }
    }

    fn poll_resume_sort(
        &mut self,
        kind: NativeKind,
        mut handle: ActionHandle<Sort>,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> PollStep {
        match actions.resume_kept(kind, &mut handle, cx) {
            Ok(()) => {
                self.job = Job::Sort(handle);
                PollStep::Continue
            }
            Err(error) if is_transient_resume(&error) => {
                self.job = Job::ResumeSort { kind, handle };
                PollStep::Pending
            }
            Err(_) => PollStep::Ready(Ok(handle
                .inspect(Sort::closed_result)
                .unwrap_or_else(Sort::closed_empty))),
        }
    }

    fn poll_transfer(
        &mut self,
        handle: ActionHandle<Transfer>,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        env: &mut BankPollEnv<'_>,
    ) -> PollStep {
        match actions.poll(&handle, cx) {
            Poll::Pending => {
                self.job = Job::Transfer(handle);
                PollStep::Pending
            }
            Poll::Ready(result) => {
                if self.task.is_some() {
                    match self.task_transfer_done(result, cx) {
                        Some(Ok(job)) => {
                            self.job = job;
                            PollStep::Continue
                        }
                        Some(Err(error)) => PollStep::Ready(Err(error)),
                        None => PollStep::Ready(Err(ActionError::Stale)),
                    }
                } else if let Some(result) = self.transfer_done(result, env.note) {
                    PollStep::Ready(result)
                } else {
                    PollStep::Continue
                }
            }
        }
    }

    fn poll_wait(
        &mut self,
        mut wait: Transfer,
        cx: &mut ActionContext<'_>,
        env: &mut BankPollEnv<'_>,
    ) -> PollStep {
        match wait.poll(cx) {
            Poll::Pending => {
                self.job = Job::Wait(wait);
                PollStep::Pending
            }
            Poll::Ready(result) => {
                if let Some(result) = self.transfer_done(result, env.note) {
                    PollStep::Ready(result)
                } else {
                    PollStep::Continue
                }
            }
        }
    }

    fn poll_settle(&mut self, due: u64, cx: &ActionContext<'_>) -> PollStep {
        if cx.evidence().tick < due {
            self.job = Job::Settle { due };
            PollStep::Pending
        } else {
            self.job = Job::Return { deadline: None };
            PollStep::Continue
        }
    }

    fn poll_sort(
        &mut self,
        handle: ActionHandle<Sort>,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> PollStep {
        match actions.poll(&handle, cx) {
            Poll::Pending => {
                self.job = Job::Sort(handle);
                PollStep::Pending
            }
            Poll::Ready(Ok(value)) => PollStep::Ready(Ok(value)),
            // A replaced session or a cancelled owner ends the sort
            // as the upstream closed-bank round does, with the
            // progress the machine retained.
            Poll::Ready(Err(ActionError::Stale | ActionError::Cancelled)) => {
                PollStep::Ready(Ok(handle
                    .inspect(Sort::closed_result)
                    .unwrap_or_else(Sort::closed_empty)))
            }
            Poll::Ready(Err(error)) => PollStep::Ready(Err(error)),
        }
    }

    pub(super) fn poll_start(
        &mut self,
        request: BankSeatArgs,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        env: &mut BankPollEnv<'_>,
    ) -> PollStep {
        if matches!(
            request.operation,
            BankSeatOperation::PurgePack
                | BankSeatOperation::WithdrawCoins
                | BankSeatOperation::Pace
                | BankSeatOperation::BackpackReady
        ) {
            self.job = self.start_task(request, cx);
            return PollStep::Continue;
        }
        if request.operation == BankSeatOperation::Sort {
            if !cx.may_begin_this_tick() {
                self.job = Job::Start(request);
                return PollStep::Pending;
            }
            let args = SortArgs {
                log: request.hooks_present & HOOK_LOG != 0,
                overrides: request.category_overrides,
                hooks: Arc::clone(&self.hooks),
            };
            return match actions.begin::<Sort>(args, cx) {
                Ok(handle) => {
                    self.job = Job::Sort(handle);
                    PollStep::Pending
                }
                Err(error) => PollStep::Ready(Err(error)),
            };
        }
        let waiting = matches!(
            request.operation,
            BankSeatOperation::WaitReady | BankSeatOperation::WaitSnapshotAfter
        );
        if !waiting && !cx.may_begin_this_tick() {
            self.job = Job::Start(request);
            return PollStep::Pending;
        }
        if is_opening(request.operation) {
            self.job = Job::StartOpening(OpeningArgs {
                request,
                facts: Arc::clone(env.facts),
                preferences: env.preferences,
                hooks: Arc::clone(&self.hooks),
                selection_refused: false,
            });
            return PollStep::Continue;
        }
        let generation = cx
            .snapshot()
            .bank_session()
            .map_or(0, |session| session.value.generation);
        let intent = env.note.map_or(NoteIntent::Item, |(stored, intent)| {
            ops::note_intent(stored, intent, generation)
        });
        let args = self.transfer_args(request, intent, env.common_casket_id);
        let started = if waiting {
            Transfer::begin(args, cx).map(Job::Wait)
        } else {
            actions.begin::<Transfer>(args, cx).map(Job::Transfer)
        };
        // The begin may emit. Never complete its owner before that
        // emission reaches the host's dispatch lane.
        match started {
            Ok(job) => {
                self.job = job;
                PollStep::Pending
            }
            Err(error) => PollStep::Ready(Err(error)),
        }
    }

    pub(super) fn poll_start_opening(
        &mut self,
        args: OpeningArgs,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> PollStep {
        if !cx.may_begin_this_tick() {
            self.job = Job::StartOpening(args);
            return PollStep::Pending;
        }
        match actions.begin::<Opening>(args.clone(), cx) {
            Ok(handle) => {
                self.job = Job::Opening { handle, args };
                PollStep::Pending
            }
            Err(ActionError::BudgetExhausted | ActionError::Held) => {
                PollStep::Ready(Err(ActionError::BudgetExhausted))
            }
            Err(error) => PollStep::Ready(Err(error)),
        }
    }

    pub(super) fn handle_opening_value(&mut self, value: OpeningValue) -> PollStep {
        match value {
            OpeningValue::Bool(ready) => match self.after_open(ready) {
                Some(value) => PollStep::Ready(Ok(value)),
                None => PollStep::Continue,
            },
            OpeningValue::Selected { bank, selected } => {
                self.selected_bank = Some(selected);
                PollStep::Ready(Ok(bank.as_ref().map(bank_value).unwrap_or(Value::Null)))
            }
        }
    }

    pub(super) fn poll_opening(
        &mut self,
        handle: ActionHandle<Opening>,
        args: OpeningArgs,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> PollStep {
        let allow = handle
            .inspect_in(cx, |opening, cx| opening.prereq_allow(cx))
            .flatten();
        match actions.poll(&handle, cx) {
            Poll::Pending => {
                self.job = Job::Opening { handle, args };
                PollStep::Pending
            }
            Poll::Ready(Ok(value)) => self.handle_opening_value(value),
            Poll::Ready(Err(ActionError::NeedsStep(gates))) => {
                let Some(allow) = allow else {
                    return PollStep::Ready(Err(ActionError::NeedsStep(gates)));
                };
                match PrereqOpening::resolve_after(args, ActionError::NeedsStep(gates), allow, cx) {
                    Ok(action) => {
                        self.job = Job::PrereqOpening(action);
                        PollStep::Continue
                    }
                    Err((args, ActionError::NeedsEvidence(_) | ActionError::Prerequisite(_))) => {
                        self.job = Job::StartOpening(args.after_prerequisite_refusal());
                        PollStep::Continue
                    }
                    Err((_, error)) => PollStep::Ready(Err(error)),
                }
            }
            Poll::Ready(Err(error)) => PollStep::Ready(Err(error)),
        }
    }

    pub(super) fn poll_prereq_opening(
        &mut self,
        mut action: PrereqOpening,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        slot_state: Option<&SlotState>,
    ) -> PollStep {
        match action.poll(actions, cx, slot_state) {
            Poll::Pending => {
                self.job = Job::PrereqOpening(action);
                PollStep::Pending
            }
            Poll::Ready(Ok(value)) => self.handle_opening_value(value),
            Poll::Ready(Err(ActionError::NeedsEvidence(_) | ActionError::Prerequisite(_))) => {
                self.job = Job::StartOpening(action.into_args().after_prerequisite_refusal());
                PollStep::Continue
            }
            Poll::Ready(Err(error)) => PollStep::Ready(Err(error)),
        }
    }

    pub(super) fn poll_after_deposit(&mut self, asked: bool, cx: &ActionContext<'_>) -> PollStep {
        if self
            .trip
            .as_ref()
            .is_some_and(|trip| trip.hooks_present & BANK_NEAREST_HOOK_AFTER_DEPOSIT != 0)
        {
            let answer = {
                let mut hooks = self.hooks.lock().unwrap_or_else(|error| error.into_inner());
                if !asked {
                    hooks.pending = Some(TransferCall {
                        hook: "afterDeposit",
                        args: Vec::new(),
                    });
                    self.job = Job::AfterDeposit { asked: true };
                    return PollStep::Pending;
                }
                hooks.answer.take()
            };
            match answer {
                None => {
                    self.job = Job::AfterDeposit { asked: true };
                    return PollStep::Pending;
                }
                Some(TransferAnswer::Failed) => {
                    return PollStep::Ready(Err(ActionError::Failed(Arc::from(
                        "bank callback failed",
                    ))));
                }
                Some(TransferAnswer::Value(_)) => {}
            }
        }
        self.job = Job::Settle {
            due: cx.evidence().tick.saturating_add(1),
        };
        PollStep::Continue
    }

    pub(super) fn poll_return(
        &mut self,
        deadline: Option<Duration>,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> PollStep {
        let Some(target) = self.trip.as_ref().and_then(|trip| trip.return_to) else {
            return PollStep::Ready(Ok(json!(true)));
        };
        if deadline.is_some_and(|deadline| cx.active_now() >= deadline) {
            return PollStep::Ready(Ok(json!(true)));
        }
        if cx
            .snapshot()
            .here()
            .is_some_and(|here| cx.snapshot().walk_arrived(here.value, target, 6))
        {
            return PollStep::Ready(Ok(json!(true)));
        }
        let request = crate::native::WalkRequest {
            dialogue_prefer: None,
            target,
            candidate_goals: None,
            loc_id: None,
            radius: 6,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            options: crate::native::WalkOptions {
                allow_teleports: crate::native::WalkBit::Forbid,
                allow_wilderness: crate::native::WalkBit::Allow,
                ..Default::default()
            },
            required_after: cx.evidence(),
            evidence: None,
            cross: Box::new([]),
            avoid: Box::new([]),
            protect: false,
            food_guard: false,
            cure_guard: false,
            allow: Default::default(),
        };
        match PrereqWalk::begin(request, actions, cx) {
            Ok(walk) => {
                self.job = Job::ReturnWalk {
                    walk,
                    deadline: deadline.unwrap_or_else(|| {
                        cx.active_now().saturating_add(Duration::from_secs(120))
                    }),
                };
                PollStep::Pending
            }
            Err(ActionError::BudgetExhausted | ActionError::Held) => {
                self.job = Job::Return { deadline };
                PollStep::Pending
            }
            // Frozen BankNearest does not use the walk's result.
            Err(_) => PollStep::Ready(Ok(json!(true))),
        }
    }

    pub(super) fn poll_return_walk(
        &mut self,
        mut walk: PrereqWalk,
        deadline: Duration,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        slot_state: Option<&SlotState>,
    ) -> PollStep {
        if cx.active_now() >= deadline {
            return PollStep::Ready(Ok(json!(true)));
        }
        match walk.poll(actions, cx, slot_state) {
            Poll::Ready(Ok(receipt)) if receipt.end == crate::native::WalkEnd::Cancelled => {
                // Pause ended the host follow, not the bank trip.
                // Revalidate its return target without extending
                // the original active-time bound.
                self.job = Job::Return {
                    deadline: Some(deadline),
                };
            }
            Poll::Ready(_) => return PollStep::Ready(Ok(json!(true))),
            Poll::Pending => self.job = Job::ReturnWalk { walk, deadline },
        }
        PollStep::Pending
    }

    pub(super) fn poll_log(&mut self, message: String, asked: bool, then: Box<Job>) -> PollStep {
        let mut hooks = self.hooks.lock().unwrap_or_else(|error| error.into_inner());
        if !asked {
            if hooks.pending.is_some() || hooks.answer.is_some() {
                return PollStep::Ready(Err(ActionError::Failed(Arc::from(
                    "bank callback mailbox is occupied",
                ))));
            }
            hooks.pending = Some(TransferCall {
                hook: "log",
                args: vec![json!(message)],
            });
            drop(hooks);
            self.job = Job::Log {
                message: String::new(),
                asked: true,
                then,
            };
            return PollStep::Pending;
        }
        let answer = hooks.answer.take();
        drop(hooks);
        match answer {
            None => {
                self.job = Job::Log {
                    message,
                    asked: true,
                    then,
                };
                PollStep::Pending
            }
            Some(TransferAnswer::Failed) => {
                PollStep::Ready(Err(ActionError::Failed(Arc::from("bank callback failed"))))
            }
            Some(TransferAnswer::Value(_)) => {
                self.job = *then;
                PollStep::Continue
            }
        }
    }

    pub(super) fn transfer_done(
        &mut self,
        result: Result<TransferValue, ActionError>,
        note: &mut Option<(u64, NoteIntent)>,
    ) -> Option<Result<Value, ActionError>> {
        let value = match result {
            Err(error) => return Some(Err(error)),
            Ok(TransferValue::Bool(value)) => json!(value),
            Ok(TransferValue::Void) => Value::Null,
            Ok(TransferValue::NoteMode { generation, intent }) => {
                *note = Some((generation, intent));
                Value::Null
            }
        };
        if self.trip.is_some() {
            self.job = Job::AfterDeposit { asked: false };
            None
        } else {
            Some(Ok(value))
        }
    }
}
