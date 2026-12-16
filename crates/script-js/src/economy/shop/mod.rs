//! Observed shop open/buy/sell/sellAll/close sequencing.
//!
//! The selected caches own the shop interface identities (`shop_template`
//! 3824 / `shop_template:inv` 3900 for Buy, `shop_template_side` 3822 /
//! `shop_template_side:inv` 3823 for Sell) and their fixed op slots; the
//! compact snapshot seam owns where those containers currently are and what
//! they hold. JavaScript starts one machine per call and awaits the frozen
//! result — the 10/5/1 batching, the packet-per-tick bound, the waits and
//! the held-count settlement policy stay here ([`transfer`]). `Shop.sell`
//! and `Shop.sellAll` call the optional `pick` hook over same-name shop
//! player rows in order before each batch (for sellAll, each click). A
//! queued click is not a transfer: a batch is only counted once the posted
//! container counts moved. The keeper lookup is [`keeper`]'s and the
//! buyout helper [`buyout`]'s.

pub mod buyout;
mod keeper;
pub mod rows;
mod transfer;

use super::js::truthy;
use super::scene::{Pages, Scene};
use super::{with_scene, Host, Poll};
use crate::task::{Start, Tick};
use crate::travel::walk::{Resilient, BAKED_TIMEOUT_MS, HOP_ATTEMPTS};
use rows::{candidates, find_row, held, requested, Container, Row};
use script::interact::InteractReq;
use script::shop_open::{self, Decision, Facts, Keeper, OpenCore, Session};
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::Cell;
use std::ops::ControlFlow;

/// Frozen `Shop.close`: wait for `!isOpen` this long.
pub const CLOSE_WAIT_MS: u64 = 3_000;
/// Held-count settlement window before a batch counts as stalled.
pub const SETTLE_MS: u64 = 3_000;
/// Bound of the nav walk to an unreachable keeper: the frozen
/// `walkResilient` baked timeout and hop attempts the other approach walks
/// use ([`BAKED_TIMEOUT_MS`], [`HOP_ATTEMPTS`]).
const KEEPER_WALK_MS: u64 = BAKED_TIMEOUT_MS;

/// The caller's `Shop.sell` `pick` hook.
pub const PICK: usize = 0;

thread_local! {
    /// `(scene_epoch, tick)` of the latest `OpNpc` Trade emitted by `Shop.open`.
    /// Every `OpNpc` closes the active modal on the server (`OpNpcHandler.ts:47`
    /// -> `Player.ts:970-973` `clearPendingAction` -> `closeModal`), so
    /// `Shop.open` must not settle and `Shop.buy` must not emit `ShopButton`
    /// (`InvButtonHandler.ts:23-25`) on a tick that already emitted `OpNpc`.
    static LAST_TRADE_TICK: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

fn trade_emitted_on(epoch: u64, tick: u64) -> bool {
    tick != 0 && LAST_TRADE_TICK.with(|cell| cell.get() == Some((epoch, tick)))
}

/// Debug-only `Shop.open` / batch timeline with game ticks, so a live receipt
/// shows the Trade, its deadline, the open settle and the first button.
fn trace(event: &str, tick: Option<u64>, detail: std::fmt::Arguments<'_>) {
    if !api::hostlog::debug_enabled() {
        return;
    }
    api::host_log!(
        api::hostlog::Category::ScriptTrace,
        api::hostlog::Level::Debug,
        "shop {event} tick={tick:?} {detail}"
    );
}

/// The posted scalars one decision is made from; the containers are
/// scanned on demand ([`rows`]).
#[derive(Clone, Copy)]
struct Probe {
    /// The session's posted game tick, `None` on the logout post.
    tick: Option<u64>,
    /// The scene's posted tick, `0` before the first.
    scene_tick: u64,
    epoch: u64,
    /// The session these facts belong to.
    session: Session,
    /// Highest chat line seq this login session (the Trade's mark).
    chat_seq: i32,
    /// Highest seq of an "I can't reach that!" line this login session.
    cant_reach_seq: i32,
    ingame: bool,
    shop_open: bool,
    has_stock: bool,
    /// The posted stock holds a row.
    stocked: bool,
    /// `false` = the shop player pack was not decoded by the last rebuild.
    has_player: bool,
}

impl Probe {
    /// A logout forgets the session: only pages posted since login count.
    fn read(host: &dyn Host) -> Self {
        with_scene(host, Self::of)
    }

    fn of(scene: &dyn Scene) -> Self {
        let pages = scene.since_login();
        let (chat_seq, cant_reach_seq) = chat_marks(pages);
        let mut stocked = false;
        pages.for_each_shop_stock(&mut |_| {
            stocked = true;
            ControlFlow::Break(())
        });
        Self {
            tick: scene.session_tick(),
            scene_tick: scene.tick().unwrap_or(0),
            epoch: scene.epoch(),
            session: Session::new(scene.epoch(), scene.login_mark()),
            chat_seq,
            cant_reach_seq,
            ingame: pages.ingame().unwrap_or(false),
            shop_open: pages.shop_open().unwrap_or(false),
            has_stock: pages.has_shop_stock(),
            stocked,
            has_player: pages.has_shop_player(),
        }
    }

    /// The facts the shared open core decides from.
    fn facts(&self) -> Facts {
        Facts::new(
            self.tick,
            self.session,
            self.chat_seq,
            self.cant_reach_seq,
            script::shop_open::ShopGate {
                usable: self.shop_open && self.has_stock && self.stocked,
                trade_taken: self
                    .tick
                    .is_some_and(|tick| trade_emitted_on(self.epoch, tick)),
            },
        )
    }
}

/// The highest chat seq and the highest "I can't reach that!" seq (`0`
/// for none).
fn chat_marks(pages: &dyn Pages) -> (i32, i32) {
    let mut chat = None;
    let mut cant_reach = None;
    pages.for_each_chat_line(&mut |line| {
        chat = Some(chat.unwrap_or(line.seq).max(line.seq));
        if shop_open::is_cant_reach(line.text) {
            cant_reach = Some(cant_reach.unwrap_or(line.seq).max(line.seq));
        }
        ControlFlow::Continue(())
    });
    (chat.unwrap_or(0), cant_reach.unwrap_or(0))
}

/// What the caller asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Open,
    Buy,
    Sell,
    SellAll,
    Close,
}

impl Kind {
    /// The frozen settle value: `open` a boolean, transfers the observed
    /// count, `close` void.
    fn value(self, result: bool, quantity: i32) -> Value {
        match self {
            Self::Open => json!(result),
            Self::Close => Value::Null,
            Self::Buy | Self::Sell | Self::SellAll => json!(quantity),
        }
    }
}

/// Transfer phase of the current operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting for the posted open/close boundary.
    WaitBoundary,
    /// Calling `pick` on each same-name candidate in order.
    Pick,
    /// A batch of Buy/Sell ops is outstanding.
    WaitBatch,
    /// Waiting for a later server cycle before dispatching the next batch.
    ReadyBatch,
    /// Await posted stock after a zero buy, or wait only for the shop to
    /// close when stock was already present.
    WaitRestock { watch_stock: bool, deadline: u64 },
}

#[derive(Deserialize)]
pub struct ShopArgs {
    kind: Kind,
    #[serde(default)]
    name: String,
    /// A positive count or `"all"`; anything else is an invalid request.
    #[serde(default)]
    qty: Value,
    #[serde(default)]
    max_ticks: Option<f64>,
}

/// One frozen `Shop.open`/`buy`/`sell`/`sellAll`/`close` call.
pub struct Shop {
    phase: Phase,
    kind: Kind,
    /// The selected row's name (Shop.open: the keeper's posted name).
    name: String,
    /// Requested amount (`Buy`/`Sell`/`SellAll`; 0 for open/close).
    requested: i32,
    /// `qty: "all"` or `SellAll` under `pick`: resolve after choosing a row.
    all: bool,
    /// `Shop.sell` or `Shop.sellAll` was given a `pick`.
    pick: bool,
    /// Number of SellAll button clicks emitted so far (not transferred items).
    clicks: usize,
    /// Same-name shop player rows `pick` has not answered yet, in order.
    candidates: Vec<Row>,
    /// Amount observed to have moved so far.
    transferred: i32,
    /// Largest observed amount moved by the outstanding batch.
    batch_delta: i32,
    /// The observed held count when the outstanding batch was sent.
    batch_baseline: i32,
    /// The remaining one-shot restock wait, if the caller requested it.
    restock_ticks: Option<u64>,
    /// Last observed game tick in which this row emitted a shop batch.
    last_dispatch_tick: Option<u64>,
    /// The observed held count now (kept for the next batch baseline).
    held_now: i32,
    /// `Shop.open`'s shared core state.
    open: OpenCore,
    /// The nav walk to an unreachable keeper, while one is out.
    walk: Option<Box<Resilient>>,
}

impl Shop {
    fn new(kind: Kind) -> Self {
        Self {
            phase: Phase::WaitBoundary,
            kind,
            name: String::new(),
            requested: 0,
            all: false,
            pick: false,
            candidates: Vec::new(),
            transferred: 0,
            batch_delta: 0,
            last_dispatch_tick: None,
            batch_baseline: 0,
            restock_ticks: None,
            held_now: 0,
            clicks: 0,
            open: OpenCore::default(),
            walk: None,
        }
    }

    /// Not in game: nothing is sent and the call settles empty.
    pub fn begin(args: ShopArgs, host: &mut dyn Host) -> Start<Self, Value> {
        let kind = args.kind;
        let probe = Probe::read(host);
        if !probe.ingame {
            return Start::Done(kind.value(false, 0));
        }
        let mut shop = Self::new(kind);
        if kind == Kind::Buy {
            shop.restock_ticks = args.max_ticks.map(|ticks| ticks.floor().max(0.0) as u64);
        }
        match kind {
            Kind::Open => shop.begin_open(args.name.trim(), &probe, host),
            Kind::Close => shop.begin_close(&probe, host),
            Kind::Buy | Kind::Sell | Kind::SellAll => shop.begin_transfer(&args, &probe, host),
        }
    }

    fn refused(&self) -> Start<Self, Value> {
        Start::Done(self.kind.value(false, 0))
    }

    /// The frozen `Shop.open` returns false when no posted NPC offers that
    /// name with a Trade op: that is an absent world object, not a missing
    /// host capability. The modal and its stock container can be published
    /// on adjacent snapshots: an open modal keeps this one await open until
    /// the page is usable, so an immediate Shop.buy cannot observe a
    /// transient empty row set.
    fn begin_open(mut self, name: &str, probe: &Probe, host: &mut dyn Host) -> Start<Self, Value> {
        let Some(keeper) = keeper::resolve(host, name) else {
            return self.refused();
        };
        self.name = keeper.into_name();
        self.phase = Phase::WaitBoundary;
        let facts = probe.facts();
        if probe.shop_open && self.open.ready(&facts) {
            return Start::Done(self.kind.value(true, 0));
        }
        if probe.shop_open {
            self.open = OpenCore::awaiting_page(&facts);
            return Start::Run(self);
        }
        let decision = self.open.tick(&facts, || keeper::resolve(&*host, name));
        match self.act(decision, probe, host) {
            Tick::Done(value) => Start::Done(value),
            _ => Start::Run(self),
        }
    }

    fn begin_close(mut self, probe: &Probe, host: &mut dyn Host) -> Start<Self, Value> {
        if !probe.shop_open {
            return Start::Done(self.kind.value(true, 0));
        }
        self.phase = Phase::WaitBoundary;
        host.clock().arm(CLOSE_WAIT_MS);
        host.emit(InteractReq::CloseModal);
        Start::Run(self)
    }

    pub fn step(&mut self, host: &mut dyn Host, reply: Option<Value>) -> Poll<Value> {
        let probe = Probe::read(host);
        if !probe.ingame {
            return Tick::Done(self.kind.value(false, 0));
        }
        if self.phase == Phase::Pick {
            return self.pick_step(&probe, reply, host);
        }
        match self.kind {
            Kind::Open => self.open_step(&probe, host),
            Kind::Close => self.close_step(&probe, host),
            Kind::Buy | Kind::Sell | Kind::SellAll => self.transfer_step(&probe, host),
        }
    }

    /// A snapshot may confirm the page. Trades and attempt expiry are owned
    /// by real ticks, so a snapshot never sends or fails.
    pub fn snapshot_step(&mut self, host: &mut dyn Host, reply: Option<Value>) -> Poll<Value> {
        let probe = Probe::read(host);
        if !probe.ingame {
            return Tick::Done(self.kind.value(false, 0));
        }
        if self.phase == Phase::Pick {
            return self.pick_step(&probe, reply, host);
        }
        if matches!(self.phase, Phase::WaitRestock { .. }) {
            return Tick::Wait;
        }
        match self.kind {
            Kind::Open if self.open.ready(&probe.facts()) => self.open_settled(&probe),
            Kind::Open => Tick::Wait,
            Kind::Close => self.close_step(&probe, host),
            Kind::Buy | Kind::Sell | Kind::SellAll => self.transfer_step(&probe, host),
        }
    }

    /// A nav walk to an unreachable keeper is stopped when the call ends
    /// early, like the other approach walks ([`Resilient::release`]).
    pub fn release(&self) -> Option<InteractReq> {
        self.walk.as_ref().and_then(|walk| walk.release())
    }

    /// Ask `pick` about the next candidate; the first truthy answer is the
    /// row this batch sells from. No row accepted ends the sale.
    fn pick_step(
        &mut self,
        probe: &Probe,
        reply: Option<Value>,
        host: &mut dyn Host,
    ) -> Poll<Value> {
        if let Some(picked) = reply {
            if truthy(&picked) {
                return self.picked(probe, host);
            }
            self.candidates.remove(0);
        }
        if !probe.shop_open {
            return self.done(false);
        }
        let Some(row) = self.candidates.first() else {
            return self.done(false);
        };
        Tick::call(
            PICK,
            vec![json!({
                "id": row.id,
                "name": row.name,
                "count": row.count,
                "slot": row.slot,
                "comId": row.component,
            })],
        )
    }

    /// `pick` accepted the first candidate: sell from it.
    fn picked(&mut self, probe: &Probe, host: &mut dyn Host) -> Poll<Value> {
        let row = self.candidates.remove(0);
        self.candidates.clear();
        if self.all {
            self.all = false;
            self.requested = if self.kind == Kind::SellAll {
                i32::MAX
            } else {
                row.count
            };
        }
        self.held_now = held(host, &self.name);
        self.send_batch(&row, probe, host)
    }

    fn done(&self, result: bool) -> Poll<Value> {
        Tick::Done(self.kind.value(result, self.transferred))
    }

    /// `Shop.open` ends false with `reason` in the slot log.
    fn open_failed(&self, tick: Option<u64>, reason: std::fmt::Arguments<'_>) -> Poll<Value> {
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Warn,
            "Shop.open('{}') failed at tick {tick:?}: {reason}",
            self.name
        );
        self.done(false)
    }

    /// Send the keeper's Trade and start its attempt in the core. The core
    /// never asks for one before the session's first tick or on a tick that
    /// already sent a Trade (`Facts::trade_taken`).
    fn press_trade(&mut self, probe: &Probe, keeper: &Keeper, host: &mut dyn Host) {
        let Some(tick) = probe.tick else {
            return;
        };
        LAST_TRADE_TICK.with(|cell| cell.set(Some((probe.epoch, tick))));
        self.open.traded(&probe.facts(), keeper);
        trace(
            "trade",
            Some(tick),
            format_args!(
                "npc={} index={} route={:?} deadline={:?}",
                keeper.name(),
                keeper.index(),
                keeper.route(),
                self.open.deadline()
            ),
        );
        host.emit(InteractReq::Npc {
            name: keeper.name().to_owned(),
            action: keeper.action().to_owned(),
            index: Some(keeper.index()),
        });
    }

    /// The core settles only on a usable page ([`OpenCore::ready`]). Modal
    /// and stock are separate packets (`IF_OPENMAIN_SIDE` in
    /// `NetworkPlayer.ts:155-182`, `UPDATE_INV_FULL` from `updateInvs`), so
    /// the modal alone is not usable.
    fn open_settled(&self, probe: &Probe) -> Poll<Value> {
        trace("open", probe.tick, format_args!("settled=true"));
        self.done(true)
    }

    /// One real tick of `Shop.open`: drive the nav walk if one is out, else
    /// let the shared core decide ([`OpenCore::tick`]).
    fn open_step(&mut self, probe: &Probe, host: &mut dyn Host) -> Poll<Value> {
        let Some(walk) = self.walk.as_mut() else {
            let decision = self
                .open
                .tick(&probe.facts(), || keeper::resolve(&*host, &self.name));
            return self.act(decision, probe, host);
        };
        let ended = walk.step(host);
        while let Some(line) = walk.pop_log() {
            trace("walk", probe.tick, format_args!("{line}"));
        }
        let Some(arrived) = ended else {
            return Tick::Wait;
        };
        self.walk = None;
        self.walked(arrived, probe, host)
    }

    /// The keeper walk ended: let the core decide what follows.
    fn walked(&mut self, arrived: bool, probe: &Probe, host: &mut dyn Host) -> Poll<Value> {
        let decision = self
            .open
            .walked(arrived, || keeper::resolve(&*host, &self.name));
        self.act(decision, probe, host)
    }

    /// Carry out one core decision.
    fn act(&mut self, decision: Decision, probe: &Probe, host: &mut dyn Host) -> Poll<Value> {
        match decision {
            Decision::Wait => Tick::Wait,
            Decision::Opened => self.open_settled(probe),
            Decision::Failed(reason) => self.open_failed(probe.tick, format_args!("{reason}")),
            Decision::Trade(keeper) => {
                self.press_trade(probe, &keeper, host);
                Tick::Wait
            }
            Decision::Walk(tile) => {
                trace(
                    "walk",
                    probe.tick,
                    format_args!("unreachable keeper at {tile:?}"),
                );
                let walk = Resilient::new(tile, 1, KEEPER_WALK_MS, Some(HOP_ATTEMPTS), false);
                match walk.start(host) {
                    Ok(walk) => {
                        self.walk = Some(Box::new(walk));
                        Tick::Wait
                    }
                    Err(arrived) => self.walked(arrived, probe, host),
                }
            }
        }
    }

    fn close_step(&mut self, probe: &Probe, host: &mut dyn Host) -> Poll<Value> {
        if !probe.shop_open || host.clock().bound_reached() {
            return self.done(!probe.shop_open);
        }
        Tick::Wait
    }
}
