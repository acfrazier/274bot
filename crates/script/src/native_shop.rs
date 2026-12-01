//! Compat `Shop.buyById` machine. The script opened the shop; this machine
//! only presses Buy on the open page and settles each button on matching
//! held, side-pack, stock and coin facts. It has no keeper, so it cannot use
//! the acquisition machine's ordered Trade roundtrip ([`crate::acquire::buy`]);
//! both share [`crate::acquire::buy::buy_chunk`] for the 1/5/10 batch choice.
use crate::acquire::buy::buy_chunk;
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, NativeMachine};
use std::task::Poll;

// Engine L `shop.rs2:23-25,59-98,168-181` checks live price, stock, coins and
// inventory space per request, then calls the item-transfer routine; these
// paths define no fixed server-delay wait. This value is an observation bound.
// Engine L, 20 byId samples: maximum 1 tick from button dispatch to inventory
// change, plus 3 ticks of margin. The call-to-change maximum was 2 ticks.
// See COMPAT-FINISH-029/impl/w3-live-rerun/report.md §4.2.
const BUY_BY_ID_SETTLE_TICKS: u64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
pub struct ShopBuyByIdArgs {
    #[serde(rename = "id")]
    pub item_id: f64,
    pub quantity: f64,
}

impl ShopBuyByIdArgs {
    pub fn exact_item_id(self) -> Option<i32> {
        (self.item_id.is_finite()
            && self.item_id.fract() == 0.0
            && self.item_id >= f64::from(i32::MIN)
            && self.item_id <= f64::from(i32::MAX))
        .then_some(self.item_id as i32)
    }
}

/// One exact item id and a positive unit quantity, counted from the held
/// count at `begin`.
#[derive(Debug, Clone, Copy)]
pub struct BuyRequest {
    pub item_id: i32,
    pub quantity: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuyReceipt {
    pub held: i32,
    pub bought: i32,
}

#[derive(Debug, Clone, Copy, Default)]
struct BatchFacts {
    held: i32,
    side: i32,
    stock: i32,
    coins: i32,
}

enum Phase {
    Buy,
    AwaitBatch { before: BatchFacts, sent_tick: u64 },
    Done,
}

pub struct BuyMachine {
    request: BuyRequest,
    phase: Phase,
    baseline_held: i32,
    server_closes: u64,
}

impl NativeMachine for BuyMachine {
    type Args = BuyRequest;
    type Output = BuyReceipt;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let baseline_held = cx.snapshot().stock().held(request.item_id).unwrap_or(0);
        let server_closes = cx
            .snapshot()
            .shop()
            .map_or(0, |shop| shop.value.server_closes);
        let phase = if request.quantity > 0.0
            && !request.quantity.is_nan()
            && cx.snapshot().shop().is_some_and(|shop| shop.value.open)
        {
            Phase::Buy
        } else {
            Phase::Done
        };
        Ok(Self {
            request,
            phase,
            baseline_held,
            server_closes,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        loop {
            match &mut self.phase {
                Phase::Buy => {
                    let item_id = self.request.item_id;
                    let snapshot = cx.snapshot();
                    let held = snapshot.stock().held(item_id).unwrap_or(0);
                    let bought = f64::from(held.saturating_sub(self.baseline_held));
                    if bought >= self.request.quantity {
                        self.phase = Phase::Done;
                        continue;
                    }
                    let Some(shop) = snapshot.shop() else {
                        return Poll::Ready(Ok(self.receipt(cx)));
                    };
                    if !shop.value.open
                        || shop.value.server_closes != self.server_closes
                        || !shop.value.player_available
                    {
                        return Poll::Ready(Ok(self.receipt(cx)));
                    }
                    // Only the first exact-id row counts: later duplicate
                    // stock does not replace a depleted first row.
                    let Some(row) = shop
                        .value
                        .stock
                        .iter()
                        .find(|row| row.def.id == item_id)
                        .filter(|row| row.count > 0)
                    else {
                        return Poll::Ready(Ok(self.receipt(cx)));
                    };
                    let chunk = buy_chunk(self.request.quantity - bought, row.count);
                    let (id, slot, component) = (row.def.id, row.slot, row.component_id);
                    let name = row.def.name.clone().unwrap_or_default();
                    let Some(before) = Self::purchase_facts(cx, item_id) else {
                        return Poll::Ready(Ok(self.receipt(cx)));
                    };
                    std::task::ready!(crate::native::defer_budget(cx.emit(
                        InteractReq::ShopButton {
                            kind: "buy".into(),
                            name,
                            id,
                            slot,
                            component,
                            chunk,
                        },
                    )))?;
                    self.phase = Phase::AwaitBatch {
                        before,
                        sent_tick: cx.evidence().tick,
                    };
                    return Poll::Pending;
                }
                Phase::AwaitBatch { before, sent_tick } => {
                    let snapshot = cx.snapshot();
                    let Some(shop) = snapshot.shop() else {
                        return Poll::Ready(Ok(self.receipt(cx)));
                    };
                    if !shop.value.open
                        || !shop.value.player_available
                        || shop.value.server_closes != self.server_closes
                    {
                        return Poll::Ready(Ok(self.receipt(cx)));
                    }
                    if let Some(after) = Self::purchase_facts(cx, self.request.item_id) {
                        let item_delta = after.held.saturating_sub(before.held);
                        let side_delta = after.side.saturating_sub(before.side);
                        let stock_delta = before.stock.saturating_sub(after.stock);
                        if item_delta > 0
                            && item_delta == side_delta
                            && item_delta == stock_delta
                            && after.coins <= before.coins
                        {
                            self.phase = Phase::Buy;
                            continue;
                        }
                    }
                    if cx.evidence().tick.saturating_sub(*sent_tick) >= BUY_BY_ID_SETTLE_TICKS {
                        return Poll::Ready(Ok(self.receipt(cx)));
                    }
                    return Poll::Pending;
                }
                Phase::Done => return Poll::Ready(Ok(self.receipt(cx))),
            }
        }
    }

    fn cancel(&mut self) {}
}

impl BuyMachine {
    fn receipt(&self, cx: &ActionContext<'_>) -> BuyReceipt {
        let held = cx
            .snapshot()
            .stock()
            .held(self.request.item_id)
            .unwrap_or(0);
        BuyReceipt {
            held,
            bought: held.saturating_sub(self.baseline_held).max(0),
        }
    }

    fn purchase_facts(cx: &ActionContext<'_>, item_id: i32) -> Option<BatchFacts> {
        let snapshot = cx.snapshot();
        let shop = snapshot.shop()?;
        if !shop.value.open || !shop.value.player_available {
            return None;
        }
        let side = shop
            .value
            .player
            .iter()
            .filter(|row| row.def.id == item_id)
            .map(|row| row.count)
            .fold(0_i32, i32::saturating_add);
        let stock = shop
            .value
            .stock
            .iter()
            .filter(|row| row.def.id == item_id)
            .map(|row| row.count)
            .fold(0_i32, i32::saturating_add);
        Some(BatchFacts {
            held: snapshot.stock().held(item_id).unwrap_or(0),
            side,
            stock,
            coins: snapshot.stock().held(995).unwrap_or(0),
        })
    }
}
