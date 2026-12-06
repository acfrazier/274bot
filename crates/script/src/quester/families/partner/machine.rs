//! The trade machine: the offer, confirmation and transfer of one exact item exchange.
use super::super::super::compile::StepOutcome;
use super::super::super::pair::*;
use super::args::Item;
use super::cleanup::TradeCleanup;
use super::clock::EligibleClock;
use super::trade::TradeArgs;
use crate::bank::ops;
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, NativeMachine};
use crate::trade_screen::{
    ScreenDriver, ScreenKind, Tick, WaitEnd, TRADE_CLOSE_DEBOUNCE_TICKS, TRADE_CONFIRM_WAIT_TICKS,
    TRADE_OFFER_WAIT_TICKS,
};
use api::quest_progress::EvidenceStamp;
use api::snapshot::{ItemView, TradeView};
use std::sync::Arc;
use std::task::Poll;

#[derive(Clone, Copy, Default)]
pub(super) struct InventoryCheck {
    pub(super) id: i32,
    pub(super) after: i32,
}

pub(super) enum TradePhase {
    Opening,
    Offering,
    OfferWait {
        driver: ScreenDriver<Tick>,
        deadline: u64,
    },
    Confirm,
    ConfirmWait {
        driver: ScreenDriver<Tick>,
        deadline: u64,
    },
    Transfer,
    Cleanup(TradeCleanup),
}
/// Observed game ticks `CLOSE_MODAL` gets to close the screen. A policy budget
/// for the host's own packet reaching the engine, on the margin rule of
/// `trade_screen.rs` (observed maximum plus 4 ticks).
///
/// Engine path: the server decodes the request in `processClientsIn`
/// (`World.ts:617`, `CloseModalHandler.ts:13` sets `requestModalClose`), applies
/// it in the same cycle's `processPlayers` through `processQueues`
/// (`Player.ts:882-885`, `closeModal()` runs the screen's `[if_close]` script,
/// which closes the partner's screen too), and writes `IF_CLOSE` from the same
/// cycle's `processClientsOut` (`World.ts:1123`, `NetworkPlayer.ts:160-164`). So
/// the closed screen first shows with the `PLAYER_INFO` of the first cycle that
/// reads the request, one server cycle (about 600 ms) after the request is sent,
/// or one more cycle if the packet misses that cycle's input phase.
///
/// Measured on Engine L (10 injected failures, `r2/measure-table.md`): the first
/// closed observation came 585 to 608 ms after the request, at most 1 observed
/// tick later. Observed maximum 1, plus the margin of 4, is 5.
pub(super) const TRADE_CLOSE_GRACE_TICKS: u64 = 5;
/// The whole failure cleanup: the close grace plus the closed-screen debounce.
pub(super) const TRADE_FAILURE_CLEANUP_TICKS: u64 =
    TRADE_CLOSE_GRACE_TICKS + TRADE_CLOSE_DEBOUNCE_TICKS;

pub(super) struct TradeMachine {
    pub(super) args: TradeArgs,
    pub(super) partner_id: u64,
    pub(super) phase: TradePhase,
    pub(super) checks: [InventoryCheck; 8],
    pub(super) check_len: usize,
    pub(super) before: EvidenceStamp,
    pub(super) deadline: u64,
    pub(super) clock: EligibleClock,
    pub(super) request: Option<(u64, EvidenceStamp)>,
    pub(super) requested: bool,
    pub(super) cancelled: bool,
}
pub(super) fn exact(rows: &[ItemView], wanted: &[Item]) -> bool {
    subset(rows, wanted)
        && wanted
            .iter()
            .all(|item| ops::count_id(rows, item.id) == item.qty)
}
/// Whether `rows` holds only items of `wanted`, none noted, each within its wanted quantity.
fn subset(rows: &[ItemView], wanted: &[Item]) -> bool {
    rows.iter()
        .all(|row| !row.def.noted && row.count > 0 && wanted_has(wanted, row.def.id))
        && wanted
            .iter()
            .all(|item| ops::count_id(rows, item.id) <= item.qty)
}

fn wanted_has(wanted: &[Item], id: i32) -> bool {
    wanted.iter().any(|item| item.id == id)
}

pub(super) fn failure(message: &'static str) -> ActionError {
    ActionError::Blocked(Arc::from(message))
}

impl TradeMachine {
    pub(super) fn counterpart(&self, trade: &TradeView) -> bool {
        trade
            .partner
            .as_deref()
            .is_some_and(|name| api::snapshot::player_account_id(name) == Some(self.partner_id))
    }
    pub(super) fn emit(
        &mut self,
        request: InteractReq,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        self.request = Some((cx.emit(request)?, cx.evidence()));
        Ok(())
    }
    pub(super) fn failed_begin(
        args: TradeArgs,
        cx: &mut ActionContext<'_>,
        error: ActionError,
    ) -> Result<Self, ActionError> {
        let Some(trade) = cx.snapshot().trade() else {
            return Err(error);
        };
        if !ScreenKind::observed(crate::trade_screen::ScreenSignals {
            offer: trade.value.offer_open,
            confirm: trade.value.confirm_open,
        })
        .active()
        {
            return Err(error);
        }
        let now = cx.evidence().tick;
        Ok(Self {
            partner_id: api::snapshot::player_account_id(&args.partner.0).unwrap_or_default(),
            args,
            phase: TradePhase::Cleanup(TradeCleanup::new(error, now)),
            checks: [InventoryCheck::default(); 8],
            check_len: 0,
            before: cx.evidence(),
            deadline: now,
            clock: EligibleClock::new(now),
            request: None,
            requested: false,
            cancelled: false,
        })
    }

    /// The trade's step for this tick, once the pair has turned the command over to this role.
    fn poll_trade(
        &mut self,
        cx: &mut ActionContext<'_>,
        now: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if now >= self.deadline {
            return Poll::Ready(Err(failure("partner trade deadline exhausted")));
        }
        if let Some(ended) = self.settle_request(cx) {
            return ended;
        }
        let Some(trade) = cx.snapshot().trade() else {
            return Poll::Pending;
        };
        let screen = ScreenKind::observed(crate::trade_screen::ScreenSignals {
            offer: trade.value.offer_open,
            confirm: trade.value.confirm_open,
        });
        if screen.active() && !self.counterpart(trade.value) {
            return Poll::Ready(Err(failure("partner trade counterpart changed")));
        }
        self.step_phase(cx, now, &trade, screen)
    }

    /// The request this machine sent: a refused dispatch fails the trade, and an unsettled request
    /// keeps the poll pending. `Some` ends the poll.
    fn settle_request(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let (request, before) = self.request?;
        let Some(receipt) = cx.interaction_receipt(request) else {
            return Some(Poll::Pending);
        };
        if !receipt.accepted {
            self.request = None;
            return Some(Poll::Ready(Err(failure("partner trade dispatch refused"))));
        }
        if !cx.evidence().meets(before) || cx.evidence() == before {
            return Some(Poll::Pending);
        }
        self.request = None;
        None
    }

    /// The step of the phase the trade is in.
    fn step_phase(
        &mut self,
        cx: &mut ActionContext<'_>,
        now: u64,
        trade: &api::snapshot::Observed<&TradeView>,
        screen: ScreenKind,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match &mut self.phase {
            TradePhase::Opening => self.poll_opening(cx, screen),
            TradePhase::Offering => self.poll_offering(cx, now, trade, screen),
            TradePhase::OfferWait { driver, deadline } => {
                let next = offer_wait_step(&self.args, driver, *deadline, now, trade, screen);
                self.advance(next)
            }
            TradePhase::Confirm => self.poll_confirm(cx, now, trade, screen),
            TradePhase::ConfirmWait { driver, deadline } => {
                let next = confirm_wait_step(&self.args, driver, *deadline, now, trade, screen);
                self.advance(next)
            }
            TradePhase::Transfer => self.poll_transfer(cx),
            TradePhase::Cleanup(_) => Poll::Pending,
        }
    }

    /// Moves the trade to the phase a wait step names, or ends it with the wait's failure.
    fn advance(
        &mut self,
        next: Result<Option<TradePhase>, ActionError>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match next {
            Ok(Some(phase)) => {
                self.phase = phase;
                Poll::Pending
            }
            Ok(None) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    fn poll_opening(
        &mut self,
        cx: &mut ActionContext<'_>,
        screen: ScreenKind,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if screen == ScreenKind::Offer {
            self.phase = TradePhase::Offering;
            return Poll::Pending;
        }
        if screen == ScreenKind::Confirm {
            return Poll::Ready(Err(failure(
                "unexpected existing confirmation; reread both inventories",
            )));
        }
        if self.requested {
            return Poll::Pending;
        }
        self.request_trade(cx)
    }

    /// Asks the partner, once it stands beside this role, to trade.
    fn request_trade(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(players) = cx.snapshot().players() else {
            return Poll::Pending;
        };
        let Some(here) = cx.snapshot().here() else {
            return Poll::Pending;
        };
        let name = players.value.iter().find_map(|player| {
            let name = player.actor.name.as_deref()?;
            (api::snapshot::player_account_id(name) == Some(self.partner_id)
                && api::query::chebyshev_to(player.network, here.value) <= 2)
                .then_some(name)
        });
        let Some(name) = name else {
            return Poll::Pending;
        };
        let request = InteractReq::Player {
            name: name.to_owned(),
            action: "Trade with".into(),
        };
        match self.emit(request, cx) {
            Ok(()) => {
                self.requested = true;
                Poll::Pending
            }
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    fn poll_offering(
        &mut self,
        cx: &mut ActionContext<'_>,
        now: u64,
        trade: &api::snapshot::Observed<&TradeView>,
        screen: ScreenKind,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if screen != ScreenKind::Offer {
            return Poll::Ready(Err(failure("partner offer screen closed before agreement")));
        }
        if !subset(&trade.value.my_offer, &self.args.give)
            || !subset(&trade.value.their_offer, &self.args.take)
        {
            return Poll::Ready(Err(failure(
                "partner trade contains extra, noted or excessive items",
            )));
        }
        if let Some(id) = self.short_give(trade) {
            return self.offer_side_item(cx, trade, id);
        }
        if !exact(&trade.value.their_offer, &self.args.take) {
            return Poll::Pending;
        }
        match self.accept(cx, trade, false) {
            Ok(true) => {
                self.phase = TradePhase::OfferWait {
                    driver: ScreenDriver::after_offer(),
                    deadline: now + TRADE_OFFER_WAIT_TICKS,
                };
                Poll::Pending
            }
            Ok(false) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// The first agreed item this role still has to add to its offer.
    fn short_give(&self, trade: &api::snapshot::Observed<&TradeView>) -> Option<i32> {
        self.args
            .give
            .iter()
            .find(|item| ops::count_id(&trade.value.my_offer, item.id) < item.qty)
            .map(|item| item.id)
    }

    /// Offers one missing agreed item from the side pack.
    fn offer_side_item(
        &mut self,
        cx: &mut ActionContext<'_>,
        trade: &api::snapshot::Observed<&TradeView>,
        id: i32,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let row = match trade
            .value
            .side_pack
            .iter()
            .find(|row| row.def.id == id && !row.def.noted && row.count > 0)
        {
            Some(row) => row,
            None => {
                return Poll::Ready(Err(failure("partner trade side quest item is missing")));
            }
        };
        if row.component_id != crate::trade_screen::OFFER_INV || row.slot < 0 {
            return Poll::Ready(Err(ActionError::Stale));
        }
        match self.emit(
            InteractReq::InvButton {
                id: row.def.id,
                slot: row.slot,
                component: row.component_id,
                operation: 1,
                bank_generation: 0,
            },
            cx,
        ) {
            Ok(()) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// Presses the accept button once the pair is ready to trade. `Ok(false)` while it is not.
    fn accept(
        &mut self,
        cx: &mut ActionContext<'_>,
        trade: &api::snapshot::Observed<&TradeView>,
        confirmed: bool,
    ) -> Result<bool, ActionError> {
        let ready =
            match self
                .args
                .port
                .trade_ready(&self.args.token, cx.run(), confirmed, trade.stamp)
            {
                Ok(ready) => ready,
                Err(PairError::NotReady) => false,
                Err(error) => return Err(error.action()),
            };
        if !ready {
            return Ok(false);
        }
        if trade.value.accept_component_id < 0 {
            return Err(ActionError::Stale);
        }
        self.emit(
            InteractReq::IfButton {
                component_id: trade.value.accept_component_id,
            },
            cx,
        )?;
        Ok(true)
    }

    fn poll_confirm(
        &mut self,
        cx: &mut ActionContext<'_>,
        now: u64,
        trade: &api::snapshot::Observed<&TradeView>,
        screen: ScreenKind,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        // The offer containers are stopped and empty here; the confirm
        // screen's own lists are what the engine will trade.
        let Some(confirm) = trade
            .value
            .confirm
            .as_deref()
            .filter(|_| screen == ScreenKind::Confirm)
        else {
            return Poll::Ready(Err(failure(
                "partner confirmation does not match exact transfer",
            )));
        };
        if !subset(&confirm.mine, &self.args.give) || !subset(&confirm.theirs, &self.args.take) {
            return Poll::Ready(Err(failure(
                "partner confirmation does not match exact transfer",
            )));
        }
        if !exact(&confirm.mine, &self.args.give) || !exact(&confirm.theirs, &self.args.take) {
            // A list not yet transmitted; the trade deadline bounds the wait.
            return Poll::Pending;
        }
        match self.accept(cx, trade, true) {
            Ok(true) => {
                self.phase = TradePhase::ConfirmWait {
                    driver: ScreenDriver::after_confirm(),
                    deadline: now + TRADE_CONFIRM_WAIT_TICKS,
                };
                Poll::Pending
            }
            Ok(false) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// The inventories hold the agreed exchange: the step completes on the first observed change.
    fn poll_transfer(&self, cx: &ActionContext<'_>) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(inventory) = cx.snapshot().inventory() else {
            return Poll::Pending;
        };
        if inventory.stamp.meets(self.before)
            && inventory.stamp != self.before
            && self.checks[..self.check_len]
                .iter()
                .all(|check| ops::count_id(inventory.value, check.id) == check.after)
        {
            return Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: inventory.stamp,
                receipt: None,
            }));
        }
        Poll::Pending
    }
}

/// The offer wait's step: a changed offer fails the trade, and the driver names the next phase.
fn offer_wait_step(
    args: &TradeArgs,
    driver: &mut ScreenDriver<Tick>,
    deadline: u64,
    now: u64,
    trade: &api::snapshot::Observed<&TradeView>,
    screen: ScreenKind,
) -> Result<Option<TradePhase>, ActionError> {
    // The mutual accept stops both offer containers (`trade.rs2:80-86`)
    // and the client empties a stopped container
    // (`client.rs:8389-8404`), so a stopped container holds no offer to
    // compare: the confirm screen carries the agreed lists. Only a
    // container that still transmits can show a changed offer
    // (`trade.rs2:313,352` reset the agreement on such a change).
    if screen.active()
        && ((!trade.value.my_offer_stopped && !exact(&trade.value.my_offer, &args.give))
            || (!trade.value.their_offer_stopped && !exact(&trade.value.their_offer, &args.take)))
    {
        return Err(failure("partner offers changed after agreement"));
    }
    match driver.poll(screen, Tick(now), now >= deadline) {
        WaitEnd::Confirm => Ok(Some(TradePhase::Confirm)),
        WaitEnd::Closed | WaitEnd::TimedOut => {
            Err(failure("partner offer did not reach confirmation"))
        }
        WaitEnd::Waiting => Ok(None),
    }
}

/// The confirm wait's step: a row outside the agreed trade fails it, and the driver names the next
/// phase.
fn confirm_wait_step(
    args: &TradeArgs,
    driver: &mut ScreenDriver<Tick>,
    deadline: u64,
    now: u64,
    trade: &api::snapshot::Observed<&TradeView>,
    screen: ScreenKind,
) -> Result<Option<TradePhase>, ActionError> {
    // Closing the confirm screen stops its lists (`trade.rs2:279-283`),
    // so a list may empty before the screen closes; a row that is not
    // part of the agreed trade, or any offer screen, may not appear.
    let changed = match screen {
        ScreenKind::Offer => true,
        ScreenKind::Confirm => trade.value.confirm.as_deref().is_none_or(|confirm| {
            !subset(&confirm.mine, &args.give) || !subset(&confirm.theirs, &args.take)
        }),
        ScreenKind::Closed => false,
    };
    if changed {
        return Err(failure("partner confirmation changed after acceptance"));
    }
    match driver.poll(screen, Tick(now), now >= deadline) {
        WaitEnd::Closed => Ok(Some(TradePhase::Transfer)),
        WaitEnd::TimedOut => Err(failure("partner confirmation did not settle")),
        WaitEnd::Confirm | WaitEnd::Waiting => Ok(None),
    }
}

impl NativeMachine for TradeMachine {
    type Args = TradeArgs;
    type Output = StepOutcome;
    fn begin(args: TradeArgs, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let partner_id = match api::snapshot::player_account_id(&args.partner.0) {
            Some(id) => id,
            None => {
                return Self::failed_begin(
                    args,
                    cx,
                    failure("partner account has no native player identity"),
                );
            }
        };
        let Some(inventory) = cx.snapshot().inventory() else {
            return Err(ActionError::Busy);
        };
        let mut checks = [InventoryCheck::default(); 8];
        let mut check_len = 0;
        let mut begin_error = None;
        for (rows, giving) in [(&args.give, true), (&args.take, false)] {
            for item in rows.iter() {
                let before = ops::count_id(inventory.value, item.id);
                if giving && before < item.qty {
                    begin_error = Some(failure("partner handoff quest item is missing"));
                    break;
                }
                let after = if giving {
                    before - item.qty
                } else {
                    let Some(after) = before.checked_add(item.qty) else {
                        begin_error = Some(ActionError::Stale);
                        break;
                    };
                    after
                };
                checks[check_len] = InventoryCheck { id: item.id, after };
                check_len += 1;
            }
            if begin_error.is_some() {
                break;
            }
        }
        if let Some(error) = begin_error {
            return Self::failed_begin(args, cx, error);
        }
        // `timeout_ticks` is a budget of eligible observed game ticks.
        let clock = EligibleClock::new(cx.evidence().tick);
        let deadline = clock.now() + u64::from(args.budget);
        Ok(Self {
            args,
            partner_id,
            checks,
            check_len,
            deadline,
            clock,
            before: cx.evidence(),
            phase: TradePhase::Opening,
            request: None,
            requested: false,
            cancelled: false,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<StepOutcome, ActionError>> {
        if self.cancelled {
            return Poll::Ready(Err(ActionError::Cancelled));
        }
        match self.args.port.poll(&self.args.token, cx.run()) {
            Poll::Ready(Err(PairError::NotReady)) => {
                self.clock.observe(cx.evidence().tick, true);
                return Poll::Pending;
            }
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error.action())),
            Poll::Ready(Ok(PairStep::Act(_))) => {}
            _ => return Poll::Ready(Err(ActionError::Stale)),
        }
        // A held run keeps its phase and spends no tick of any deadline.
        let now = self.clock.observe(cx.evidence().tick, false);
        if matches!(&self.phase, TradePhase::Cleanup(_)) {
            return self.poll_cleanup(cx);
        }
        match self.poll_trade(cx, now) {
            Poll::Ready(Err(ActionError::Held | ActionError::BudgetExhausted)) => Poll::Pending,
            Poll::Ready(Err(ActionError::Cancelled)) => Poll::Ready(Err(ActionError::Cancelled)),
            Poll::Ready(Err(error)) => self.start_cleanup(error, cx),
            result => result,
        }
    }
    fn cancel(&mut self) {
        self.cancelled = true;
    }
}
