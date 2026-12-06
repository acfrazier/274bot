//! The withdraw verbs: exact-at-least, tier, and the exact withdrawal batch.

use super::{BankMachine, Phase, PhaseStep};
use crate::bank::ops::{self, BankRow, NoteIntent, Progress, WithdrawGoal};
use crate::native::{ActionContext, ActionError};
use crate::native_bank::request::{BankAction, BankItem};
use api::selected::Truth;
use api::snapshot::ItemView;
use std::sync::Arc;
use std::task::Poll;

/// The held count, pack fullness and bank stock of one id this frame.
struct HeldView {
    held: i32,
    full: bool,
    available: i32,
}

impl HeldView {
    /// `None` until the inventory has posted.
    fn read(cx: &ActionContext<'_>, id: i32) -> Option<Self> {
        let snapshot = cx.snapshot();
        let inventory = snapshot.inventory()?.value;
        let size = snapshot
            .inventory_capacity()
            .map_or(0, |capacity| i32::from(capacity.value));
        Some(Self {
            held: ops::count_id(inventory, id),
            full: ops::pack_full(inventory, size),
            available: snapshot
                .bank()
                .map_or(0, |bank| ops::count_id(bank.value, id)),
        })
    }
}

/// What one withdraw click attempt did.
enum Clicked {
    /// The click (or the Item-mode step before it) was sent.
    Sent,
    /// The bank item table is gone.
    Closed,
    /// No bank row of the item has stock.
    NoStock,
    /// The row has no compatible withdraw op.
    NoOp,
}

/// Why a withdraw click the bank could not serve was refused.
#[derive(Clone, Copy)]
enum Refusal {
    NoStock,
    NoOp,
}

/// Whether a bank row of `id` holds stock.
fn bank_stocks<R: BankRow>(bank: &[R], id: i32) -> bool {
    bank.iter().any(|row| row.id() == id && row.count() > 0)
}

/// The first permitted tier the bank holds in stock: its id and name.
fn stocked_tier(bank: &[ItemView], items: &[BankItem]) -> Option<(i32, Arc<str>)> {
    items
        .iter()
        .find(|item| bank_stocks(bank, item.id))
        .map(|item| (item.id, Arc::clone(&item.name)))
}

/// Settles one withdraw click. A refused click that the bank cannot serve
/// (no stock, no operation) is returned for the verb to judge; every other
/// outcome ends the step, with `closed_reason` for a lost session.
fn settle_click(
    machine: &mut BankMachine,
    cx: &mut ActionContext<'_>,
    goal: &WithdrawGoal,
    held: i32,
    closed_reason: &'static str,
) -> Result<Refusal, PhaseStep> {
    match machine.click_withdraw(cx, goal, held) {
        Poll::Pending => Err(PhaseStep::Pending),
        Poll::Ready(Err(error)) => Err(PhaseStep::Ready(Err(error))),
        Poll::Ready(Ok(Clicked::Sent)) => Err(PhaseStep::Pending),
        Poll::Ready(Ok(Clicked::Closed)) => Err(machine.session_lost(cx, closed_reason)),
        Poll::Ready(Ok(Clicked::NoStock)) => Ok(Refusal::NoStock),
        Poll::Ready(Ok(Clicked::NoOp)) => Ok(Refusal::NoOp),
    }
}

impl BankMachine {
    pub(super) fn poll_act(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        match &self.request.action {
            BankAction::Scan | BankAction::OpenStand { .. } => {
                PhaseStep::Ready(Ok(self.receipt(true)))
            }
            BankAction::Withdraw { item, qty } => {
                let (item_id, item_name, qty) = (item.id, Arc::clone(&item.name), *qty);
                self.poll_act_withdraw(cx, item_id, item_name, qty)
            }
            BankAction::WithdrawAny { items, qty } => {
                let (items, qty) = (Arc::clone(items), *qty);
                self.poll_act_withdraw_any(cx, &items, qty)
            }
            BankAction::WithdrawTo { withdrawals } => {
                let next = withdrawals
                    .get(usize::from(self.withdraw_index))
                    .map(|w| (w.id, Arc::clone(&w.name), w.target));
                self.poll_act_withdraw_to(cx, next)
            }
            BankAction::Deposit { .. }
            | BankAction::DepositAll { .. }
            | BankAction::DepositProducts { .. }
            | BankAction::DepositCapacity { .. } => self.poll_act_deposit(cx),
            BankAction::Close => unreachable!("close is handled before opening"),
        }
    }

    fn poll_act_withdraw(
        &mut self,
        cx: &mut ActionContext<'_>,
        item_id: i32,
        item_name: Arc<str>,
        qty: i32,
    ) -> PhaseStep {
        let Some(view) = HeldView::read(cx, item_id) else {
            return PhaseStep::Pending;
        };
        let goal = WithdrawGoal::exact_at_least(ops::WithdrawSpec {
            bank_item_id: item_id,
            name: item_name,
            lands_as_id: item_id,
            count: qty,
            available: view.available,
            baseline: view.held,
            generation: self.session,
        });
        match ops::withdraw_progress(
            &goal,
            view.held,
            ops::WithdrawFlags {
                pack_full: view.full,
                same_session: self.same_session(cx),
            },
        ) {
            Progress::Complete => return PhaseStep::Ready(Ok(self.receipt(true))),
            Progress::SessionGone => {
                return self.session_lost(cx, "bank closed during withdraw");
            }
            Progress::Incomplete | Progress::PackFull | Progress::OverTarget => {}
        }
        let refusal = match settle_click(self, cx, &goal, view.held, "bank closed during withdraw")
        {
            Ok(refusal) => refusal,
            Err(step) => return step,
        };
        // `partial_ok` takes the incomplete receipt; an unmet exact target is
        // never reported complete.
        if self.request.partial_ok {
            return PhaseStep::Ready(Ok(self.receipt(false)));
        }
        let reason = match refusal {
            Refusal::NoStock => "bank lacks requested item",
            Refusal::NoOp => "bank item has no compatible withdraw action",
        };
        PhaseStep::Ready(Err(ActionError::Failed(Arc::from(reason))))
    }

    fn poll_act_withdraw_any(
        &mut self,
        cx: &mut ActionContext<'_>,
        items: &[BankItem],
        qty: i32,
    ) -> PhaseStep {
        let snapshot = cx.snapshot();
        // A legal tier already carried — worn or held — is the loadout
        // satisfied; never withdraw a second one (design-bank-snapshot §6 bug 15).
        let stock = snapshot.stock();
        if stock.pack.is_none() {
            return PhaseStep::Pending;
        }
        if items.iter().any(|item| {
            stock.holds(item.id, qty) == Truth::True || stock.has(item.id, qty) == Truth::True
        }) {
            return PhaseStep::Ready(Ok(self.receipt(true)));
        }
        let Some(bank) = snapshot.bank() else {
            return self.session_lost(cx, "bank closed during tier withdraw");
        };
        let Some((item_id, item_name)) = stocked_tier(bank.value, items) else {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank lacks every permitted loadout tier",
            ))));
        };
        self.withdraw_tier(cx, item_id, item_name, qty)
    }

    /// Withdraws the stocked tier's `qty`, judging a refused click as unavailable.
    fn withdraw_tier(
        &mut self,
        cx: &mut ActionContext<'_>,
        item_id: i32,
        item_name: Arc<str>,
        qty: i32,
    ) -> PhaseStep {
        let Some(view) = HeldView::read(cx, item_id) else {
            return PhaseStep::Pending;
        };
        let goal = WithdrawGoal::exact_at_least(ops::WithdrawSpec {
            bank_item_id: item_id,
            name: item_name,
            lands_as_id: item_id,
            count: qty,
            available: view.available,
            baseline: view.held,
            generation: self.session,
        });
        if ops::withdraw_progress(
            &goal,
            view.held,
            ops::WithdrawFlags {
                pack_full: view.full,
                same_session: self.same_session(cx),
            },
        ) == Progress::SessionGone
        {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank closed during tier withdraw",
            ))));
        }
        match settle_click(
            self,
            cx,
            &goal,
            view.held,
            "bank closed during tier withdraw",
        ) {
            Ok(_) => PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank item has no compatible withdraw action",
            )))),
            Err(step) => step,
        }
    }

    fn poll_act_withdraw_to(
        &mut self,
        cx: &mut ActionContext<'_>,
        next: Option<(i32, Arc<str>, i32)>,
    ) -> PhaseStep {
        let Some((item_id, item_name, target)) = next else {
            return PhaseStep::Ready(Ok(self.receipt(!self.withdraw_short)));
        };
        let Some(view) = HeldView::read(cx, item_id) else {
            return PhaseStep::Pending;
        };
        let goal = WithdrawGoal::exact_equal(ops::WithdrawSpec {
            bank_item_id: item_id,
            name: item_name,
            lands_as_id: item_id,
            count: target,
            available: view.available,
            baseline: view.held,
            generation: self.session,
        });
        match ops::withdraw_progress(
            &goal,
            view.held,
            ops::WithdrawFlags {
                pack_full: view.full,
                same_session: self.same_session(cx),
            },
        ) {
            Progress::Complete => {
                self.withdraw_index = self.withdraw_index.saturating_add(1);
                return PhaseStep::Continue;
            }
            Progress::OverTarget => return PhaseStep::Ready(Ok(self.receipt(false))),
            Progress::SessionGone => {
                return self.session_lost(cx, "bank closed during exact withdraw");
            }
            Progress::Incomplete | Progress::PackFull => {}
        }
        match self.click_withdraw(cx, &goal, view.held) {
            Poll::Pending => PhaseStep::Pending,
            Poll::Ready(Err(error)) => PhaseStep::Ready(Err(error)),
            Poll::Ready(Ok(Clicked::Sent)) => PhaseStep::Pending,
            Poll::Ready(Ok(Clicked::Closed)) => {
                self.session_lost(cx, "bank closed during exact withdraw")
            }
            // A row the bank cannot supply does not stop the batch: the rest
            // is withdrawn on this same open bank and the receipt reports the
            // batch incomplete.
            Poll::Ready(Ok(Clicked::NoStock | Clicked::NoOp)) => {
                self.withdraw_short = true;
                self.withdraw_index = self.withdraw_index.saturating_add(1);
                PhaseStep::Continue
            }
        }
    }

    /// Send the kernel's next click toward `goal`, after selecting Item mode
    /// once in a session not already known to be in Item mode.
    fn click_withdraw(
        &mut self,
        cx: &mut ActionContext<'_>,
        goal: &WithdrawGoal,
        held: i32,
    ) -> Poll<Result<Clicked, ActionError>> {
        let request = {
            let snapshot = cx.snapshot();
            let Some(bank) = snapshot.bank() else {
                return Poll::Ready(Ok(Clicked::Closed));
            };
            let Some(row) = bank
                .value
                .iter()
                .find(|row| row.def.id == goal.bank_item_id && row.count > 0)
            else {
                return Poll::Ready(Ok(Clicked::NoStock));
            };
            let Some(request) = ops::withdraw_click(row, ops::withdraw_remaining(goal, held), goal)
            else {
                return Poll::Ready(Ok(Clicked::NoOp));
            };
            request
        };
        if !self.item_mode_ensured && cx.bank_item_mode(self.session) {
            self.item_mode_ensured = true;
        }
        if !self.item_mode_ensured {
            let request_id = std::task::ready!(crate::native::defer_budget(
                cx.emit(ops::note_req(NoteIntent::Item))
            ))?;
            let evidence = cx.evidence();

            self.phase = Phase::AwaitNoteMode {
                request_id,
                evidence,
            };
            return Poll::Ready(Ok(Clicked::Sent));
        }
        std::task::ready!(crate::native::defer_budget(cx.emit(request)))?;

        self.phase = Phase::AwaitTransfer {
            before: held,
            before_slots: None,
            item_id: goal.lands_as_id,
            evidence: cx.evidence(),
        };
        Poll::Ready(Ok(Clicked::Sent))
    }
}
