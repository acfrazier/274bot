//! Failure cleanup of the trade: decline through the one close packet the engine honours, and
//! report the trade's own failure once the close is observed or its deadline passes.
use super::super::super::compile::StepOutcome;
use super::machine::{
    TradeMachine, TradePhase, TRADE_CLOSE_GRACE_TICKS, TRADE_FAILURE_CLEANUP_TICKS,
};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError};
use crate::trade_screen::{CloseDriver, ScreenKind, Tick};
use api::quest_progress::EvidenceStamp;
use std::task::Poll;

#[derive(Clone, Copy)]
pub(super) struct CleanupRequest {
    pub(super) id: u64,
    pub(super) before: EvidenceStamp,
}
/// Failure cleanup declines through the one packet the engine honours:
/// `CLOSE_MODAL` (`CloseModalHandler.ts:13`, applied at `Player.ts:882-885`)
/// runs the open screen's `[if_close]` script, which returns the offers and
/// closes the partner's screen too (`trade.rs2:240-255`, `:279-291`). The
/// screens' Decline buttons are `buttontype=close` with no `[if_button]`
/// script (`trademain.if:865-869`, `tradeconfirm.if:871-878`), so
/// `IfButtonHandler.ts:17-36` does nothing for them.
pub(super) struct TradeCleanup {
    pub(super) failure: ActionError,
    pub(super) request: Option<CleanupRequest>,
    pub(super) close_sent: bool,
    pub(super) close_deadline: u64,
    pub(super) deadline: u64,
    pub(super) closes: CloseDriver<Tick>,
}
impl TradeCleanup {
    pub(super) fn new(failure: ActionError, now: u64) -> Self {
        Self {
            failure,
            request: None,
            close_sent: false,
            close_deadline: now,
            deadline: now + TRADE_FAILURE_CLEANUP_TICKS,
            closes: CloseDriver::default(),
        }
    }
}

impl TradeMachine {
    pub(super) fn start_cleanup(
        &mut self,
        error: ActionError,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(trade) = cx.snapshot().trade() else {
            return Poll::Ready(Err(error));
        };
        if !ScreenKind::observed(crate::trade_screen::ScreenSignals {
            offer: trade.value.offer_open,
            confirm: trade.value.confirm_open,
        })
        .active()
        {
            return Poll::Ready(Err(error));
        }
        // Closing supersedes any unacknowledged acceptance. Emitting the
        // cleanup request replaces its native dispatch authority too.
        self.request = None;
        self.phase = TradePhase::Cleanup(TradeCleanup::new(error, self.clock.now()));
        self.poll_cleanup(cx)
    }
    pub(super) fn cleanup_expired(&self, now: u64) -> bool {
        matches!(&self.phase, TradePhase::Cleanup(cleanup) if now >= cleanup.deadline)
    }

    pub(super) fn finish_cleanup(&mut self) -> Poll<Result<StepOutcome, ActionError>> {
        let TradePhase::Cleanup(cleanup) = std::mem::replace(&mut self.phase, TradePhase::Transfer)
        else {
            unreachable!("only cleanup completion retires its stored trade error")
        };
        Poll::Ready(Err(cleanup.failure))
    }

    /// Polls the cleanup: the close is observed, its request settled, or sent once.
    pub(super) fn poll_cleanup(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let now = self.clock.now();
        let Some(trade) = cx.snapshot().trade() else {
            return if self.cleanup_expired(now) {
                self.finish_cleanup()
            } else {
                Poll::Pending
            };
        };
        let screen = ScreenKind::observed(crate::trade_screen::ScreenSignals {
            offer: trade.value.offer_open,
            confirm: trade.value.confirm_open,
        });
        if let Some(ended) = self.observe_closed(screen, now) {
            return ended;
        }
        if !screen.active() {
            return Poll::Pending;
        }
        if let Some(pending) = self.settle_close_request(cx) {
            return pending;
        }
        self.send_close(cx, now)
    }

    /// The close driver reads this tick's screen: a closed screen or an expired deadline ends the
    /// cleanup. `Some` ends the poll.
    fn observe_closed(
        &mut self,
        screen: ScreenKind,
        now: u64,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let TradePhase::Cleanup(cleanup) = &mut self.phase else {
            unreachable!("cleanup polls only in the cleanup phase")
        };
        let closed = cleanup.closes.poll(screen, Tick(now));
        if closed || self.cleanup_expired(now) {
            return Some(self.finish_cleanup());
        }
        None
    }

    /// The close request sent earlier: settled once its receipt is refused or the screen has
    /// moved on, and pending until then. `None` when no request is in flight.
    fn settle_close_request(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let TradePhase::Cleanup(cleanup) = &mut self.phase else {
            unreachable!("cleanup polls only in the cleanup phase")
        };
        let request = cleanup.request?;
        match cx.interaction_receipt(request.id) {
            Some(receipt)
                if !receipt.accepted
                    || (cx.evidence().meets(request.before) && cx.evidence() != request.before) =>
            {
                cleanup.request = None;
                None
            }
            _ => Some(Poll::Pending),
        }
    }

    /// Sends the close packet once, then waits out its grace window.
    fn send_close(
        &mut self,
        cx: &mut ActionContext<'_>,
        now: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let TradePhase::Cleanup(cleanup) = &mut self.phase else {
            unreachable!("cleanup polls only in the cleanup phase")
        };
        if cleanup.close_sent {
            return if now >= cleanup.close_deadline {
                self.finish_cleanup()
            } else {
                Poll::Pending
            };
        }
        let id = match cx.emit(InteractReq::CloseModal) {
            Ok(id) => id,
            Err(ActionError::Held | ActionError::BudgetExhausted) => return Poll::Pending,
            Err(error) => return Poll::Ready(Err(error)),
        };
        cleanup.request = Some(CleanupRequest {
            id,
            before: cx.evidence(),
        });
        cleanup.close_sent = true;
        cleanup.close_deadline = now + TRADE_CLOSE_GRACE_TICKS;
        Poll::Pending
    }
}
