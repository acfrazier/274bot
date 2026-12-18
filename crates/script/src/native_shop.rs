//! Compat `Shop.buyById` machine. The script opened the shop; this machine
//! only presses Buy on the open page and settles each button on matching
//! held, side-pack, stock and coin facts. It has no keeper, so it cannot use
//! the acquisition machine's ordered Trade roundtrip ([`crate::acquire::buy`]);
//! both share [`crate::acquire::buy::buy_chunk`] for the 1/5/10 batch choice.
pub mod buyout;
pub mod market_catalog;
pub mod transfer;

use crate::acquire::buy::{buy_chunk, PurchaseRefusal};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, NativeMachine};
use std::sync::Arc;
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

/// Typed start arguments of a `NativeKind::Shop` seat.
#[derive(Debug, Clone, PartialEq)]
pub enum ShopSeatArgs {
    /// `Shop.buyById`: press Buy on the shop the script already opened.
    ById(ShopBuyByIdArgs),
    /// Buy `quantity` more of the item from the named keeper with the
    /// acquisition machine, [`crate::acquire::buy::BuyMachine`]. The machine
    /// opens the shop (walking up when needed) but only approaches a keeper
    /// that is visible in `snapshot.npcs()`; it does not search the world for
    /// one, so the script must already be near the shop.
    BuyFromKeeper {
        keeper: String,
        item_name: String,
        quantity: u32,
    },
}

/// What a keeper purchase publishes on completion. `refusal` names why fewer
/// units landed than asked: `"coins"`, `"stock"`, `"space"`, a name that
/// resolves to no keeper or item, or the failure of the machine.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct KeeperBuyReceipt {
    pub bought: u32,
    pub held: u32,
    pub refusal: Option<String>,
}

impl KeeperBuyReceipt {
    /// A purchase that bought nothing.
    pub fn refused(reason: impl Into<String>) -> Self {
        Self {
            bought: 0,
            held: 0,
            refusal: Some(reason.into()),
        }
    }

    pub(crate) fn from_machine(receipt: &crate::acquire::buy::BuyReceipt) -> Self {
        Self {
            bought: receipt.bought,
            held: u32::try_from(receipt.held).unwrap_or(0),
            refusal: receipt.refusal.map(|refusal| {
                match refusal {
                    PurchaseRefusal::Coins => "coins",
                    PurchaseRefusal::Stock => "stock",
                    PurchaseRefusal::Space => "space",
                }
                .to_owned()
            }),
        }
    }
}

/// Whether `row` is an NPC that answers to `keeper` and opens a shop.
fn is_keeper(row: &api::game_data::NpcNameRow, keeper: &str) -> bool {
    let named = row
        .display
        .as_deref()
        .is_some_and(|display| display.eq_ignore_ascii_case(keeper))
        || row.config.eq_ignore_ascii_case(keeper);
    named && row.ops.iter().any(|op| op.eq_ignore_ascii_case("Trade"))
}

/// A keeper purchase with its names resolved to content ids.
#[derive(Debug, Clone)]
pub(crate) struct KeeperPlan {
    /// Every `Trade` NPC type that answers to the keeper name: a display name
    /// such as `Shop keeper` names a different type in each town.
    npc_ids: Box<[i32]>,
    npc_name: Arc<str>,
    item_id: i32,
    item_name: Arc<str>,
    quantity: u32,
}

impl KeeperPlan {
    pub(crate) fn resolve(
        data: &api::game_data::SelectedGameData,
        keeper: &str,
        item_name: &str,
        quantity: u32,
    ) -> Result<Self, &'static str> {
        if quantity == 0 {
            return Err("buy quantity must be positive");
        }
        let item = data
            .resolve_item_name(item_name)
            .ok_or("no item has that name")?;
        i32::try_from(quantity).map_err(|_| "buy quantity is too large")?;
        let npc_ids: Box<[i32]> = data
            .npc_names()
            .into_iter()
            .flat_map(|facts| &facts.rows)
            .filter(|row| is_keeper(row, keeper))
            .map(|row| row.id)
            .collect();
        if npc_ids.is_empty() {
            return Err("no shopkeeper has that name");
        }
        Ok(Self {
            npc_ids,
            npc_name: Arc::from(keeper),
            item_id: item.id,
            item_name: Arc::from(item_name),
            quantity,
        })
    }

    /// The keeper type to approach: among the matching types in `scene`
    /// (type and tile of each visible NPC), the one closest to `here`. With
    /// none in scene, the first match, so the machine fails cleanly.
    pub(crate) fn scene_npc_id(
        &self,
        here: Option<api::WorldTile>,
        scene: impl IntoIterator<Item = (Option<usize>, api::WorldTile)>,
    ) -> i32 {
        let mut best: Option<(i32, i32)> = None;
        for (kind, tile) in scene {
            let Some(id) = kind.and_then(|kind| i32::try_from(kind).ok()) else {
                continue;
            };
            if !self.npc_ids.contains(&id) {
                continue;
            }
            let away = here.map_or(0, |here| api::query::chebyshev_to(here, tile));
            if best.is_none_or(|(_, nearest)| away < nearest) {
                best = Some((id, away));
            }
        }
        best.map_or(self.npc_ids[0], |(id, _)| id)
    }

    /// The machine request for `quantity` more units on top of `held`, for
    /// the keeper type `npc_id`. `None` when `held + quantity` overflows.
    pub(crate) fn request(
        &self,
        held: i32,
        npc_id: i32,
    ) -> Option<crate::acquire::buy::BuyRequest> {
        Some(crate::acquire::buy::BuyRequest {
            npc_id,
            npc_name: Arc::clone(&self.npc_name),
            item_id: self.item_id,
            item_name: Arc::clone(&self.item_name),
            qty: held.checked_add(i32::try_from(self.quantity).ok()?)?,
            restock: None,
        })
    }

    pub(crate) fn item_id(&self) -> i32 {
        self.item_id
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
            let outcome = match self.phase {
                Phase::Buy => self.buy_step(cx),
                Phase::AwaitBatch { before, sent_tick } => self.await_batch(before, sent_tick, cx),
                Phase::Done => return Poll::Ready(Ok(self.receipt(cx))),
            };
            if let Some(poll) = outcome {
                return poll;
            }
        }
    }

    fn cancel(&mut self) {}
}

impl BuyMachine {
    /// Presses Buy for the next batch. `None` re-enters the phase loop.
    fn buy_step(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Option<Poll<Result<BuyReceipt, ActionError>>> {
        let item_id = self.request.item_id;
        let snapshot = cx.snapshot();
        let held = snapshot.stock().held(item_id).unwrap_or(0);
        let bought = f64::from(held.saturating_sub(self.baseline_held));
        if bought >= self.request.quantity {
            self.phase = Phase::Done;
            return None;
        }
        let Some((press, before)) = self.buy_press(cx, bought) else {
            return Some(Poll::Ready(Ok(self.receipt(cx))));
        };
        let sent = match crate::native::defer_budget(cx.emit(press)) {
            Poll::Pending => return Some(Poll::Pending),
            Poll::Ready(sent) => sent,
        };
        if let Err(error) = sent {
            return Some(Poll::Ready(Err(error)));
        }
        self.phase = Phase::AwaitBatch {
            before,
            sent_tick: cx.evidence().tick,
        };
        Some(Poll::Pending)
    }

    /// The Buy press for the open shop's first exact-id row, and the batch facts
    /// it is measured against. `None` when the page cannot take the press.
    fn buy_press(&self, cx: &ActionContext<'_>, bought: f64) -> Option<(InteractReq, BatchFacts)> {
        let item_id = self.request.item_id;
        let snapshot = cx.snapshot();
        let shop = snapshot.shop()?;
        if !shop.value.open
            || shop.value.server_closes != self.server_closes
            || !shop.value.player_available
        {
            return None;
        }
        let row = shop
            .value
            .stock
            .iter()
            .find(|row| row.def.id == item_id)
            .filter(|row| row.count > 0)?;
        let chunk = buy_chunk(self.request.quantity - bought, row.count);
        let (id, slot, component) = (row.def.id, row.slot, row.component_id);
        let name = row.def.name.clone().unwrap_or_default();
        let before = Self::purchase_facts(cx, item_id)?;
        let press = InteractReq::ShopButton {
            kind: "buy".into(),
            name,
            id,
            slot,
            component,
            chunk,
        };
        Some((press, before))
    }

    /// Settles the sent batch against the observed facts. `None` returns to Buy.
    fn await_batch(
        &mut self,
        before: BatchFacts,
        sent_tick: u64,
        cx: &mut ActionContext<'_>,
    ) -> Option<Poll<Result<BuyReceipt, ActionError>>> {
        let snapshot = cx.snapshot();
        let Some(shop) = snapshot.shop() else {
            return Some(Poll::Ready(Ok(self.receipt(cx))));
        };
        if !shop.value.open
            || !shop.value.player_available
            || shop.value.server_closes != self.server_closes
        {
            return Some(Poll::Ready(Ok(self.receipt(cx))));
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
                return None;
            }
        }
        if cx.evidence().tick.saturating_sub(sent_tick) >= BUY_BY_ID_SETTLE_TICKS {
            return Some(Poll::Ready(Ok(self.receipt(cx))));
        }
        Some(Poll::Pending)
    }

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
            coins: snapshot
                .stock()
                .held(api::domain::COINS_ITEM_ID)
                .unwrap_or(0),
        })
    }
}

#[cfg(test)]
#[path = "native_shop_tests.rs"]
mod tests;
