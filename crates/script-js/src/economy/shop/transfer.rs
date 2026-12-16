//! `Shop.buy` / `sell` / `sellAll`: the 10/5/1 batching, the packet-per-tick
//! bound, the restock wait and the held-count settlement.

use super::rows::{plan, row_count};
use super::{
    candidates, find_row, held, requested, trace, trade_emitted_on, Container, Kind, Phase, Probe,
    Row, Shop, ShopArgs, PICK, SETTLE_MS,
};
use crate::economy::Host;
use crate::economy::Poll;
use crate::task::{Start, Tick};
use script::interact::InteractReq;
use serde_json::Value;

/// Frozen `src/bot/api/shop/Shop.ts:151-176,203-205`: sale attempts stop
/// after 40 clicks even if the shop keeps accepting stock.
const SELL_ALL_CLICKS: usize = 40;

/// The amount a transfer asks for: `SellAll` every unit, `"all"` the row's
/// count, else a positive whole count.
fn amount(kind: Kind, qty: &Value, row: &Row) -> Option<i32> {
    match qty {
        _ if kind == Kind::SellAll => Some(i32::MAX),
        Value::String(all) if all == "all" => Some(row.count),
        qty => requested(qty),
    }
}

impl Shop {
    /// The transfer's container: the stock for Buy, the shop player pack
    /// (our Sell identity) for Sell; `Err` refuses the call.
    fn container(&self, probe: &Probe) -> Result<Container, &'static str> {
        match self.kind {
            Kind::Buy if !probe.has_stock && self.restock_ticks.is_none() => {
                Err("missing shop stock")
            }
            Kind::Buy => Ok(Container::Stock),
            _ if probe.has_player => Ok(Container::Player),
            _ => Err("missing shop player pack"),
        }
    }

    pub(super) fn begin_transfer(
        self,
        args: &ShopArgs,
        probe: &Probe,
        host: &mut dyn Host,
    ) -> Start<Self, Value> {
        let name = args.name.trim();
        if !probe.shop_open || name.is_empty() {
            return self.refused();
        }
        let container = match self.container(probe) {
            Ok(container) => container,
            Err(missing) => return Start::Refuse(missing.into()),
        };
        if matches!(self.kind, Kind::Sell | Kind::SellAll) && host.has(PICK) {
            return self.begin_pick(args, container, host);
        }
        let row = find_row(host, container, name);
        if self.kind == Kind::Buy
            && self.restock_ticks.is_some()
            && row.as_ref().is_none_or(|row| row.count <= 0)
        {
            return self.begin_restocking(args, probe);
        }
        match row {
            Some(row) => self.begin_batch(args, row, probe, host),
            None => self.refused(),
        }
    }

    /// A zero stock row with a restock wait: wait for stock to post.
    fn begin_restocking(mut self, args: &ShopArgs, probe: &Probe) -> Start<Self, Value> {
        self.name = args.name.trim().to_string();
        self.requested = requested(&args.qty).unwrap_or_default();
        if self.requested > 0 && self.begin_restock_wait(probe, true) {
            Start::Run(self)
        } else {
            self.refused()
        }
    }

    /// The first batch from `row`. The frozen `Shop.buy` breaks out on a
    /// stock row already at zero.
    fn begin_batch(
        mut self,
        args: &ShopArgs,
        row: Row,
        probe: &Probe,
        host: &mut dyn Host,
    ) -> Start<Self, Value> {
        if self.kind == Kind::Buy && row.count <= 0 {
            return self.refused();
        }
        let Some(requested) = amount(self.kind, &args.qty, &row).filter(|n| *n >= 1) else {
            return self.refused();
        };
        self.name.clone_from(&row.name);
        self.requested = requested;
        self.held_now = held(host, &row.name);
        match self.send_batch(&row, probe, host) {
            Tick::Done(_) if self.begin_restock_wait(probe, false) => Start::Run(self),
            Tick::Done(value) => Start::Done(value),
            _ => Start::Run(self),
        }
    }

    fn begin_pick(
        mut self,
        args: &ShopArgs,
        container: Container,
        host: &mut dyn Host,
    ) -> Start<Self, Value> {
        let rows = candidates(host, container, args.name.trim());
        let Some(first) = rows.first() else {
            return self.refused();
        };
        self.all = self.kind == Kind::SellAll || args.qty == Value::String("all".into());
        self.requested = if self.all {
            0
        } else {
            match requested(&args.qty) {
                Some(qty) => qty,
                None => return self.refused(),
            }
        };
        self.name.clone_from(&first.name);
        self.pick = true;
        self.candidates = rows;
        self.phase = Phase::Pick;
        Start::Run(self)
    }

    /// `Shop.ts:13–24` makes at most one retry after a zero purchase. Stock
    /// arrives on configured stockrate ticks (engine `World.ts:1170–1200`).
    pub(super) fn begin_restock_wait(&mut self, probe: &Probe, watch_stock: bool) -> bool {
        let Some(ticks) = self.restock_ticks.take().filter(|ticks| *ticks > 0) else {
            return false;
        };
        let Some(tick) = probe.tick else {
            return false;
        };
        self.phase = Phase::WaitRestock {
            watch_stock,
            deadline: tick.saturating_add(ticks),
        };
        true
    }

    /// This tick already sent a shop batch or a Trade: a button now would
    /// race the Trade's modal close (`OpNpcHandler.ts:47`).
    fn tick_spent(&self, probe: &Probe) -> bool {
        self.last_dispatch_tick == Some(probe.scene_tick)
            || trade_emitted_on(probe.epoch, probe.scene_tick)
    }

    /// Hold the batch for a later server cycle.
    fn hold_batch(&mut self) -> Poll<Value> {
        self.phase = Phase::ReadyBatch;
        Tick::Wait
    }

    /// The next button chunks: one Sell 10 per settled `SellAll` click
    /// (frozen `Shop.ts:151-176`: re-read the player pack and re-run `pick`
    /// before the next one), else the 10/5/1 plan of the remainder.
    fn chunks(&mut self) -> Vec<i32> {
        if self.kind == Kind::SellAll {
            self.clicks += 1;
            return vec![10];
        }
        plan(self.requested - self.transferred)
    }

    /// Emit the next batch of Buy/Sell ops for the outstanding remainder and
    /// arm the held-count settlement window.
    pub(super) fn send_batch(
        &mut self,
        row: &Row,
        probe: &Probe,
        host: &mut dyn Host,
    ) -> Poll<Value> {
        if self.tick_spent(probe) {
            return self.hold_batch();
        }
        if self.kind == Kind::SellAll && self.clicks >= SELL_ALL_CLICKS {
            return self.done(false);
        }
        let chunks = self.chunks();
        if chunks.is_empty() {
            return self.done(self.transferred >= self.requested);
        }
        let kind = if self.kind == Kind::Buy {
            "buy"
        } else {
            "sell"
        };
        self.last_dispatch_tick = Some(probe.scene_tick);
        trace(
            "button",
            Some(probe.scene_tick),
            format_args!("kind={kind} item={} chunks={chunks:?}", row.name),
        );
        for chunk in chunks {
            host.emit(InteractReq::ShopButton {
                kind: kind.into(),
                name: row.name.clone(),
                id: row.id,
                slot: row.slot,
                component: row.component,
                chunk,
            });
        }
        self.batch_delta = 0;
        self.batch_baseline = self.held_now;
        self.phase = Phase::WaitBatch;
        host.clock().arm(SETTLE_MS);
        Tick::Wait
    }

    /// The posted container this transfer reads: losing the stock (Buy) or
    /// the shop player pack (Sell) stops the transfer instead of falling
    /// back to the backpack.
    fn live_container(&self, probe: &Probe) -> Option<Container> {
        match self.kind {
            Kind::Buy if probe.has_stock => Some(Container::Stock),
            Kind::Sell | Kind::SellAll if probe.has_player => Some(Container::Player),
            _ => None,
        }
    }

    pub(super) fn transfer_step(&mut self, probe: &Probe, host: &mut dyn Host) -> Poll<Value> {
        if !probe.shop_open {
            return self.done(false);
        }
        if let Phase::WaitRestock {
            watch_stock,
            deadline,
        } = self.phase
        {
            return self.restock_step(watch_stock, deadline, probe, host);
        }
        let Some(container) = self.live_container(probe) else {
            return self.done(false);
        };
        if self.phase == Phase::ReadyBatch && self.count_held(host) {
            return self.done(true);
        }
        match self.phase {
            Phase::WaitBatch => self.batch_step(container, probe, host),
            Phase::ReadyBatch => self.ready_step(container, probe, host),
            Phase::WaitBoundary | Phase::Pick | Phase::WaitRestock { .. } => self.done(false),
        }
    }

    /// Count the posted backpack change before looking for a row to click
    /// again: a successful last click can remove the row entirely. `true`
    /// once the request is met.
    fn count_held(&mut self, host: &dyn Host) -> bool {
        let held = held(host, &self.name);
        let delta = match self.kind {
            Kind::Buy => (held - self.held_now).max(0),
            _ => (self.held_now - held).max(0),
        };
        self.transferred = self.transferred.saturating_add(delta);
        self.held_now = held;
        self.transferred >= self.requested
    }

    /// The final tick still checks the predicate before expiry
    /// (`Execution.ts:32–40`).
    fn restock_step(
        &mut self,
        watch_stock: bool,
        deadline: u64,
        probe: &Probe,
        host: &mut dyn Host,
    ) -> Poll<Value> {
        let stocked = watch_stock
            && row_count(host, Container::Stock, &self.name).is_some_and(|count| count > 0);
        if let Some(row) = stocked
            .then(|| find_row(host, Container::Stock, &self.name))
            .flatten()
        {
            self.held_now = held(host, &self.name);
            return self.send_batch(&row, probe, host);
        }
        if probe.tick.is_some_and(|tick| tick >= deadline) {
            self.done(false)
        } else {
            Tick::Wait
        }
    }

    /// The outstanding batch: settle it on a moved held count, else wait
    /// out the settlement window (and the one restock retry).
    fn batch_step(
        &mut self,
        container: Container,
        probe: &Probe,
        host: &mut dyn Host,
    ) -> Poll<Value> {
        let delta = self.batch_delta(host);
        self.batch_delta = self.batch_delta.max(delta);
        if self.batch_delta == 0 {
            return self.stalled(container, probe, host);
        }
        let transferred = self.transferred.saturating_add(self.batch_delta);
        self.transferred = transferred;
        self.batch_delta = 0;
        if transferred >= self.requested {
            return self.done(true);
        }
        self.held_now = held(host, &self.name);
        if self.pick {
            return self.repick(container, probe, host);
        }
        self.next_batch(container, probe, host)
    }

    /// Nothing moved yet: wait, retry once after restock, or give up.
    fn stalled(&mut self, container: Container, probe: &Probe, host: &mut dyn Host) -> Poll<Value> {
        if !host.clock().bound_reached() {
            return Tick::Wait;
        }
        let empty = row_count(host, container, &self.name).is_none_or(|count| count <= 0);
        if self.transferred == 0 && self.begin_restock_wait(probe, empty) {
            return Tick::Wait;
        }
        self.done(false)
    }

    /// The frozen loop asks `pick` again before every batch.
    fn repick(&mut self, container: Container, probe: &Probe, host: &mut dyn Host) -> Poll<Value> {
        self.candidates = candidates(host, container, &self.name);
        if self.candidates.is_empty() {
            return self.done(false);
        }
        if self.tick_spent(probe) {
            return self.hold_batch();
        }
        self.phase = Phase::Pick;
        self.pick_step(probe, None, host)
    }

    /// The next batch from the named row. The frozen `Shop.buy` breaks out
    /// on a stock row already at zero.
    fn next_batch(
        &mut self,
        container: Container,
        probe: &Probe,
        host: &mut dyn Host,
    ) -> Poll<Value> {
        let Some(row) = find_row(host, container, &self.name) else {
            return self.done(false);
        };
        if self.kind == Kind::Buy && row.count <= 0 {
            return self.done(false);
        }
        if self.tick_spent(probe) {
            return self.hold_batch();
        }
        self.send_batch(&row, probe, host)
    }

    /// A held batch on a later server cycle.
    fn ready_step(
        &mut self,
        container: Container,
        probe: &Probe,
        host: &mut dyn Host,
    ) -> Poll<Value> {
        if self.tick_spent(probe) {
            return Tick::Wait;
        }
        if self.pick {
            self.candidates = candidates(host, container, &self.name);
            self.phase = Phase::Pick;
            return self.pick_step(probe, None, host);
        }
        self.next_batch(container, probe, host)
    }

    /// The items this batch moved, read from the posted backpack counts: Buy
    /// adds to the pack, Sell takes from it.
    fn batch_delta(&self, host: &dyn Host) -> i32 {
        let held = held(host, &self.name);
        match self.kind {
            Kind::Buy => (held - self.batch_baseline).max(0),
            _ => (self.batch_baseline - held).max(0),
        }
    }
}
