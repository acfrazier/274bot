//! Withdraw progress: the delta and fill-the-pack transfers send one withdraw
//! click at a time and wait for the bank and pack to show it landed.

use super::support::{pack_capacity, transfer_expired};
use super::{
    DeltaWait, LoadAllWait, LoadFillWait, Phase, SendAfter, Transfer, TransferValue, Turn,
};
use crate::bank::ops::{self, Progress, WithdrawGoal};
use crate::native::{ActionContext, ActionError};
use api::snapshot::SnapshotView;
use std::task::Poll;

impl Transfer {
    pub(super) fn step_withdraw(&mut self, cx: &mut ActionContext<'_>, phase: Phase) -> Turn {
        match phase {
            Phase::DeltaNext { goal, sent_tick } => self.step_delta_next(cx, goal, sent_tick),
            Phase::DeltaAwait(wait) => self.step_delta_await(cx, wait),
            Phase::LoadAllAwait(wait) => self.step_load_all_await(cx, wait),
            Phase::LoadFillNext { goal, sent_tick } => {
                self.step_load_fill_next(cx, goal, sent_tick)
            }
            Phase::LoadFillAwait(wait) => self.step_load_fill_await(cx, wait),
            _ => unreachable!("not a withdraw phase"),
        }
    }

    fn step_delta_next(
        &mut self,
        cx: &mut ActionContext<'_>,
        goal: WithdrawGoal,
        sent_tick: u64,
    ) -> Turn {
        if let Some(settled) = withdraw_outcome(self.current_withdraw_progress(cx, &goal)) {
            return Turn::Ready(Ok(TransferValue::Bool(settled)));
        }
        let prepared = self.prepare_delta_next(cx, goal.clone(), sent_tick);
        self.after_prepare(prepared, Phase::DeltaNext { goal, sent_tick })
    }

    fn step_load_fill_next(
        &mut self,
        cx: &mut ActionContext<'_>,
        goal: WithdrawGoal,
        sent_tick: u64,
    ) -> Turn {
        if let Some(settled) = withdraw_outcome(self.current_withdraw_progress(cx, &goal)) {
            return Turn::Ready(Ok(TransferValue::Bool(settled)));
        }
        let prepared = self.prepare_load_fill_next(cx, goal.clone(), sent_tick);
        self.after_prepare(prepared, Phase::LoadFillNext { goal, sent_tick })
    }

    fn step_delta_await(&mut self, cx: &mut ActionContext<'_>, wait: DeltaWait) -> Turn {
        let Some(receipt) = cx.interaction_receipt(wait.request_id) else {
            self.phase = Phase::DeltaAwait(wait);
            return Turn::Pending;
        };
        if !receipt.accepted {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        let snapshot = cx.snapshot();
        let same_session = self.same_bank_session(cx, wait.goal.generation);
        let pack = snapshot
            .inventory()
            .map_or(&[][..], |observed| observed.value);
        let held = ops::count_id(pack, wait.goal.lands_as_id);
        let full = ops::pack_full(pack, pack_capacity(snapshot));
        if let Some(settled) = withdraw_outcome(ops::withdraw_progress(
            &wait.goal,
            held,
            ops::WithdrawFlags {
                pack_full: full,
                same_session,
            },
        )) {
            return Turn::Ready(Ok(TransferValue::Bool(settled)));
        }
        if held > wait.baseline {
            self.phase = Phase::DeltaNext {
                goal: wait.goal,
                sent_tick: wait.sent_tick,
            };
            return Turn::Again;
        }
        if transfer_expired(
            wait.sent_tick,
            cx.evidence().tick,
            wait.sent_at,
            cx.active_now(),
        ) {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        self.phase = Phase::DeltaAwait(wait);
        Turn::Pending
    }

    fn step_load_all_await(&mut self, cx: &mut ActionContext<'_>, wait: LoadAllWait) -> Turn {
        let Some(receipt) = cx.interaction_receipt(wait.request_id) else {
            self.phase = Phase::LoadAllAwait(wait);
            return Turn::Pending;
        };
        if !receipt.accepted {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        let snapshot = cx.snapshot();
        let same_session = self.same_bank_session(cx, wait.generation);
        match load_all_outcome(snapshot, &wait, same_session) {
            Progress::Complete => Turn::Ready(Ok(TransferValue::Bool(true))),
            Progress::SessionGone | Progress::PackFull | Progress::OverTarget => {
                Turn::Ready(Ok(TransferValue::Bool(false)))
            }
            Progress::Incomplete => {
                if transfer_expired(
                    wait.started_tick,
                    cx.evidence().tick,
                    wait.started_at,
                    cx.active_now(),
                ) {
                    Turn::Ready(Ok(TransferValue::Bool(false)))
                } else {
                    self.phase = Phase::LoadAllAwait(wait);
                    Turn::Pending
                }
            }
        }
    }

    fn step_load_fill_await(&mut self, cx: &mut ActionContext<'_>, wait: LoadFillWait) -> Turn {
        let Some(receipt) = cx.interaction_receipt(wait.request_id) else {
            self.phase = Phase::LoadFillAwait(wait);
            return Turn::Pending;
        };
        if !receipt.accepted {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        let snapshot = cx.snapshot();
        let same_session = self.same_bank_session(cx, wait.goal.generation);
        let pack = snapshot
            .inventory()
            .map_or(&[][..], |observed| observed.value);
        let full = ops::pack_full(pack, pack_capacity(snapshot));
        let progress = ops::withdraw_progress(
            &wait.goal,
            ops::count_id(pack, wait.goal.lands_as_id),
            ops::WithdrawFlags {
                pack_full: full,
                same_session,
            },
        );
        if let Some(settled) = withdraw_outcome(progress) {
            return Turn::Ready(Ok(TransferValue::Bool(settled)));
        }
        if snapshot
            .count_dialog_open()
            .is_some_and(|dialog| dialog.value)
        {
            return Turn::Ready(Ok(TransferValue::Bool(false)));
        }
        self.phase = Phase::LoadFillNext {
            goal: wait.goal,
            sent_tick: wait.sent_tick,
        };
        Turn::Again
    }

    /// Routes one prepared withdraw click: a sent click waits, a refused one
    /// settles the transfer as not done.
    fn after_prepare(&mut self, prepared: Poll<Result<bool, ActionError>>, waiting: Phase) -> Turn {
        match prepared {
            Poll::Pending => {
                self.phase = waiting;
                Turn::Pending
            }
            Poll::Ready(Err(error)) => Turn::Ready(Err(error)),
            Poll::Ready(Ok(true)) => Turn::Again,
            Poll::Ready(Ok(false)) => Turn::Ready(Ok(TransferValue::Bool(false))),
        }
    }

    fn current_withdraw_progress(&self, cx: &ActionContext<'_>, goal: &WithdrawGoal) -> Progress {
        let snapshot = cx.snapshot();
        let pack = snapshot
            .inventory()
            .map_or(&[][..], |observed| observed.value);
        ops::withdraw_progress(
            goal,
            ops::count_id(pack, goal.lands_as_id),
            ops::WithdrawFlags {
                pack_full: ops::pack_full(pack, pack_capacity(snapshot)),
                same_session: self.same_bank_session(cx, goal.generation),
            },
        )
    }

    fn prepare_delta_next(
        &mut self,
        cx: &mut ActionContext<'_>,
        goal: WithdrawGoal,
        sent_tick: u64,
    ) -> Poll<Result<bool, ActionError>> {
        let snapshot = cx.snapshot();
        if !self.same_bank_session(cx, goal.generation) {
            return Poll::Ready(Ok(false));
        }
        if cx.evidence().tick == sent_tick {
            return Poll::Pending;
        }
        if snapshot
            .count_dialog_open()
            .is_some_and(|dialog| dialog.value)
        {
            return Poll::Ready(Ok(false));
        }
        let rows = snapshot
            .bank_rows()
            .map_or(&[][..], |observed| observed.value);
        let held = snapshot
            .inventory()
            .map_or(&[][..], |observed| observed.value);
        let Some(row) = rows
            .iter()
            .find(|row| row.def.id == goal.bank_item_id && row.count > 0)
        else {
            return Poll::Ready(Ok(false));
        };
        let held_count = ops::count_id(held, goal.lands_as_id);
        let Some(request) =
            ops::withdraw_click(row, ops::withdraw_remaining(&goal, held_count), &goal)
        else {
            return Poll::Ready(Ok(false));
        };
        self.phase = Phase::Emit {
            request,
            after: SendAfter::Delta {
                goal,
                baseline: held_count,
            },
        };
        Poll::Ready(Ok(true))
    }

    fn prepare_load_fill_next(
        &mut self,
        cx: &mut ActionContext<'_>,
        goal: WithdrawGoal,
        sent_tick: u64,
    ) -> Poll<Result<bool, ActionError>> {
        let snapshot = cx.snapshot();
        if !self.same_bank_session(cx, goal.generation) {
            return Poll::Ready(Ok(false));
        }
        if cx.evidence().tick == sent_tick {
            return Poll::Pending;
        }
        if snapshot
            .count_dialog_open()
            .is_some_and(|dialog| dialog.value)
        {
            return Poll::Ready(Ok(false));
        }
        let rows = snapshot
            .bank_rows()
            .map_or(&[][..], |observed| observed.value);
        let pack = snapshot
            .inventory()
            .map_or(&[][..], |observed| observed.value);
        let Some(row) = rows
            .iter()
            .find(|row| row.def.id == goal.bank_item_id && row.count > 0)
        else {
            return Poll::Ready(Ok(false));
        };
        let free = pack_capacity(snapshot).saturating_sub(ops::occupied(pack));
        let Some(request) = ops::withdraw_click(
            row,
            ops::withdraw_remaining(&goal, ops::count_id(pack, goal.lands_as_id)),
            &goal,
        )
        .filter(|_| free > 0) else {
            return Poll::Ready(Ok(false));
        };
        self.phase = Phase::Emit {
            request,
            after: SendAfter::LoadFill { goal },
        };
        Poll::Ready(Ok(true))
    }
}

/// The settled outcome of a withdraw goal, or `None` while it is incomplete.
fn withdraw_outcome(progress: Progress) -> Option<bool> {
    match progress {
        Progress::Complete | Progress::PackFull => Some(true),
        Progress::SessionGone | Progress::OverTarget => Some(false),
        Progress::Incomplete => None,
    }
}

fn load_all_outcome(
    snapshot: SnapshotView<'_>,
    wait: &LoadAllWait,
    same_session: bool,
) -> Progress {
    match (snapshot.inventory(), snapshot.bank_rows()) {
        (Some(inv), Some(bank)) if same_session => ops::load_all_progress(
            wait.used_before,
            ops::occupied(inv.value),
            ops::count_id(bank.value, wait.item_id),
            ops::WithdrawFlags {
                pack_full: ops::pack_full(inv.value, pack_capacity(snapshot)),
                same_session: true,
            },
        ),
        _ if !same_session => Progress::SessionGone,
        _ => Progress::Incomplete,
    }
}
