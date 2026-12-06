//! The phase steps of a buy's poll. Each turn settles one `Phase`: it either
//! moves to the next phase (`Ok(None)`), settles the receipt (`Ok(Some)`), or
//! sends an op and waits for the next tick.

use super::keeper::chat_watermark;
use super::{
    buy_chunk, BuyMachine, BuyReceipt, ClosePurpose, CloseWait, Dispatch, Finish, Phase,
    PurchaseRefusal,
};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{
    ActionContext, ActionError, NativeMachine, WalkAttempt, WalkReceipt, WalkRecoveryFrame,
};
use crate::quester::families::reach::walk_request;
use crate::shop_open::{Decision, Facts, Keeper, OpenCore};
use std::sync::Arc;
use std::task::Poll;

/// One turn of the phase machine.
type Turn = Poll<Result<Option<BuyReceipt>, ActionError>>;

/// The close wait of `Phase::Close`: ready with the closes count once the page
/// is closed.
fn close_step(wait: &mut CloseWait, cx: &mut ActionContext<'_>) -> Poll<Result<u64, ActionError>> {
    let snapshot = cx.snapshot();
    let Some(shop) = snapshot.shop() else {
        return Poll::Pending;
    };
    let (open, closes) = (shop.value.open, shop.value.server_closes);
    if !wait.sent && open {
        std::task::ready!(crate::native::defer_budget(
            cx.emit(InteractReq::CloseModal)
        ))?;
        wait.closes_at = closes;
        wait.since = cx.evidence().tick;
        wait.sent = true;
        return Poll::Pending;
    }
    let closed = wait.observe(closes, cx.evidence().tick)?;
    if closed && open {
        // A close-plus-open frame did not leave the old page
        // absent. A raw count cannot bypass that condition.
        wait.observe(wait.closes_at, cx.evidence().tick)?;
    }
    if !closed || open {
        return Poll::Pending;
    }
    Poll::Ready(Ok(closes))
}

/// The roundtrip's close wait (`Phase::RoundtripClose`): its CloseModal, then
/// the observed close. It never settles; it only waits or fails.
fn roundtrip_close_wait(
    wait: &mut CloseWait,
    cx: &mut ActionContext<'_>,
) -> Poll<Result<(), ActionError>> {
    if !wait.sent {
        std::task::ready!(crate::native::defer_budget(
            cx.emit(InteractReq::CloseModal)
        ))?;
        wait.since = cx.evidence().tick;
        wait.sent = true;
        return Poll::Pending;
    }
    wait.observe(wait.closes_at, cx.evidence().tick)?;
    Poll::Pending
}

/// The index of the keeper a decision chose, if any.
fn chosen_index(keeper: Option<&Keeper>) -> Option<i32> {
    keeper.map(|keeper| keeper.index)
}

impl BuyMachine {
    /// The close settled: record its count, then end the run or open the page.
    fn close_settled(&mut self, purpose: ClosePurpose, closes: u64) -> Turn {
        self.page_closes = closes;
        match purpose {
            ClosePurpose::Final => Poll::Ready(self.receipt().map(Some)),
            ClosePurpose::Initial => {
                self.opening_trade = None;
                self.phase = Phase::Open;
                Poll::Ready(Ok(None))
            }
        }
    }

    /// One phase turn of the poll.
    pub(super) fn poll_phase(&mut self, cx: &mut ActionContext<'_>) -> Turn {
        match &mut self.phase {
            Phase::Close(purpose, wait) => {
                let purpose = *purpose;
                let closes = std::task::ready!(close_step(wait, cx))?;
                self.close_settled(purpose, closes)
            }
            Phase::Open => self.poll_open(cx),
            Phase::RetryWalk => self.poll_retry_walk(cx),
            Phase::Walk(walk) => {
                let receipt = std::task::ready!(walk.poll(cx))?;
                self.poll_walk_receipt(receipt, cx)
            }
            Phase::Buy => self.poll_buy(cx),
            Phase::AwaitBatch => self.poll_await_batch(cx),
            Phase::RoundtripClose(wait) => {
                let snapshot = cx.snapshot();
                let Some(modals) = snapshot.modals() else {
                    return Poll::Pending;
                };
                let local_absent = [
                    modals.value.main,
                    modals.value.side,
                    modals.value.chat,
                    modals.value.tutorial,
                ]
                .into_iter()
                .all(|root| root == -1);
                if local_absent {
                    // Trade itself calls clearPendingAction -> closeModal
                    // on the server. A foreign replacement modal must first
                    // take our CloseModal path, just like the shop page.
                    self.open = OpenCore::default();
                    self.trade_attempted = false;
                    self.refusal_walked = false;
                    self.walk_target = None;
                    self.opening_trade = None;
                    self.phase = Phase::Open;
                    return Poll::Ready(Ok(None));
                }
                match roundtrip_close_wait(wait, cx) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(settled) => Poll::Ready(settled.map(|()| None)),
                }
            }
        }
    }

    /// Clear the restock wait's empty flag once the shop has stock again.
    fn clear_empty_restock(&mut self, cx: &mut ActionContext<'_>) {
        if let Some(wait) = self.restock_wait.as_mut().filter(|wait| wait.empty) {
            wait.empty = false;
            cx.note_progress();
        }
    }

    /// `Phase::Open`: place this tick's keeper decision and act on it.
    fn poll_open(&mut self, cx: &mut ActionContext<'_>) -> Turn {
        if cx.snapshot().npcs().is_none() {
            return Poll::Pending;
        }
        let (facts, reach_failure) = self.open_facts(cx);
        self.reach_failure_pending |= reach_failure;
        let request = &self.request;
        let keeper_index = self.keeper_index;
        let mut selected_keeper_index = None;
        let decision = self.open.tick(&facts, || {
            let keeper = Self::keeper(request, keeper_index, cx);
            selected_keeper_index = chosen_index(keeper.as_ref());
            keeper
        });
        if self.keeper_index.is_none() {
            self.keeper_index = selected_keeper_index;
        }
        let refused =
            !matches!(decision, Decision::Wait) && std::mem::take(&mut self.reach_failure_pending);
        let decision = self.adapt(decision, refused, cx);
        if std::task::ready!(self.act(decision, &facts, cx))? {
            self.accept_page(cx)?;
        } else {
            return Poll::Pending;
        }
        Poll::Ready(Ok(None))
    }

    /// `Phase::RetryWalk`: reuse a page that became ready, or send the next
    /// walk attempt to the keeper.
    fn poll_retry_walk(&mut self, cx: &mut ActionContext<'_>) -> Turn {
        let (facts, _) = self.open_facts(cx);
        if self
            .opening_trade
            .is_some_and(|trade| trade.page_ready(&facts))
        {
            self.accept_page(cx)?;
            return Poll::Ready(Ok(None));
        }
        let attempt = match self.walk_retry.next(WalkRecoveryFrame::new(cx)) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(attempt)) => attempt,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(self.keeper_walk_error(error))),
        };
        let Some(target) = std::task::ready!(self.retry_walk_target(attempt, &facts, cx))? else {
            return Poll::Ready(Ok(None));
        };
        let walk = std::task::ready!(crate::native::defer_budget(Walk::begin(
            walk_request(target, 1, None, cx.evidence()),
            cx,
        )))?;
        self.walk_retry
            .submitted(attempt, WalkRecoveryFrame::new(cx), None);
        self.walk_target = Some(target);
        self.phase = Phase::Walk(Box::new(walk));
        Poll::Pending
    }

    /// The tile this retry attempt walks to. `Ready(Ok(None))` when the keeper
    /// needed no walk: a Trade was sent instead, and the turn is spent.
    fn retry_walk_target(
        &mut self,
        attempt: WalkAttempt,
        facts: &Facts,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<Option<api::WorldTile>, ActionError>> {
        if attempt == WalkAttempt::Reissue {
            return Poll::Ready(self.walk_target.ok_or(ActionError::Stale).map(Some));
        }
        if cx.snapshot().npcs().is_none() {
            return Poll::Pending;
        }
        let Some(keeper) = Self::keeper(&self.request, self.keeper_index, cx) else {
            let reason = self.last_walk_failure.as_ref().map_or_else(
                || Arc::from("the keeper disappeared during the approach"),
                |detail| {
                    Arc::from(format!(
                        "the keeper disappeared during the approach; last walk failure: {detail}"
                    ))
                },
            );
            return Poll::Ready(Err(self.open_failure(reason)));
        };
        if Self::keeper_needs_approach(keeper.route) {
            return Poll::Ready(Ok(Some(keeper.tile)));
        }
        if facts.trade_taken {
            return Poll::Pending;
        }
        self.walk_retry.reset();
        let opened = std::task::ready!(self.act(Decision::Trade(keeper), facts, cx))?;
        self.phase = Phase::Open;
        if opened {
            self.accept_page(cx)?;
        }
        Poll::Ready(Ok(None))
    }

    /// `Phase::Walk` settled: retry a failed walk, or place the keeper decision
    /// from the tile the walk reached.
    fn poll_walk_receipt(&mut self, receipt: WalkReceipt, cx: &mut ActionContext<'_>) -> Turn {
        let (facts, _) = self.open_facts(cx);
        if self
            .opening_trade
            .is_some_and(|trade| trade.page_ready(&facts))
        {
            self.accept_page(cx)?;
            return Poll::Ready(Ok(None));
        }
        self.last_walk_failure = (receipt.end != crate::native::WalkEnd::Arrived)
            .then(|| receipt.failure_detail_or_fallback());
        match self
            .walk_retry
            .observe(receipt, WalkRecoveryFrame::new(cx), false)
        {
            None => {
                self.phase = Phase::RetryWalk;
                return Poll::Pending;
            }
            Some(Err(error)) => return Poll::Ready(Err(self.keeper_walk_error(error))),
            Some(Ok(_)) => self.walk_retry.reset(),
        }
        let request = &self.request;
        let keeper_index = self.keeper_index;
        let decision = self
            .open
            .walked(true, || Self::keeper(request, keeper_index, cx));
        let decision = self.adapt(decision, false, cx);
        self.phase = Phase::Open;
        if std::task::ready!(self.act(decision, &facts, cx))? {
            self.accept_page(cx)?;
        } else {
            return Poll::Pending;
        }
        Poll::Ready(Ok(None))
    }

    /// `Phase::Buy`: settle the purchase when the held count is met or the
    /// page is stale, else send one Buy button for the open page's stock.
    fn poll_buy(&mut self, cx: &mut ActionContext<'_>) -> Turn {
        if self.finish.is_some() || self.held >= self.request.qty {
            self.finish.get_or_insert(Finish::Complete);
            self.start_final_close(cx);
            return Poll::Ready(Ok(None));
        }
        let snapshot = cx.snapshot();
        let Some(shop) = snapshot.shop() else {
            return Poll::Pending;
        };
        if !shop.value.open || shop.value.server_closes > self.page_closes {
            self.start_roundtrip(cx);
            return Poll::Ready(Ok(None));
        }
        let row = shop
            .value
            .stock
            .iter()
            .find(|row| row.def.id == self.request.item_id);
        let Some(row) = row.filter(|row| row.count > 0) else {
            self.stock = 0;
            if self.request.restock.is_some() {
                return match self.await_restock(self.held, cx.evidence().tick) {
                    Some(error) => Poll::Ready(Err(error)),
                    None => Poll::Pending,
                };
            }
            self.finish = Some(Finish::Refused(PurchaseRefusal::Stock));
            self.start_final_close(cx);
            return Poll::Ready(Ok(None));
        };
        self.clear_empty_restock(cx);
        self.stock = row.count;
        let chunk = buy_chunk(f64::from(self.request.qty - self.held), row.count);
        let (id, slot, component) = (row.def.id, row.slot, row.component_id);
        let closes_at = shop.value.server_closes;
        let stock_before = row.count;
        let chat_seq = chat_watermark(cx);
        std::task::ready!(crate::native::defer_budget(cx.emit(
            InteractReq::ShopButton {
                kind: "buy".into(),
                name: self.request.item_name.to_string(),
                id,
                slot,
                component,
                chunk,
            },
        )))?;
        self.pending = Some(Dispatch {
            run: self.run,
            tick: cx.evidence().tick,
            held_before: self.held,
            chunk,
            chat_seq,
            closes_at,
            stock_before,
            refusal: None,
            resolved: false,
        });
        self.phase = Phase::AwaitBatch;
        Poll::Pending
    }

    /// `Phase::AwaitBatch`: wait for the sent Buy batch to settle, or start a
    /// roundtrip once it is due.
    fn poll_await_batch(&mut self, cx: &mut ActionContext<'_>) -> Turn {
        let Some(dispatch) = &self.pending else {
            self.phase = Phase::Buy;
            return Poll::Ready(Ok(None));
        };
        let snapshot = cx.snapshot();
        let Some(shop) = snapshot.shop() else {
            return Poll::Pending;
        };
        if dispatch.roundtrip_due(
            cx.evidence().tick,
            shop.value.server_closes,
            shop.value.open,
        ) {
            self.start_roundtrip(cx);
            return Poll::Ready(Ok(None));
        }
        Poll::Pending
    }
}
