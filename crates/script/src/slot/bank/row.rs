//! The bank row's task, job and wait types and their small helpers.

use super::*;
use crate::bank::ops::NoteIntent;
use crate::bank::request::{BankPackRow, BankSeatArgs, BankSeatOperation};
use crate::bank::seat_open::{Opening, OpeningArgs};
use crate::bank::seat_sort::Sort;
use crate::bank::seat_transfer::{Transfer, TransferHooks};
use crate::local_state::SlotState;
use crate::native::request::NativeKind;
use crate::native::{ActionError, ActionHandle};
use crate::native_bank::SelectedBank;
use crate::quester::prereq::reach::PrereqOpening;
use crate::quester::prereq::walk::PrereqWalk;
use api::named_banks::{BankPreferences, NamedBankFacts};
use api::quest_progress::EvidenceStamp;
use api::snapshot::WorldTile;
use serde_json::Value;
use std::sync::Mutex;
use std::time::Duration;

pub(super) struct BankRow {
    pub(super) id: RequestId,
    pub(super) runtime_generation: u64,
    pub(super) selection_generation: Option<u64>,
    pub(super) selected_bank: Option<SelectedBank>,
    pub(super) family: &'static str,
    pub(super) job: Job,
    pub(super) trip: Option<Trip>,
    /// Native transaction behind purgePackAtBank or withdrawCoins.
    pub(super) task: Option<Task>,
    pub(super) hooks: Arc<Mutex<TransferHooks>>,
    pub(super) prompt_posted: bool,
}

/// A multi-step native bank transaction run by this row's jobs.
pub(super) enum Task {
    Purge(Purge),
    Coins(Coins),
}

/// `purgePackAtBank` (`Banking.ts:62-111`): open, deposit every unkept row,
/// close, then verify the remaining pack.
pub(super) struct Purge {
    pub(super) keep: Vec<String>,
    pub(super) log: bool,
    pub(super) stage: PurgeStage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PurgeStage {
    Opening,
    Depositing,
    Closing,
}

/// `withdrawCoins` (`Banking.ts:354-390`): the held target the fresh pack
/// count must reach after the withdrawal.
pub(super) struct Coins {
    pub(super) coin: String,
    pub(super) target: i64,
}

/// `Bank.backpackReady` (`Bank.ts:124-146`) counted in observed ticks.
pub(super) struct BackpackWait {
    pub(super) expected: Option<Vec<BankPackRow>>,
    pub(super) log: bool,
    pub(super) matching: bool,
    pub(super) started_tick: Option<u64>,
}

pub(super) struct Trip {
    pub(super) return_to: Option<WorldTile>,
    pub(super) deposit_all: bool,
    pub(super) common_junk: bool,
    pub(super) hooks_present: u32,
}

pub(super) enum Job {
    Start(BankSeatArgs),
    StartOpening(OpeningArgs),
    Opening {
        handle: ActionHandle<Opening>,
        args: OpeningArgs,
    },
    PrereqOpening(PrereqOpening),
    Transfer(ActionHandle<Transfer>),
    ResumeOpening {
        kind: NativeKind,
        handle: ActionHandle<Opening>,
        args: OpeningArgs,
    },
    ResumePrereqOpening {
        kind: NativeKind,
        action: PrereqOpening,
    },
    ResumeTransfer {
        kind: NativeKind,
        handle: ActionHandle<Transfer>,
    },
    /// Observation-only waits do not contend with a running transfer.
    Wait(Transfer),
    AfterDeposit {
        asked: bool,
    },
    Settle {
        due: u64,
    },
    Return {
        deadline: Option<Duration>,
    },
    ReturnWalk {
        walk: PrereqWalk,
        deadline: Duration,
    },
    /// `bankPace`: the evidence accepted at the first poll; settles on the
    /// next observed game tick of that run. A kept reconnect holds the pause
    /// and re-accepts it on the new session's first observed tick.
    Pace {
        accepted: Option<EvidenceStamp>,
    },
    /// `Bank.backpackReady`: observation-only, no action is owned.
    Backpack(BackpackWait),
    /// `sortBank`.
    Sort(ActionHandle<Sort>),
    /// A sort held across a kept reconnect; it resumes at its cursor and
    /// reports its retained progress through the closed-bank path.
    ResumeSort {
        kind: NativeKind,
        handle: ActionHandle<Sort>,
    },
    /// Post one synchronous `log` notification, then continue with `then`.
    Log {
        message: String,
        asked: bool,
        then: Box<Job>,
    },
    /// A settled result that waits only for a preceding log.
    Settled(Value),
    Finished,
}

pub(super) fn is_opening(operation: BankSeatOperation) -> bool {
    matches!(
        operation,
        BankSeatOperation::OpenBooth
            | BankSeatOperation::OpenNearest
            | BankSeatOperation::OpenNearestWorld
            | BankSeatOperation::OpenObject
            | BankSeatOperation::OpenNpc
            | BankSeatOperation::OpenAccess
            | BankSeatOperation::Open
            | BankSeatOperation::Select
    )
}

pub(super) fn family(operation: BankSeatOperation) -> &'static str {
    match operation {
        BankSeatOperation::OpenBooth
        | BankSeatOperation::OpenNearest
        | BankSeatOperation::OpenNearestWorld => "bank_open",
        BankSeatOperation::OpenObject => "bank_access",
        BankSeatOperation::OpenNpc => "bank_npc_access",
        BankSeatOperation::OpenAccess => "bank_open_access",
        BankSeatOperation::Open => "banking_open",
        BankSeatOperation::Select => "bank_select",
        BankSeatOperation::DepositAll
        | BankSeatOperation::DepositKeep
        | BankSeatOperation::DepositMatch => "bank_deposit",
        BankSeatOperation::BankNearest => "bank_nearest",
        _ => task_family(operation),
    }
}

/// The family of the withdraw, note, close, wait and task operations.
fn task_family(operation: BankSeatOperation) -> &'static str {
    match operation {
        BankSeatOperation::WithdrawLoad => "bank_withdraw_load",
        BankSeatOperation::SetNoteMode => "bank_note_mode",
        BankSeatOperation::Close => "bank_close",
        BankSeatOperation::WaitReady | BankSeatOperation::WaitSnapshotAfter => "bank_wait",
        BankSeatOperation::PurgePack
        | BankSeatOperation::WithdrawCoins
        | BankSeatOperation::Pace
        | BankSeatOperation::BackpackReady
        | BankSeatOperation::Sort => "bank_task",
        _ => "bank_op",
    }
}

/// Borrowed host state and selected facts passed into [`BankRow::poll`].
pub(super) struct BankPollEnv<'a> {
    pub(super) slot_state: Option<&'a SlotState>,
    pub(super) facts: &'a Arc<NamedBankFacts>,
    pub(super) preferences: BankPreferences,
    pub(super) note: &'a mut Option<(u64, NoteIntent)>,
    pub(super) common_casket_id: Option<i32>,
}

/// Control-flow decision for one step of [`BankRow::poll`].
pub(super) enum PollStep {
    Continue,
    Pending,
    Ready(Result<Value, ActionError>),
}

pub(super) fn is_transient_resume(error: &ActionError) -> bool {
    matches!(
        error,
        ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted
    )
}

/// Post `message` to the task's `log` callback before `then`, when one was
/// supplied.
pub(super) fn log_then(log: bool, message: String, then: Job) -> Job {
    if log {
        Job::Log {
            message,
            asked: false,
            then: Box::new(then),
        }
    } else {
        then
    }
}

impl Job {
    /// A resumable bank request across a kept reconnect (contract v5 R5-7,
    /// R5-8.5): request state is held, session-bound primitives are re-keyed
    /// or revalidated on the new session.
    pub(super) fn held_across_kept_reconnect(self, kind: NativeKind) -> Job {
        match self {
            Job::Opening { handle, args } | Job::ResumeOpening { handle, args, .. } => {
                Job::ResumeOpening { kind, handle, args }
            }
            Job::PrereqOpening(action) | Job::ResumePrereqOpening { action, .. } => {
                Job::ResumePrereqOpening { kind, action }
            }
            Job::Transfer(handle) | Job::ResumeTransfer { handle, .. } => {
                Job::ResumeTransfer { kind, handle }
            }
            Job::ReturnWalk { walk, deadline } => {
                // The old logical walk belongs to the dropped session. Retain
                // the trip's return cursor and deadline, then revalidate a
                // fresh follow.
                drop(walk);
                Job::Return {
                    deadline: Some(deadline),
                }
            }
            // A sort keeps its progress: the resumed machine sees the dropped
            // bank session and settles as a closed-bank round with the moves
            // it already sent.
            Job::Sort(handle) | Job::ResumeSort { handle, .. } => Job::ResumeSort { kind, handle },
            job => job,
        }
    }
}
