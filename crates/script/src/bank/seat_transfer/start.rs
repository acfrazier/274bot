//! Start of a bank transfer: each operation checks the bank and either answers
//! at once or queues its first interface action.

use super::deposit::{DepositFlags, DepositLoop, DepositMatcher};
use super::support::{
    bank_open, bank_ready, close_timeout, find_bank_row, landing_id, pack_capacity, row_name,
    unavailable, wait_timeout, withdraw_amount_action,
};
use super::{Phase, ReadyWait, SendAfter, SnapshotWait, Transfer, TransferValue};
use crate::bank::ops::{self, CloseBaseline, DepositRequest, LoadClick, NoteIntent, WithdrawGoal};
use crate::bank::request::{
    BankSeatArgs, BankSeatOperation, WithdrawLoadSelector, BANK_NEAREST_HOOK_DEPOSIT,
    BANK_NEAREST_HOOK_LOG, DEPOSIT_MATCH_HOOK_LOG, DEPOSIT_MATCH_HOOK_MATCH, HOOK_LOG,
};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError};
use api::snapshot::{ItemView, SnapshotView};
use std::sync::Arc;

type StartResult = Result<Option<TransferValue>, ActionError>;

fn settled(value: bool) -> StartResult {
    Ok(Some(TransferValue::Bool(value)))
}

impl Transfer {
    pub(super) fn prepare_start(&mut self, cx: &mut ActionContext<'_>) -> StartResult {
        let snapshot = cx.snapshot();
        let generation = snapshot
            .bank_session()
            .map_or(0, |session| session.value.generation);
        let operation = self.args.request.operation;
        match operation {
            BankSeatOperation::DepositLabel => self.start_deposit_label(snapshot, generation),
            BankSeatOperation::WithdrawLabel => self.start_withdraw_label(snapshot, generation),
            BankSeatOperation::WithdrawDelta => self.start_withdraw_delta(snapshot, generation),
            BankSeatOperation::WithdrawLoad => self.start_withdraw_load(snapshot, generation),
            BankSeatOperation::DepositAll
            | BankSeatOperation::DepositKeep
            | BankSeatOperation::DepositMatch
            | BankSeatOperation::BankNearest => self.start_deposit(operation),
            BankSeatOperation::SetNoteMode => self.start_note_mode(snapshot),
            BankSeatOperation::Close => self.start_close(snapshot),
            BankSeatOperation::WaitReady => self.start_wait_ready(cx),
            BankSeatOperation::WaitSnapshotAfter => self.start_wait_snapshot_after(cx),
            _ => Err(unavailable("unsupported bank transfer operation")),
        }
    }

    fn start_deposit_label(&mut self, snapshot: SnapshotView<'_>, generation: u64) -> StartResult {
        if !bank_ready(snapshot) {
            return settled(false);
        }
        let request = &self.args.request;
        let (Some(name), Some(operation), Some(side)) = (
            request.item_name.as_deref(),
            request.menu_op.as_deref(),
            snapshot.bank_side().map(|side| side.value),
        ) else {
            return settled(false);
        };
        let click = side
            .iter()
            .find(|row| ops::row_named(*row, name))
            .and_then(|row| ops::deposit_click(row, DepositRequest::Label(operation)));
        let Some(click) = click else {
            return settled(false);
        };
        self.phase = Phase::Emit {
            request: ops::deposit_req(click, generation),
            after: SendAfter::DepositLabel,
        };
        Ok(None)
    }

    fn start_withdraw_label(&mut self, snapshot: SnapshotView<'_>, generation: u64) -> StartResult {
        if !bank_ready(snapshot) {
            return settled(false);
        }
        let rows = snapshot
            .bank_rows()
            .map_or(&[][..], |observed| observed.value);
        let Some((name, action)) = withdraw_label_target(&self.args.request, rows) else {
            return settled(false);
        };
        self.phase = Phase::Emit {
            request: InteractReq::Withdraw { name, action },
            after: SendAfter::WithdrawLabel { generation },
        };
        Ok(None)
    }

    fn start_withdraw_delta(&mut self, snapshot: SnapshotView<'_>, generation: u64) -> StartResult {
        if !bank_ready(snapshot)
            || snapshot
                .count_dialog_open()
                .is_some_and(|dialog| dialog.value)
        {
            return settled(false);
        }
        let Some(quantity) = self
            .args
            .request
            .quantity
            .and_then(|quantity| i32::try_from(quantity).ok())
        else {
            return settled(false);
        };
        if quantity <= 0 {
            return settled(true);
        }
        let Some((request, goal)) = self.delta_click(snapshot, quantity, generation) else {
            return settled(false);
        };
        self.phase = Phase::Emit {
            request,
            after: SendAfter::Delta {
                baseline: goal.baseline,
                goal,
            },
        };
        Ok(None)
    }

    /// The withdraw click and its goal for a delta transfer, or `None` when the
    /// named bank row cannot be withdrawn from now.
    fn delta_click(
        &self,
        snapshot: SnapshotView<'_>,
        quantity: i32,
        generation: u64,
    ) -> Option<(InteractReq, WithdrawGoal)> {
        let request = &self.args.request;
        let rows = snapshot
            .bank_rows()
            .map_or(&[][..], |observed| observed.value);
        let row = find_bank_row(rows, request.item_id, request.item_name.as_deref())?;
        if request.item_id.is_some() && !row_name(row).is_some_and(|name| !name.is_empty()) {
            return None;
        }
        let available = row.count.max(0);
        if available == 0 {
            return None;
        }
        let lands_as_id = request
            .lands_as_id
            .unwrap_or_else(|| landing_id(row, self.args.note_intent));
        let pack = snapshot
            .inventory()
            .map_or(&[][..], |observed| observed.value);
        let goal = WithdrawGoal::available_limited(ops::WithdrawSpec {
            bank_item_id: row.def.id,
            name: Arc::from(row_name(row).unwrap_or_default()),
            lands_as_id,
            count: quantity,
            available,
            baseline: ops::count_id(pack, lands_as_id),
            generation,
        });
        let click = ops::withdraw_click(row, ops::withdraw_remaining(&goal, goal.baseline), &goal)?;
        Some((click, goal))
    }

    fn start_withdraw_load(&mut self, snapshot: SnapshotView<'_>, generation: u64) -> StartResult {
        if !bank_ready(snapshot) {
            return settled(false);
        }
        let rows = snapshot
            .bank_rows()
            .map_or(&[][..], |observed| observed.value);
        let Some(row) = find_load_row(rows, self.args.request.withdraw_load_selector.as_ref())
        else {
            return settled(false);
        };
        let inv = snapshot
            .inventory()
            .map_or(&[][..], |observed| observed.value);
        let size = pack_capacity(snapshot);
        if size <= 0 {
            return settled(false);
        }
        let used = ops::occupied(inv);
        if used >= size {
            return settled(true);
        }
        let free = size - used;
        let lands_as_id = landing_id(row, self.args.note_intent);
        let goal = WithdrawGoal::available_limited(ops::WithdrawSpec {
            bank_item_id: row.def.id,
            name: Arc::from(row.def.name.as_deref().unwrap_or_default()),
            lands_as_id,
            count: free,
            available: row.count,
            baseline: ops::count_id(inv, lands_as_id),
            generation,
        });
        let planned = match ops::load_click(row, free, &goal) {
            Some(LoadClick::All(click)) => Some(Phase::Emit {
                request: click,
                after: SendAfter::LoadAll {
                    item_id: row.def.id,
                    used_before: used,
                    generation,
                },
            }),
            Some(LoadClick::Fill(click))
                if !snapshot
                    .count_dialog_open()
                    .is_some_and(|dialog| dialog.value) =>
            {
                Some(Phase::Emit {
                    request: click,
                    after: SendAfter::LoadFill { goal },
                })
            }
            _ => None,
        };
        let Some(phase) = planned else {
            return settled(false);
        };
        self.phase = phase;
        Ok(None)
    }

    fn start_deposit(&mut self, operation: BankSeatOperation) -> StartResult {
        let (matcher, hook_name, with_id, common_junk, log_present) = match operation {
            BankSeatOperation::DepositAll => (
                DepositMatcher::All,
                self.args.matcher_hook,
                false,
                false,
                false,
            ),
            BankSeatOperation::DepositKeep => (
                DepositMatcher::Keep {
                    names: std::mem::take(&mut self.args.request.keep_names),
                    ids: Vec::new(),
                },
                self.args.matcher_hook,
                false,
                false,
                false,
            ),
            BankSeatOperation::DepositMatch => {
                if self.args.request.hooks_present & DEPOSIT_MATCH_HOOK_MATCH == 0 {
                    return Err(unavailable("requires a function"));
                }
                (
                    DepositMatcher::Callback {
                        enabled: true,
                        verdicts: Vec::new(),
                    },
                    self.args.matcher_hook,
                    self.args.matcher_with_id,
                    self.args.common_junk,
                    self.args.request.hooks_present & DEPOSIT_MATCH_HOOK_LOG != 0,
                )
            }
            BankSeatOperation::BankNearest => (
                DepositMatcher::Callback {
                    enabled: self.args.request.hooks_present & BANK_NEAREST_HOOK_DEPOSIT != 0,
                    verdicts: Vec::new(),
                },
                self.args.matcher_hook,
                self.args.matcher_with_id,
                self.args.common_junk,
                self.args.request.hooks_present & BANK_NEAREST_HOOK_LOG != 0,
            ),
            _ => unreachable!(),
        };
        self.phase = Phase::Deposit(DepositLoop::new(
            matcher,
            hook_name,
            DepositFlags {
                with_id,
                common_junk,
                log_present,
            },
            self.args.common_casket_id,
        ));
        Ok(None)
    }

    fn start_note_mode(&mut self, snapshot: SnapshotView<'_>) -> StartResult {
        let Some(session) = snapshot.bank_session().filter(|session| session.value.open) else {
            return Ok(Some(TransferValue::Void));
        };
        let generation = session.value.generation;
        let intent = if self.args.request.note_mode {
            NoteIntent::Noted
        } else {
            NoteIntent::Item
        };
        if self.args.note_intent == intent {
            return Ok(Some(TransferValue::NoteMode { generation, intent }));
        }
        self.phase = Phase::Emit {
            request: ops::note_req(intent),
            after: SendAfter::NoteMode { generation, intent },
        };
        Ok(None)
    }

    fn start_close(&mut self, snapshot: SnapshotView<'_>) -> StartResult {
        let Some(session) = snapshot.bank_session().filter(|session| session.value.open) else {
            return settled(true);
        };
        self.phase = Phase::Emit {
            request: InteractReq::Close,
            after: SendAfter::Close {
                baseline: CloseBaseline {
                    generation: session.value.generation,
                    side: session.value.side,
                },
                timeout: self.args.request.timeout_ms.map(close_timeout),
            },
        };
        Ok(None)
    }

    fn start_wait_ready(&mut self, cx: &ActionContext<'_>) -> StartResult {
        let snapshot = cx.snapshot();
        if !bank_open(snapshot) {
            return settled(false);
        }
        if bank_ready(snapshot) {
            return settled(true);
        }
        self.phase = Phase::WaitReady(ReadyWait {
            deadline: cx
                .active_now()
                .saturating_add(wait_timeout(self.args.request.timeout_ms)),
            log_present: self.args.request.hooks_present & HOOK_LOG != 0,
            log_called: false,
        });
        Ok(None)
    }

    fn start_wait_snapshot_after(&mut self, cx: &ActionContext<'_>) -> StartResult {
        let Some(baseline) = self
            .args
            .request
            .baseline_generation
            .filter(|baseline| baseline.is_finite() && *baseline >= 0.0)
        else {
            return settled(false);
        };
        let snapshot = cx.snapshot();
        if !bank_open(snapshot) {
            return settled(false);
        }
        if snapshot.bank().is_some()
            && snapshot
                .bank_snapshot_generation()
                .is_some_and(|generation| (generation as f64) > baseline)
        {
            return settled(true);
        }
        self.phase = Phase::WaitSnapshotAfter(SnapshotWait {
            baseline,
            deadline: cx
                .active_now()
                .saturating_add(wait_timeout(self.args.request.timeout_ms)),
        });
        Ok(None)
    }
}

/// The item name and menu action a withdraw-label request names, or `None`
/// when the request does not match a bank row.
fn withdraw_label_target(request: &BankSeatArgs, rows: &[ItemView]) -> Option<(String, String)> {
    if let Some(id) = request.item_id {
        let row = rows.iter().find(|row| row.def.id == id)?;
        let name = row.def.name.as_deref().filter(|name| !name.is_empty())?;
        let op = request.menu_op.as_deref()?;
        let action = if matches!(op.to_lowercase().as_str(), "withdraw-all" | "all") {
            "Withdraw All".to_owned()
        } else {
            op.replace('-', " ")
        };
        Some((name.to_owned(), action))
    } else {
        let name = request.item_name.as_deref()?;
        let action = match request.menu_op.as_deref() {
            Some(label) if label.to_lowercase() == "all" => "Withdraw All".to_owned(),
            Some(label) => label.to_owned(),
            None => withdraw_amount_action(rows, name, request.quantity),
        };
        Some((name.to_owned(), action))
    }
}

fn load_selector_matches(row: &ItemView, selector: &WithdrawLoadSelector) -> bool {
    match selector {
        WithdrawLoadSelector::Id(id) => row.def.id == *id,
        WithdrawLoadSelector::Name(name) => ops::row_named(row, name),
    }
}

/// The first stocked bank row the load selector names.
fn find_load_row<'a>(
    rows: &'a [ItemView],
    selector: Option<&WithdrawLoadSelector>,
) -> Option<&'a ItemView> {
    let selector = selector?;
    rows.iter()
        .find(|row| row.count > 0 && load_selector_matches(row, selector))
}
