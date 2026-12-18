mod deposit;
mod poll;
mod start;
mod support;
mod withdraw;

use crate::bank::ops::{CloseBaseline, NoteIntent, WithdrawGoal};
use crate::bank::request::BankSeatArgs;
use crate::interact::InteractReq;
use crate::native::ActionError;
use deposit::{DepositLoop, DepositPhase, DepositWait};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
pub(super) use support::{lock_hooks, unavailable};

pub(super) const CALLBACK_ERROR: &str = "bank callback failed";

/// One synchronous callback call posted to the isolate mailbox.
#[derive(Clone, Debug)]
pub struct TransferCall {
    pub hook: &'static str,
    pub args: Vec<Value>,
}

/// The isolate's synchronous callback result. Promise mirrors arrive as an
/// opaque object value, exactly as they do for the compatibility adapter.
#[derive(Clone, Debug)]
pub enum TransferAnswer {
    Value(Value),
    Failed,
}

/// The parent consumes `pending` once, then clears it and writes `answer`.
#[derive(Default)]
pub struct TransferHooks {
    pub pending: Option<TransferCall>,
    pub answer: Option<TransferAnswer>,
}

impl TransferHooks {
    pub(super) fn occupied(&self) -> bool {
        self.pending.is_some() || self.answer.is_some()
    }

    pub(super) fn post(&mut self, hook: &'static str, args: Vec<Value>) -> Result<(), ActionError> {
        if self.occupied() {
            return Err(unavailable("bank callback mailbox is occupied"));
        }
        self.pending = Some(TransferCall { hook, args });
        Ok(())
    }
}

pub(super) fn same_bank_session(
    cx: &crate::native::ActionContext<'_>,
    login_session: u64,
    generation: u64,
) -> bool {
    cx.run().session == login_session
        && cx
            .snapshot()
            .bank_session()
            .is_some_and(|session| session.value.open && session.value.generation == generation)
}

/// Arguments and slot-local callback and note-intent state for one transfer.
pub struct TransferArgs {
    pub request: BankSeatArgs,
    pub hooks: Arc<Mutex<TransferHooks>>,
    pub note_intent: NoteIntent,
    /// `match` for Bank.depositAllMatching, or `deposit` for a bank trip.
    pub matcher_hook: &'static str,
    pub matcher_with_id: bool,
    pub common_junk: bool,
    pub common_casket_id: Option<i32>,
}

/// The JavaScript-visible result for a native bank transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferValue {
    Bool(bool),
    Void,
    NoteMode { generation: u64, intent: NoteIntent },
}

/// Native owner for the bank transfer operations that use shared bank kernels.
pub struct Transfer {
    args: TransferArgs,
    phase: Phase,
    callback: Option<CallbackContinuation>,
    login_session: u64,
}

#[derive(Clone, Copy)]
enum CallbackContinuation {
    WaitReadyLog,
    DepositLog,
    DepositMatch,
}

/// What one phase step decided: settle the operation, wait for the next tick,
/// or run the next phase in the same tick.
enum Turn {
    Ready(Result<TransferValue, ActionError>),
    Pending,
    Again,
}

struct DeltaWait {
    request_id: u64,
    goal: WithdrawGoal,
    baseline: i32,
    sent_tick: u64,
    sent_at: Duration,
}

struct LoadAllWait {
    request_id: u64,
    item_id: i32,
    used_before: i32,
    generation: u64,
    started_tick: u64,
    started_at: Duration,
}

struct LoadFillWait {
    request_id: u64,
    goal: WithdrawGoal,
    sent_tick: u64,
}

struct CloseWait {
    request_id: u64,
    baseline: CloseBaseline,
    started_tick: u64,
    started_at: Duration,
    timeout: Option<Duration>,
}

struct NoteModeWait {
    request_id: u64,
    generation: u64,
    intent: NoteIntent,
    from_tick: u64,
}

struct ReadyWait {
    deadline: Duration,
    log_present: bool,
    log_called: bool,
}

struct SnapshotWait {
    baseline: f64,
    deadline: Duration,
}

enum Phase {
    Start,
    Emit {
        request: InteractReq,
        after: SendAfter,
    },
    AwaitDepositLabel {
        request_id: u64,
    },
    AwaitWithdrawLabel {
        request_id: u64,
        generation: u64,
    },
    DeltaNext {
        goal: WithdrawGoal,
        sent_tick: u64,
    },
    DeltaAwait(DeltaWait),
    LoadAllAwait(LoadAllWait),
    LoadFillNext {
        goal: WithdrawGoal,
        sent_tick: u64,
    },
    LoadFillAwait(LoadFillWait),
    Deposit(DepositLoop),
    CloseAwait(CloseWait),
    NoteModeAwait(NoteModeWait),
    WaitReady(ReadyWait),
    WaitSnapshotAfter(SnapshotWait),
}

enum SendAfter {
    DepositLabel,
    WithdrawLabel {
        generation: u64,
    },
    Delta {
        goal: WithdrawGoal,
        baseline: i32,
    },
    LoadAll {
        item_id: i32,
        used_before: i32,
        generation: u64,
    },
    LoadFill {
        goal: WithdrawGoal,
    },
    Deposit {
        loop_state: DepositLoop,
        id: i32,
        before: i32,
        generation: u64,
    },
    Close {
        baseline: CloseBaseline,
        timeout: Option<Duration>,
    },
    NoteMode {
        generation: u64,
        intent: NoteIntent,
    },
}

impl Transfer {
    fn same_bank_session(&self, cx: &crate::native::ActionContext<'_>, generation: u64) -> bool {
        same_bank_session(cx, self.login_session, generation)
    }

    fn post_callback(
        &mut self,
        hook: &'static str,
        args: Vec<Value>,
        continuation: CallbackContinuation,
    ) -> Result<(), ActionError> {
        lock_hooks(&self.args.hooks).post(hook, args)?;
        self.callback = Some(continuation);
        Ok(())
    }

    fn apply_callback(
        &mut self,
        value: Value,
        continuation: CallbackContinuation,
    ) -> Result<(), ActionError> {
        match continuation {
            CallbackContinuation::WaitReadyLog | CallbackContinuation::DepositLog => Ok(()),
            CallbackContinuation::DepositMatch => {
                let Phase::Deposit(deposit) = &mut self.phase else {
                    return Err(unavailable(CALLBACK_ERROR));
                };
                let DepositPhase::Match {
                    index,
                    asked: Some(asked),
                    predicate_hit: None,
                } = deposit.phase
                else {
                    return Err(unavailable(CALLBACK_ERROR));
                };
                deposit.phase = DepositPhase::Match {
                    index,
                    asked: Some(asked),
                    predicate_hit: Some(crate::bank::ops::truthy(&value)),
                };
                Ok(())
            }
        }
    }
}

impl SendAfter {
    fn into_phase(self, request_id: u64, tick: u64, now: Duration) -> Phase {
        match self {
            Self::DepositLabel => Phase::AwaitDepositLabel { request_id },
            Self::WithdrawLabel { generation } => Phase::AwaitWithdrawLabel {
                request_id,
                generation,
            },
            Self::Delta { goal, baseline } => Phase::DeltaAwait(DeltaWait {
                request_id,
                goal,
                baseline,
                sent_tick: tick,
                sent_at: now,
            }),
            Self::LoadAll {
                item_id,
                used_before,
                generation,
            } => Phase::LoadAllAwait(LoadAllWait {
                request_id,
                item_id,
                used_before,
                generation,
                started_tick: tick,
                started_at: now,
            }),
            Self::LoadFill { goal } => Phase::LoadFillAwait(LoadFillWait {
                request_id,
                goal,
                sent_tick: tick,
            }),
            Self::Deposit {
                mut loop_state,
                id,
                before,
                generation,
            } => {
                loop_state.phase = DepositPhase::Await(DepositWait {
                    request_id,
                    id,
                    before,
                    generation,
                    started_tick: tick,
                    started_at: now,
                });
                Phase::Deposit(loop_state)
            }
            Self::Close { baseline, timeout } => Phase::CloseAwait(CloseWait {
                request_id,
                baseline,
                started_tick: tick,
                started_at: now,
                timeout,
            }),
            Self::NoteMode { generation, intent } => Phase::NoteModeAwait(NoteModeWait {
                request_id,
                generation,
                intent,
                from_tick: tick,
            }),
        }
    }
}
