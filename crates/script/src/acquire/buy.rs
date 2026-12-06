//! Content-timed shop purchasing with an ordered same-keeper page barrier.
//!
//! A server `IF_CLOSE` is not a purchase receipt. A roundtrip's Trade follows
//! the outstanding button on the same connection; its fresh page includes
//! the final pack state before another button is admitted.

use crate::native::walk::Walk;
use crate::native::{ActionContext, ActionError, NativeMachine, WalkRecovery};
use crate::shop_open::{Facts, OpenCore};
use api::selected::RunKey;
use api::snapshot::ChatLines;
use std::sync::Arc;
use std::task::Poll;

mod keeper;
mod phase;

/// Patience before requesting the ordered page roundtrip, in observed ticks.
///
/// The acquisition design's §4.8 E1–E7 establish input/output ordering:
/// Engine input is ordered and each admitted
/// buy runs synchronously (NetworkPlayer.ts:69–152, InvButtonHandler.ts:51–55,
/// Player.ts:2173–2185); pack output precedes modal output (World.ts:1110–1123).
/// Those facts establish settlement ordering, not a two-tick transit bound.
///
/// PROBE-BUY-REPLY on Engine L/R289 (2026-10-29) measured 300 held replies
/// and 100 counted-close replies at one edge each, plus 100 fresh refusals
/// at zero or one edge. K = 1 confirms two ticks under the K <= 2 rule.
/// Receipt run: GATHERER-SHOP/buy-reply/runs/20261029T163806Z-4016658-gsh.
///
/// This count can request a roundtrip, but can never settle a purchase.
pub const BUY_REPLY_TICKS: u64 = 2;

/// The Buy button batch for `remaining` wanted units against `stock` on the
/// page: the shop's Buy 10 and Buy 5 buttons while both still fit, else Buy 1.
pub(crate) fn buy_chunk(remaining: f64, stock: i32) -> i32 {
    if remaining >= 10.0 && stock >= 10 {
        10
    } else if remaining >= 5.0 && stock >= 5 {
        5
    } else {
        1
    }
}

/// The three refusal lines emitted by `shop.rs2:69–90`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurchaseRefusal {
    Coins,
    Stock,
    Space,
}

impl PurchaseRefusal {
    fn from_line(text: &str) -> Option<Self> {
        match text {
            "You don't have enough coins." => Some(Self::Coins),
            "The shop has run out of stock." => Some(Self::Stock),
            "You don't have enough inventory space." => Some(Self::Space),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RefusalSeen {
    kind: PurchaseRefusal,
    tick: u64,
    held: i32,
}

#[derive(Debug, Clone, Copy)]
struct RefusalLine {
    sequence: i32,
    kind: PurchaseRefusal,
}

#[derive(Debug, Clone, Copy)]
struct PurchaseObservation {
    run: RunKey,
    tick: u64,
    held: i32,
    refusal: Option<RefusalLine>,
}

/// Only the new page of an ordered, non-overlapping Trade is a roundtrip
/// witness. Raw server-close counts deliberately have no representation here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettlementWitness {
    Content,
    FreshPage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResolvedDispatch {
    landed: u32,
    refusal: Option<PurchaseRefusal>,
    unanswered: bool,
}

/// One button. Removing it after resolution is the caller's accounting edge;
/// `resolved` also prevents repeated evidence polls from returning it twice.
struct Dispatch {
    run: RunKey,
    tick: u64,
    held_before: i32,
    chunk: i32,
    chat_seq: i32,
    closes_at: u64,
    stock_before: i32,
    refusal: Option<RefusalSeen>,
    resolved: bool,
}

impl Dispatch {
    fn observe(
        &mut self,
        observation: PurchaseObservation,
        witness: SettlementWitness,
    ) -> Result<Option<ResolvedDispatch>, crate::native::ActionError> {
        if observation.run != self.run {
            return Err(crate::native::ActionError::Stale);
        }
        if self.resolved {
            return Ok(None);
        }
        debug_assert!(self.chunk > 0 && self.chunk <= self.stock_before);
        let landed = observation.held.saturating_sub(self.held_before).max(0);
        // A complete chunk cannot produce a later refusal for this button:
        // buy_item returns only after its synchronous loop (shop.rs2:66–97).
        if landed >= self.chunk {
            return Ok(Some(self.resolve(landed, None, false)));
        }

        let line_was_known = self.refusal.is_some();
        if let Some(line) = observation
            .refusal
            .filter(|line| line.sequence > self.chat_seq)
        {
            self.chat_seq = line.sequence;
            if self.refusal.is_none() {
                self.refusal = Some(RefusalSeen {
                    kind: line.kind,
                    tick: observation.tick,
                    held: observation.held,
                });
            }
        }
        let content_final = self.refusal.is_some_and(|line| {
            // A partial update already present when the line first appeared
            // is not new transfer evidence on a repeated snapshot. Two later
            // PLAYER_INFO edges also put the cycle's pack flush behind us.
            line_was_known
                && (observation.held > line.held || observation.tick.saturating_sub(line.tick) >= 2)
        });
        if content_final || witness == SettlementWitness::FreshPage {
            let refusal = self.refusal.map(|line| line.kind);
            return Ok(Some(self.resolve(
                landed,
                refusal,
                landed == 0 && refusal.is_none(),
            )));
        }
        Ok(None)
    }

    fn resolve(
        &mut self,
        landed: i32,
        refusal: Option<PurchaseRefusal>,
        unanswered: bool,
    ) -> ResolvedDispatch {
        self.resolved = true;
        ResolvedDispatch {
            landed: u32::try_from(landed).unwrap_or(0),
            refusal,
            unanswered,
        }
    }

    fn roundtrip_due(&self, tick: u64, server_closes: u64, open: bool) -> bool {
        !self.resolved
            && (!open
                || server_closes > self.closes_at
                || (self.refusal.is_none() && tick.saturating_sub(self.tick) >= BUY_REPLY_TICKS))
    }
}

/// The last close is allowed only after every dispatch has been reconciled.
/// It uses the packet counter as a close observation, never as buy evidence.
struct CloseWait {
    closes_at: u64,
    since: u64,
    second_count: bool,
    sent: bool,
}

impl CloseWait {
    fn new(closes_at: u64, tick: u64) -> Self {
        Self {
            closes_at,
            since: tick,
            second_count: false,
            sent: false,
        }
    }

    fn observe(
        &mut self,
        server_closes: u64,
        tick: u64,
    ) -> Result<bool, crate::native::ActionError> {
        if server_closes > self.closes_at {
            return Ok(true);
        }
        if tick.saturating_sub(self.since) < BUY_REPLY_TICKS {
            return Ok(false);
        }
        if !self.second_count {
            self.second_count = true;
            self.since = tick;
            return Ok(false);
        }
        Err(crate::native::ActionError::Failed(std::sync::Arc::from(
            "shop did not close",
        )))
    }
}

#[derive(Clone, Copy)]
struct OpeningTrade {
    tick: u64,
    chat_mark: i32,
}

impl OpeningTrade {
    fn rejected(&self, facts: &Facts) -> bool {
        !facts.usable
            && facts.tick.is_some_and(|tick| tick > self.tick)
            && facts.cant_reach_seq > self.chat_mark
    }

    fn page_ready(&self, facts: &Facts) -> bool {
        facts.tick.is_some_and(|tick| tick > self.tick) && facts.usable && !facts.trade_taken
    }
}

/// One keeper type and one desired backpack count.
#[derive(Debug, Clone)]
pub struct BuyRequest {
    pub npc_id: i32,
    pub npc_name: Arc<str>,
    pub item_id: i32,
    pub item_name: Arc<str>,
    /// Held target, not the number of button presses or additional units.
    pub qty: i32,
    /// Native quest steps wait for content restocks; acquisition planning retains
    /// its stock receipts and owns retry scheduling when this is absent.
    pub restock: Option<api::shop_facts::RestockFact>,
}

/// Observed units only. A refusal applies to the still-missing held target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuyReceipt {
    pub held: i32,
    pub bought: u32,
    pub refusal: Option<PurchaseRefusal>,
    /// Latest observed stock on the owned page, for the caller's live quote.
    pub stock: i32,
    /// An increment observed on one owned page, never its initial stock post.
    pub restock_at: Option<u64>,
}

#[derive(Clone, Copy)]
enum ClosePurpose {
    Initial,
    Final,
}

enum Phase {
    Close(ClosePurpose, CloseWait),
    Open,
    Walk(Box<Walk>),
    /// A failed approach eligible for the shared bounded next-tick retry,
    /// replanned from the keeper's current observed tile.
    RetryWalk,
    Buy,
    AwaitBatch,
    /// Our local CloseModal clear must be observed before the new Trade.
    RoundtripClose(CloseWait),
}

#[derive(Clone, Copy)]
enum Finish {
    Complete,
    Refused(PurchaseRefusal),
    Unsettled,
}

/// Why the keeper walk now out was sent. A failed walk names it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ApproachCause {
    /// The core's walk to a keeper that the local route cannot reach.
    Unreachable,
    /// A recovery walk after the server's "I can't reach that!".
    Refusal,
}

/// The engine adds a unit every content rate; its page update reaches the
/// client in the following tick (World.ts:384-405, 1173-1198).
const RESTOCK_OBSERVE_TICKS: u64 = 2;

struct RestockWait {
    started: u64,
    deadline: u64,
    empty: bool,
}

pub struct BuyMachine {
    request: BuyRequest,
    run: RunKey,
    cancelled: bool,
    phase: Phase,
    open: OpenCore,
    walk_retry: WalkRecovery,
    /// The last keeper-walk receipt's own reason, kept across the shared
    /// retry budget so the terminal failure names how the walk failed.
    last_walk_failure: Option<Arc<str>>,
    opening_trade: Option<OpeningTrade>,
    trade_attempted: bool,
    /// Wander replans left for this machine
    /// ([`crate::quester::families::dialogue::npc_approach_replan_budget`]).
    /// As in Dialogue (`dialogue.rs:1376-1383`), only a keeper tile that
    /// changed since the last walk spends one.
    approach_replans_left: u16,
    approach_replans_total: u16,
    /// This open already sent its free recovery walk after a refusal
    /// (`dialogue.rs:885-899`).
    refusal_walked: bool,
    /// The keeper tile that the last walk of this open went to.
    walk_target: Option<api::WorldTile>,
    walk_cause: ApproachCause,
    reach_failure_pending: bool,
    keeper_index: Option<i32>,
    pending: Option<Dispatch>,
    reconciling: bool,
    bought: u32,
    held: i32,
    stock: i32,
    page_closes: u64,
    restock_at: Option<u64>,
    restock_wait: Option<RestockWait>,
    unanswered: u8,
    finish: Option<Finish>,
}

impl NativeMachine for BuyMachine {
    type Args = BuyRequest;
    type Output = BuyReceipt;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        if request.qty < 1 {
            return Err(ActionError::Unavailable(Arc::from(
                "buy quantity must be positive",
            )));
        }
        let snapshot = cx.snapshot();
        let shop = snapshot.shop();
        let closes = shop.as_ref().map_or(0, |shop| shop.value.server_closes);
        let phase = if shop.is_some_and(|shop| shop.value.open) {
            Phase::Close(
                ClosePurpose::Initial,
                CloseWait::new(closes, cx.evidence().tick),
            )
        } else {
            Phase::Open
        };
        let approach_replans_left =
            crate::quester::families::dialogue::npc_approach_replan_budget(cx, request.npc_id);
        Ok(Self {
            request,
            run: cx.run(),
            cancelled: false,
            phase,
            open: OpenCore::default(),
            walk_retry: WalkRecovery::default(),
            last_walk_failure: None,
            opening_trade: None,
            trade_attempted: false,
            approach_replans_left,
            approach_replans_total: approach_replans_left,
            refusal_walked: false,
            walk_target: None,
            walk_cause: ApproachCause::Unreachable,
            reach_failure_pending: false,
            keeper_index: None,
            pending: None,
            reconciling: false,
            bought: 0,
            held: 0,
            stock: 0,
            page_closes: closes,
            restock_at: None,
            restock_wait: None,
            unanswered: 0,
            finish: None,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if let Some(error) = self.gate(cx) {
            return Poll::Ready(Err(error));
        }
        let Some(held) = cx.snapshot().stock().held(self.request.item_id) else {
            return Poll::Pending;
        };
        self.held = held;
        self.observe_stock(cx);
        self.observe_dispatch(cx, SettlementWitness::Content)?;
        loop {
            // Keep phase changes within the tick's shared transition budget.
            if !cx.budget.transition() {
                return Poll::Pending;
            }
            if let Some(receipt) = std::task::ready!(self.poll_phase(cx))? {
                return Poll::Ready(Ok(receipt));
            }
        }
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        if let Phase::Walk(walk) = &mut self.phase {
            walk.cancel();
        }
        self.pending = None;
    }
}

impl BuyMachine {
    /// The run and cancellation gates that end a machine before any phase step.
    fn gate(&mut self, cx: &ActionContext<'_>) -> Option<ActionError> {
        if cx.run() != self.run {
            self.cancel();
            return Some(ActionError::Stale);
        }
        self.cancelled.then_some(ActionError::Cancelled)
    }

    /// The held shop stock and the restock edge read at the start of a poll.
    fn observe_stock(&mut self, cx: &ActionContext<'_>) {
        if let Some(shop) = cx.snapshot().shop().filter(|shop| shop.value.open) {
            let stock = shop
                .value
                .stock
                .iter()
                .find(|row| row.def.id == self.request.item_id)
                .map_or(0, |row| row.count);
            if matches!(self.phase, Phase::Buy | Phase::AwaitBatch)
                && shop.value.server_closes == self.page_closes
                && stock > self.stock
            {
                self.restock_at = Some(cx.evidence().tick);
            }
            self.stock = stock;
        }
    }

    fn observe_dispatch(
        &mut self,
        cx: &ActionContext<'_>,
        witness: SettlementWitness,
    ) -> Result<(), ActionError> {
        let Some(dispatch) = &mut self.pending else {
            return Ok(());
        };
        let refusal = cx
            .snapshot()
            .chat_lines(dispatch.chat_seq)
            .and_then(|lines| first_refusal(&lines.value));
        let resolved = dispatch.observe(
            PurchaseObservation {
                run: cx.run(),
                tick: cx.evidence().tick,
                held: self.held,
                refusal,
            },
            witness,
        )?;
        if let Some(resolved) = resolved {
            self.pending = None;
            self.bought = self.bought.checked_add(resolved.landed).ok_or_else(|| {
                ActionError::Failed(Arc::from("observed purchase count exceeds u32"))
            })?;
            if resolved.unanswered {
                self.unanswered = self.unanswered.saturating_add(1);
                if self.unanswered >= 2 {
                    self.finish = Some(Finish::Unsettled);
                }
            } else {
                self.unanswered = 0;
            }
            if let Some(refusal) = resolved.refusal {
                self.finish = Some(Finish::Refused(refusal));
            }
        }
        Ok(())
    }

    fn start_roundtrip(&mut self, cx: &ActionContext<'_>) {
        let closes = cx
            .snapshot()
            .shop()
            .map_or(self.page_closes, |shop| shop.value.server_closes);
        self.reconciling = true;
        self.phase = Phase::RoundtripClose(CloseWait::new(closes, cx.evidence().tick));
    }

    fn start_final_close(&mut self, cx: &ActionContext<'_>) {
        let snapshot = cx.snapshot();
        let shop = snapshot.shop();
        let closes = shop
            .as_ref()
            .map_or(self.page_closes, |shop| shop.value.server_closes);
        let baseline = if shop.is_some_and(|shop| shop.value.open) {
            closes
        } else {
            self.page_closes
        };
        self.phase = Phase::Close(
            ClosePurpose::Final,
            CloseWait::new(baseline, cx.evidence().tick),
        );
    }

    fn accept_page(&mut self, cx: &ActionContext<'_>) -> Result<(), ActionError> {
        debug_assert!(self.opening_trade.is_some());
        self.walk_retry.reset();
        self.last_walk_failure = None;
        self.opening_trade = None;
        self.page_closes = cx
            .snapshot()
            .shop()
            .map_or(self.page_closes, |shop| shop.value.server_closes);
        self.stock = shop_stock(cx, self.request.item_id);
        if self.reconciling {
            self.observe_dispatch(cx, SettlementWitness::FreshPage)?;
            self.reconciling = false;
        }
        self.phase = Phase::Buy;
        Ok(())
    }

    fn receipt(&self) -> Result<BuyReceipt, ActionError> {
        debug_assert!(self.pending.is_none());
        if matches!(self.finish, Some(Finish::Unsettled)) {
            return Err(ActionError::Failed(Arc::from(
                "shop purchase did not settle",
            )));
        }
        Ok(BuyReceipt {
            held: self.held,
            bought: self.bought,
            refusal: match self.finish {
                Some(Finish::Refused(refusal)) => Some(refusal),
                _ => None,
            },
            stock: self.stock,
            restock_at: self.restock_at,
        })
    }
}

/// The first purchase refusal line on the chat page after the dispatch's
/// watermark, with its sequence.
fn first_refusal(lines: &ChatLines<'_>) -> Option<RefusalLine> {
    lines
        .iter()
        .filter(|line| line.username.is_none() && line.type_ == 0)
        .filter_map(|line| {
            let kind = PurchaseRefusal::from_line(&line.text)?;
            Some(RefusalLine {
                sequence: line.sequence,
                kind,
            })
        })
        .min_by_key(|line| line.sequence)
}

/// The stock count of `item_id` on the posted shop page; zero when absent.
fn shop_stock(cx: &ActionContext<'_>, item_id: i32) -> i32 {
    let snapshot = cx.snapshot();
    match snapshot.shop() {
        Some(shop) => shop
            .value
            .stock
            .iter()
            .find(|row| row.def.id == item_id)
            .map_or(0, |row| row.count),
        None => 0,
    }
}
